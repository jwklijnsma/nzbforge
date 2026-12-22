//! `GET /api`: what Prowlarr, Sonarr and Radarr talk to.

use laravel::axum::response::{IntoResponse, Response};
use laravel::config::Section;
use laravel::db::{self, col};
use laravel::http::Request;
use laravel::time::Timestamp;

use crate::config::Api;
use crate::releases::{self, Release, Search};
use crate::usenet::nzb;
use crate::{netacl, newznab};

#[laravel::query]
struct Params {
    t: Option<String>,
    apikey: Option<String>,
    id: Option<String>,
    q: Option<String>,
    cat: Option<String>,
    season: Option<String>,
    ep: Option<String>,
    maxage: Option<String>,
    limit: Option<String>,
    offset: Option<String>,
    tvdbid: Option<String>,
    imdbid: Option<String>,
    tmdbid: Option<String>,
}

/// Digits only, as the Python application accepts them.
fn number(value: &Option<String>) -> Option<i64> {
    value
        .as_deref()
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse().ok())
}

fn since(days: i64) -> Option<laravel::time::civil::DateTime> {
    let seconds = days.min(100_000).checked_mul(86_400)?;
    let then = Timestamp::from_second(Timestamp::now().as_second() - seconds).ok()?;
    Some(then.in_tz("UTC").ok()?.datetime())
}

fn reply(content_type: &'static str, body: String) -> Response {
    (
        [
            ("content-type", content_type),
            ("cache-control", "no-store"),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
        ],
        body,
    )
        .into_response()
}

fn xml(body: String) -> Response {
    reply("application/xml", body)
}

fn error(code: u32, description: &str) -> Response {
    xml(newznab::error(code, description))
}

/// The client address: the connection's, or behind a trusted proxy the entry that proxy added
/// (earlier entries of X-Forwarded-For come from the client and can be forged).
fn client_ip(request: &Request, config: &Api) -> String {
    let trust = config
        .trust_proxy
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if ["1", "true", "yes", "on"].contains(&trust.as_str()) {
        let forwarded = request.header("x-forwarded-for").unwrap_or_default();
        let last = forwarded.rsplit(',').next().unwrap_or_default().trim();
        if !last.is_empty() {
            return last.to_string();
        }
    }
    request.ip().to_string()
}

async fn user_exists(apikey: &str) -> laravel::Result<bool> {
    if apikey.is_empty() {
        return Ok(false);
    }
    Ok(db::table("users")
        .filter(col("api_key").eq(apikey.to_string()))
        .count()
        .await?
        > 0)
}

async fn grab(release: Release) -> laravel::Result<Response> {
    let files: Vec<nzb::File> = release
        .files_data
        .and_then(|data| serde_json::from_value(data).ok())
        .unwrap_or_default();
    if files.is_empty() {
        // Spots that were never downloaded need the NNTP client, which is not ported yet.
        return Ok(error(300, "NZB not available"));
    }
    let meta = nzb::Release {
        name: &release.name,
        poster: &release.poster,
        group_name: &release.group_name,
        posted: release.posted.in_tz("UTC")?.timestamp().as_second(),
    };
    let Ok(body) = nzb::build(&meta, &files) else {
        return Ok(error(300, "NZB not available: too many segments"));
    };
    releases::count_grab(release.id).await?;
    let mut response = reply("application/x-nzb", body);
    let disposition = nzb::content_disposition(&release.name, ".nzb");
    response
        .headers_mut()
        .insert("content-disposition", disposition.parse()?);
    Ok(response)
}

pub async fn newznab(config: Section<Api>, request: Request) -> laravel::Result<Response> {
    let p: Params = request.query().await?;
    let url = request.url();
    let base = url.strip_suffix("/api").unwrap_or(&url);
    let t = p.t.as_deref().unwrap_or_default();
    if t == "caps" {
        return Ok(xml(newznab::caps(base)));
    }

    let apikey = p.apikey.as_deref().unwrap_or_default();
    if !user_exists(apikey).await? {
        return Ok(error(100, "Incorrect user credentials"));
    }
    let allowed = config.allowed_ips.as_deref().unwrap_or_default();
    if !netacl::allowed(allowed, &client_ip(&request, &config)) {
        return Ok(error(100, "API key not allowed from this IP address"));
    }

    match t {
        "search" | "tvsearch" | "movie" => {
            let limit = number(&p.limit).map_or(50, |n| n.clamp(1, 100)) as u64;
            let offset = number(&p.offset).map_or(0, |n| n.min(1_000_000_000)) as u64;
            let search = Search {
                since: number(&p.maxage).and_then(since),
                season: number(&p.season),
                episode: number(&p.ep),
                tvdbid: number(&p.tvdbid),
                tmdbid: number(&p.tmdbid),
                imdbid: p.imdbid,
                q: p.q,
                cat: p.cat,
            };
            let (rows, total) = releases::search(&search, limit, offset).await?;
            let items: Vec<newznab::Item> = rows.into_iter().map(Into::into).collect();
            Ok(xml(newznab::rss(&items, total, offset, base, apikey)))
        }
        "get" | "details" => {
            let Some(release) = releases::find(p.id.as_deref().unwrap_or_default()).await? else {
                return Ok(error(300, "No such item"));
            };
            if t == "get" {
                grab(release).await
            } else {
                Ok(xml(newznab::rss(&[release.into()], 1, 0, base, apikey)))
            }
        }
        _ => Ok(error(202, "No such function")),
    }
}
