//! `GET /api`: what Prowlarr, Sonarr and Radarr talk to.

use laravel::axum::response::{IntoResponse, Response};
use laravel::config::Section;
use laravel::db::{self, col};
use laravel::http::Request;

use crate::config::Api;
use serde_json::Value;

use crate::releases::{self, Release, Search};
use crate::usenet::nzb;
use crate::{netacl, newznab};
use crate::{runtime, spotnet, watchlist};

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

/// Digits only.
fn number(value: &Option<String>) -> Option<i64> {
    value
        .as_deref()
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse().ok())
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
pub(crate) fn client_ip(request: &Request, config: &Api) -> String {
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

/// The id of the user with this key.
async fn user(apikey: &str) -> laravel::Result<Option<i64>> {
    if apikey.is_empty() {
        return Ok(None);
    }
    db::table("users")
        .filter(col("api_key").eq(apikey.to_string()))
        .value("id")
        .await
}

/// A spot that was never downloaded gets its NZB now. When that fails the release stays without one.
async fn with_nzb(release: Release, guid: &str) -> laravel::Result<Release> {
    let has_files = release
        .files_data
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|files| !files.is_empty());
    if has_files {
        return Ok(release);
    }
    if let Err(problem) = spotnet::ensure_nzb(release.id, runtime::connector()).await {
        tracing::warn!("spot NZB {guid}: {problem}");
        return Ok(release);
    }
    Ok(releases::find(guid).await?.unwrap_or(release))
}

async fn grab(release: Release) -> laravel::Result<Response> {
    let files: Vec<nzb::File> = release
        .files_data
        .and_then(|data| serde_json::from_value(data).ok())
        .unwrap_or_default();
    if files.is_empty() {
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
    let Some(user) = user(apikey).await? else {
        return Ok(error(100, "Incorrect user credentials"));
    };
    let allowed = config.allowed_ips.as_deref().unwrap_or_default();
    if !netacl::allowed(allowed, &client_ip(&request, &config)) {
        return Ok(error(100, "API key not allowed from this IP address"));
    }

    let limit = number(&p.limit).map_or(50, |n| n.clamp(1, 100)) as u64;
    let offset = number(&p.offset).map_or(0, |n| n.min(1_000_000_000)) as u64;
    match t {
        "search" | "tvsearch" | "movie" => {
            let search = Search {
                since: number(&p.maxage).and_then(releases::days_ago),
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
        // Not part of Newznab: everything that matches the searches this user follows.
        "watchlist" => {
            let (rows, total) = watchlist::feed(user, limit, offset).await?;
            let items: Vec<newznab::Item> = rows.into_iter().map(Into::into).collect();
            Ok(xml(newznab::rss(&items, total, offset, base, apikey)))
        }
        "get" | "details" => {
            let Some(release) = releases::find(p.id.as_deref().unwrap_or_default()).await? else {
                return Ok(error(300, "No such item"));
            };
            if t == "get" {
                let release = with_nzb(release, p.id.as_deref().unwrap_or_default()).await?;
                grab(release).await
            } else {
                Ok(xml(newznab::rss(&[release.into()], 1, 0, base, apikey)))
            }
        }
        _ => Ok(error(202, "No such function")),
    }
}
