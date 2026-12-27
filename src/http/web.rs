//! The JSON API of the web page (`/web/...`).

use laravel::cache;
use laravel::config::Section;
use laravel::db::{self, col, values};
use laravel::http::{IntoResponse, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::task;
use laravel::time::civil::DateTime;
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::Api;
use crate::downloader::Downloader;
use crate::releases::{self, Search};
use crate::runtime::{self, Import, Jobs};
use crate::sso::{self, Sso};
use crate::usenet::nzb;
use crate::{maintenance, netacl, newznab, scanner, spotnet, watchlist};

/// An error as the web page reads it: a status and `{"detail": "..."}`.
pub struct Fail(StatusCode, String);

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "detail": self.1 }))).into_response()
    }
}

impl From<laravel::Error> for Fail {
    fn from(error: laravel::Error) -> Self {
        tracing::error!("web request failed: {error}");
        Fail(StatusCode::INTERNAL_SERVER_ERROR, "Server error".into())
    }
}

type Reply = Result<Json<Value>, Fail>;

fn fail<T>(status: StatusCode, detail: impl Into<String>) -> Result<T, Fail> {
    Err(Fail(status, detail.into()))
}

fn ok(value: Value) -> Reply {
    Ok(Json(value))
}

#[derive(db::FromRow)]
struct User {
    id: i64,
    username: String,
    is_admin: bool,
}

/// The user of the X-Api-Key header.
async fn user(config: &Api, request: &Request) -> Result<User, Fail> {
    let key = request.header("x-api-key").unwrap_or_default().to_string();
    let user: Option<User> = if key.is_empty() {
        None
    } else {
        db::table("users")
            .filter(col("api_key").eq(key))
            .first()
            .await?
    };
    let Some(user) = user else {
        return fail(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    let allowed = config.allowed_ips.as_deref().unwrap_or_default();
    // A browser signed in at the provider is not held to the address list.
    if !netacl::allowed(allowed, &super::api::client_ip(request, config))
        && sso::session(&laravel::config().section::<Sso>(), request)
            .await?
            .is_none()
    {
        return fail(
            StatusCode::FORBIDDEN,
            "This API key may not be used from your IP address",
        );
    }
    Ok(user)
}

async fn admin(config: &Api, request: &Request) -> Result<User, Fail> {
    let user = user(config, request).await?;
    if !user.is_admin {
        return fail(StatusCode::FORBIDDEN, "Admin only");
    }
    Ok(user)
}

fn iso(time: DateTime) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S").to_string() + "Z"
}

/// The columns of `Release`, without the part list: see `releases::files`.
const COLUMNS: [&str; 40] = [
    "id",
    "guid",
    "name",
    "group_name",
    "poster",
    "posted",
    "size",
    "category",
    "files",
    "grabs",
    "season",
    "episode",
    "title",
    "meta_title",
    "year",
    "imdbid",
    "tvdbid",
    "tmdbid",
    "overview",
    "poster_url",
    "rating",
    "nfo",
    "genres",
    "website",
    "resolution",
    "source",
    "video_codec",
    "hdr",
    "audio",
    "languages",
    "subtitles",
    "edition",
    "release_group",
    "spot_msgid",
    "spot_tag",
    "spot_description",
    "spotter_id",
    "spot_comments",
    "spot_rating",
    "spot_reports",
];

#[derive(db::FromRow)]
struct Release {
    id: i64,
    guid: String,
    name: String,
    group_name: String,
    poster: String,
    posted: DateTime,
    size: i64,
    category: i64,
    files: i64,
    grabs: i64,
    season: Option<i64>,
    episode: Option<i64>,
    title: Option<String>,
    meta_title: Option<String>,
    year: Option<i64>,
    imdbid: Option<String>,
    tvdbid: Option<i64>,
    tmdbid: Option<i64>,
    overview: Option<String>,
    poster_url: Option<String>,
    rating: Option<f64>,
    nfo: Option<String>,
    genres: Option<String>,
    website: Option<String>,
    resolution: Option<String>,
    source: Option<String>,
    video_codec: Option<String>,
    hdr: Option<String>,
    audio: Option<String>,
    languages: Option<String>,
    subtitles: Option<String>,
    edition: Option<String>,
    release_group: Option<String>,
    spot_msgid: Option<String>,
    spot_tag: Option<String>,
    spot_description: Option<String>,
    spotter_id: Option<String>,
    spot_comments: Option<i64>,
    spot_rating: Option<f64>,
    spot_reports: Option<i64>,
}

impl Release {
    fn summary(&self) -> Value {
        let category = u32::try_from(self.category).unwrap_or(8000);
        json!({
            "guid": self.guid, "name": self.name, "category": self.category,
            "category_name": newznab::category_name(category), "size": self.size,
            "posted": iso(self.posted), "grabs": self.grabs, "files": self.files,
            "group": self.group_name, "poster": self.poster,
            "title": self.meta_title.as_ref().or(self.title.as_ref()), "year": self.year,
            "poster_url": self.poster_url, "rating": self.rating, "season": self.season,
            "episode": self.episode, "resolution": self.resolution, "source": self.source,
            "video_codec": self.video_codec, "hdr": self.hdr, "audio": self.audio,
            "languages": self.languages, "subtitles": self.subtitles, "edition": self.edition,
            "release_group": self.release_group, "genres": self.genres,
            "spot": self.spot_msgid.as_deref().is_some_and(|id| !id.is_empty()),
            "spot_comments": self.spot_comments, "spot_rating": self.spot_rating,
            "spot_reports": self.spot_reports, "spot_tag": self.spot_tag,
        })
    }
}

async fn release(guid: &str) -> Result<Release, Fail> {
    let found: Option<Release> = db::table("releases")
        .select(COLUMNS)
        .filter(col("guid").eq(guid.to_string()))
        .first()
        .await?;
    found.ok_or_else(|| Fail(StatusCode::NOT_FOUND, "No such release".into()))
}

pub async fn me(config: Section<Api>, downloader: Section<Downloader>, request: Request) -> Reply {
    let user = user(&config, &request).await?;
    ok(
        json!({ "username": user.username, "is_admin": user.is_admin, "downloader": downloader.name() }),
    )
}

#[laravel::query]
struct SearchParams {
    q: Option<String>,
    cat: Option<String>,
    resolution: Option<String>,
    source: Option<String>,
    lang: Option<String>,
    maxage: Option<String>,
    sort: Option<String>,
    order: Option<String>,
    limit: Option<String>,
    offset: Option<String>,
}

pub async fn search(config: Section<Api>, request: Request) -> Reply {
    user(&config, &request).await?;
    let p: SearchParams = request.query().await.map_err(laravel::Error::from)?;
    let number = |v: &Option<String>| v.as_deref().and_then(|v| v.trim().parse::<i64>().ok());

    let search = Search {
        q: p.q,
        cat: p.cat,
        since: number(&p.maxage)
            .filter(|&d| d >= 0)
            .and_then(releases::days_ago),
        ..Search::default()
    };
    let mut query = releases::query(&search).await?;
    for (column, wanted) in [("resolution", &p.resolution), ("source", &p.source)] {
        if let Some(wanted) = wanted.as_deref().filter(|w| !w.is_empty()) {
            let values: Vec<String> = wanted.split(',').map(str::to_string).collect();
            query = query.filter(col(column).is_in(values));
        }
    }
    // Spoken Dutch or Dutch subtitles, like Spotweb's NL filter.
    match p.lang.as_deref() {
        Some("dutch") => {
            query =
                query.filter(col("languages").like("%Dutch%") | col("subtitles").like("%Dutch%"));
        }
        Some("nlsubs") => query = query.filter(col("subtitles").like("%Dutch%")),
        _ => {}
    }

    let unfiltered = [
        &search.q,
        &search.cat,
        &p.resolution,
        &p.source,
        &p.lang,
        &p.maxage,
    ]
    .iter()
    .all(|v| v.as_deref().is_none_or(str::is_empty));
    let (total, more) = if unfiltered {
        (db::table("releases").count().await?, false)
    } else {
        releases::count(query.clone()).await?
    };

    let column = match p.sort.as_deref() {
        Some("size") => "size",
        Some("title") => "searchname",
        Some("rating") => "rating",
        Some("grabs") => "grabs",
        _ => "posted",
    };
    let ascending = p.order.as_deref() == Some("asc");
    // Only the rating can be empty; those rows go last.
    if column == "rating" {
        query = query.order_by(db::raw!("rating is null"));
    }
    query = query.order_by(if ascending {
        col(column).asc()
    } else {
        col(column).desc()
    });
    let rows: Vec<Release> = query
        .select(COLUMNS)
        .order_by(col("posted").desc())
        .limit(number(&p.limit).map_or(50, |n| n.clamp(1, 200)) as u64)
        .offset(number(&p.offset).map_or(0, |n| n.clamp(0, 1_000_000_000)) as u64)
        .get()
        .await?;
    let items: Vec<Value> = rows.iter().map(Release::summary).collect();
    ok(json!({ "total": total, "more": more, "items": items }))
}

/// The searches this user follows, with what they found in the last week.
pub async fn watchlist(config: Section<Api>, request: Request) -> Reply {
    let user = user(&config, &request).await?;
    let mut list = Vec::new();
    for watch in watchlist::of(user.id).await? {
        let recent = Search {
            since: releases::days_ago(7),
            ..watch.search()
        };
        let (found, more) = releases::count(releases::query(&recent).await?).await?;
        let category = watch.cat.and_then(|cat| u32::try_from(cat).ok());
        list.push(json!({
            "id": watch.id, "q": watch.q, "cat": watch.cat,
            "category_name": category.map(newznab::category_name), "week": found, "more": more,
        }));
    }
    ok(Value::Array(list))
}

pub async fn add_watch(config: Section<Api>, request: Request) -> Reply {
    let user = user(&config, &request).await?;
    let input = body(&request);
    let q = input["q"].as_str().unwrap_or_default().trim();
    // A search without a letter or digit would follow every release.
    if releases::match_query(q).is_empty() || q.chars().count() > watchlist::MAX_LENGTH {
        return fail(StatusCode::BAD_REQUEST, "Not a search that can be followed");
    }
    let cat = match &input["cat"] {
        Value::Null => None,
        cat => match cat.as_i64().filter(|c| (1000..10_000).contains(c)) {
            Some(cat) => Some(cat),
            None => return fail(StatusCode::BAD_REQUEST, "Not a category"),
        },
    };
    if watchlist::of(user.id).await?.len() as u64 >= watchlist::MAX {
        return fail(StatusCode::BAD_REQUEST, "The watchlist is full");
    }
    if !watchlist::add(user.id, q, cat).await? {
        return fail(StatusCode::CONFLICT, "This is on your watchlist already");
    }
    ok(json!({ "ok": true }))
}

pub async fn delete_watch(
    config: Section<Api>,
    Params(id): Params<i64>,
    request: Request,
) -> Reply {
    let user = user(&config, &request).await?;
    if !watchlist::remove(user.id, id).await? {
        return fail(StatusCode::NOT_FOUND, "Not on your watchlist");
    }
    ok(json!({ "ok": true }))
}

#[derive(db::FromRow, Serialize, serde::Deserialize, Clone)]
struct Count {
    category: i64,
    n: i64,
}

/// The category tree with counts, for the sidebar.
pub async fn categories(config: Section<Api>, request: Request) -> Reply {
    user(&config, &request).await?;
    // Counting millions of releases takes a second: once a minute is enough.
    let counts: Vec<Count> = cache::remember("category-counts", 1.minute(), async || {
        db::default_connection()?
            .query("SELECT category, count(*) AS n FROM releases GROUP BY category")
            .select_as::<Count>()
            .await
    })
    .await?;
    let tree: Vec<Value> = newznab::CATEGORIES
        .iter()
        .map(|&(parent, name, subs)| {
            let range = i64::from(parent)..i64::from(parent) + 1000;
            let of = |id: u32| {
                counts
                    .iter()
                    .filter(|c| c.category == i64::from(id))
                    .map(|c| c.n)
                    .sum::<i64>()
            };
            json!({
                "id": parent,
                "name": name,
                "count": counts.iter().filter(|c| range.contains(&c.category)).map(|c| c.n).sum::<i64>(),
                "subs": subs.iter().map(|&(id, name)| json!({ "id": id, "name": name, "count": of(id) }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    ok(json!({ "total": counts.iter().map(|c| c.n).sum::<i64>(), "categories": tree }))
}

#[derive(db::FromRow)]
struct Comment {
    poster: Option<String>,
    posted: DateTime,
    rating: i64,
    body: Option<String>,
    spotter_id: Option<String>,
}

pub async fn show(config: Section<Api>, Params(guid): Params<String>, request: Request) -> Reply {
    user(&config, &request).await?;
    let r = release(&guid).await?;
    let comments: Vec<Comment> = match &r.spot_msgid {
        Some(spot) => {
            db::table("spot_comments")
                .filter(col("spot_msgid").eq(spot.clone()))
                .filter(col("verified").eq(true))
                .order_by(col("posted").asc())
                .limit(200)
                .get()
                .await?
        }
        None => Vec::new(),
    };
    let comments: Vec<Value> = comments
        .into_iter()
        .map(|c| {
            json!({
                "poster": c.poster, "posted": iso(c.posted),
                "rating": (c.rating != 0).then_some(c.rating), "body": c.body,
                "spotter_id": c.spotter_id,
            })
        })
        .collect();
    let files: Vec<Value> = releases::files(r.id)
        .await?
        .iter()
        .map(|file| {
            let size: i64 = file.parts.iter().filter_map(|part| part.2.as_i64()).sum();
            json!({ "name": file.name, "parts": file.parts.len(), "total": file.total, "size": size })
        })
        .collect();

    let mut body = r.summary();
    let extra = json!({
        "title": r.meta_title.as_ref().or(r.title.as_ref()).unwrap_or(&r.name),
        "overview": r.overview, "imdbid": r.imdbid, "tvdbid": r.tvdbid, "tmdbid": r.tmdbid,
        "nfo": r.nfo, "website": r.website, "spot_description": r.spot_description,
        "spotter_id": r.spotter_id, "spot_msgid": r.spot_msgid, "comments": comments,
        "file_list": files,
    });
    if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
        body.extend(extra);
    }
    ok(body)
}

pub async fn send(
    config: Section<Api>,
    downloader: Section<Downloader>,
    Params(guid): Params<String>,
    request: Request,
) -> Reply {
    user(&config, &request).await?;
    let mut r = release(&guid).await?;
    let mut files = releases::files(r.id).await?;
    if r.spot_msgid.is_some() && files.is_empty() {
        // A spot's NZB is downloaded the first time it is wanted.
        if let Err(problem) = spotnet::ensure_nzb(r.id, runtime::connector()).await {
            return fail(
                StatusCode::BAD_GATEWAY,
                &format!("NZB not available: {problem}"),
            );
        }
        r = release(&guid).await?;
        files = releases::files(r.id).await?;
    }
    if files.is_empty() {
        return fail(StatusCode::BAD_GATEWAY, "NZB not available");
    }
    let meta = nzb::Release {
        name: &r.name,
        poster: &r.poster,
        group_name: &r.group_name,
        posted: r
            .posted
            .in_tz("UTC")
            .map_err(laravel::Error::from)?
            .timestamp()
            .as_second(),
    };
    let Ok(body) = nzb::build(&meta, &files) else {
        return fail(
            StatusCode::BAD_GATEWAY,
            "NZB not available: too many segments",
        );
    };
    if let Err(problem) = downloader.send(&body, &r.name, r.category).await {
        return fail(StatusCode::BAD_GATEWAY, problem);
    }
    releases::count_grab(r.id).await?;
    ok(json!({ "ok": true, "downloader": downloader.name() }))
}

pub async fn stats(config: Section<Api>, request: Request) -> Reply {
    user(&config, &request).await?;
    #[derive(db::FromRow)]
    struct Newest {
        posted: DateTime,
    }
    let newest: Option<Newest> = db::table("releases")
        .select(["posted"])
        .order_by(col("posted").desc())
        .first()
        .await?;
    ok(json!({
        "releases": db::table("releases").count().await?,
        "groups": db::table("groups").count().await?,
        "newest": newest.map(|n| iso(n.posted)),
    }))
}

#[derive(db::FromRow)]
struct Group {
    id: i64,
    name: String,
    active: bool,
    last_article: i64,
    server_first: Option<i64>,
    server_last: Option<i64>,
    scanned_at: Option<DateTime>,
    last_error: Option<String>,
}

impl Group {
    fn json(&self) -> Value {
        let initial: i64 = runtime::env_or("INITIAL_ARTICLES", 200_000);
        let backlog = self.server_last.filter(|&last| last != 0).map(|last| {
            let start = if self.last_article != 0 {
                self.last_article
            } else {
                self.server_first.unwrap_or(0).max(last - initial)
            };
            (last - start).max(0)
        });
        json!({
            "name": self.name, "active": self.active, "last_article": self.last_article,
            "server_first": self.server_first, "server_last": self.server_last, "backlog": backlog,
            "scanned_at": self.scanned_at.map(iso), "error": self.last_error,
        })
    }
}

async fn group(name: &str) -> Result<Group, Fail> {
    let found: Option<Group> = db::table("groups")
        .filter(col("name").eq(name.to_string()))
        .first()
        .await?;
    found.ok_or_else(|| Fail(StatusCode::NOT_FOUND, "No such group".into()))
}

pub async fn groups(config: Section<Api>, request: Request) -> Reply {
    admin(&config, &request).await?;
    let groups: Vec<Group> = db::table("groups")
        .order_by(col("name").asc())
        .get()
        .await?;
    ok(Value::Array(groups.iter().map(Group::json).collect()))
}

/// The JSON body; a missing or broken one is an empty object.
fn body(request: &Request) -> Value {
    request.json::<Value>().unwrap_or_else(|_| json!({}))
}

pub async fn add_group(config: Section<Api>, request: Request) -> Reply {
    admin(&config, &request).await?;
    let input = body(&request);
    let name = input["name"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if !runtime::group_name_ok(&name) {
        return fail(
            StatusCode::BAD_REQUEST,
            "Not a valid group name (letters, digits and . + _ - only)",
        );
    }
    if group(&name).await.is_ok() {
        return fail(StatusCode::BAD_REQUEST, "Group is empty or already added");
    }
    db::table("groups")
        .insert(values! { name: name, last_article: 0, active: true })
        .await?;
    ok(json!({ "ok": true }))
}

pub async fn set_group(
    config: Section<Api>,
    Params(name): Params<String>,
    request: Request,
) -> Reply {
    admin(&config, &request).await?;
    let Some(active) = body(&request)["active"].as_bool() else {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "active must be true or false",
        );
    };
    let found = group(&name).await?;
    let row = db::table("groups").filter(col("id").eq(found.id));
    if active && !found.active {
        // Switched on by hand: forget why it was switched off.
        row.clone()
            .update(values! { headers_seen: None::<i64>, binaries_seen: None::<i64> })
            .await?;
        if found
            .last_error
            .as_deref()
            .is_some_and(|e| e.starts_with("Skipped: "))
        {
            row.clone()
                .update(values! { last_error: None::<String> })
                .await?;
        }
    }
    row.update(values! { active: active }).await?;
    ok(group(&name).await?.json())
}

pub async fn delete_group(
    config: Section<Api>,
    Params(name): Params<String>,
    request: Request,
) -> Reply {
    admin(&config, &request).await?;
    let id = group(&name).await?.id;
    db::transaction(async |_| {
        db::table("collection_chunks")
            .filter(db::raw!(
                "collection_id in (select id from collections where group_id = {id})"
            ))
            .delete()
            .await?;
        db::table("collections")
            .filter(col("group_id").eq(id))
            .delete()
            .await?;
        db::table("groups")
            .filter(col("id").eq(id))
            .delete()
            .await?;
        Ok(())
    })
    .await?;
    ok(json!({ "ok": true }))
}

/// Start adding the provider's groups in the background; follow it with GET /web/jobs.
pub async fn import_groups(
    config: Section<Api>,
    jobs: Inject<Jobs>,
    request: Request,
) -> Result<(StatusCode, Json<Value>), Fail> {
    admin(&config, &request).await?;
    let Some(connector) = runtime::connector() else {
        return fail(StatusCode::BAD_REQUEST, "NNTP_HOST is not set");
    };
    let input = body(&request);
    let pattern = match input["pattern"].as_str().map(str::trim) {
        None => "alt.binaries.*".to_string(),
        Some("") => "*".to_string(),
        Some(pattern) => pattern.to_string(),
    };
    if !runtime::group_pattern_ok(&pattern) {
        return fail(StatusCode::BAD_REQUEST, "Not a valid group pattern");
    }
    let min_articles = input["min_articles"].as_i64().unwrap_or(1).max(0) as u64;
    let only = input["only"].as_bool().unwrap_or(false);

    let jobs = (*jobs).clone();
    let started = jobs.with(|state| {
        if state.import.as_ref().is_some_and(|i| i.state == "running") {
            return None;
        }
        state.import = Some(Import {
            state: "running".into(),
            pattern: Some(pattern.clone()),
            matched: 0,
            added: 0,
            error: None,
            started: Some(runtime::now_iso()),
            finished: None,
        });
        state.import.clone()
    });
    let Some(started) = started else {
        return fail(StatusCode::CONFLICT, "An import is already running");
    };
    task::background(async move {
        let result = runtime::import_groups(&connector, &pattern, min_articles, only).await;
        jobs.with(|state| {
            if let Some(import) = &mut state.import {
                match result {
                    Ok((added, matched)) => {
                        (import.added, import.matched) = (added, matched);
                        import.state = "done".into();
                    }
                    Err(error) => {
                        tracing::warn!("group import failed: {error}");
                        import.error = Some("the group list could not be read".into());
                        import.state = "failed".into();
                    }
                }
                import.finished = Some(runtime::now_iso());
            }
        });
        Ok(())
    })?;
    Ok((StatusCode::ACCEPTED, Json(json!(started))))
}

/// "Pull now": scan all active groups, or only the given ones.
pub async fn pull(
    config: Section<Api>,
    jobs: Inject<Jobs>,
    request: Request,
) -> Result<(StatusCode, Json<Value>), Fail> {
    admin(&config, &request).await?;
    if runtime::env("NNTP_HOST").is_none() {
        return fail(StatusCode::BAD_REQUEST, "NNTP_HOST is not set");
    }
    let input = body(&request);
    let names: Vec<String> = input["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .take(5000)
        .filter_map(|n| n.as_str())
        .map(|n| n.trim().to_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    for name in &names {
        if group(name).await.is_err() {
            return fail(StatusCode::NOT_FOUND, format!("Unknown group: {name}"));
        }
    }
    jobs.with(|state| {
        if names.is_empty() {
            state.pull_all = true;
        } else {
            state.requested.extend(names);
        }
    });
    Ok((StatusCode::ACCEPTED, Json(jobs.status()["scanner"].clone())))
}

pub async fn job_status(config: Section<Api>, jobs: Inject<Jobs>, request: Request) -> Reply {
    user(&config, &request).await?;
    ok(jobs.status())
}

fn start_maintenance<F>(jobs: Jobs, name: &'static str, work: F) -> Reply
where
    F: std::future::Future<Output = laravel::Result<Value>> + Send + 'static,
{
    let running = jobs.with(|state| {
        let running = state.maintenance.clone();
        if running.is_none() {
            state.maintenance = Some(name.to_string());
        }
        running
    });
    if let Some(running) = running {
        return fail(StatusCode::CONFLICT, format!("{running} is still running"));
    }
    task::background(async move {
        let result = work.await;
        jobs.with(|state| {
            state.maintenance = None;
            state.last_maintenance = Some(match result {
                Ok(result) => json!({ "job": name, "result": result, "at": runtime::now_iso() }),
                Err(error) => {
                    tracing::error!("{name} failed: {error}");
                    json!({ "job": name, "error": "it failed, see the log", "at": runtime::now_iso() })
                }
            });
        });
        Ok(())
    })?;
    ok(json!({ "started": name }))
}

#[laravel::query]
struct ReindexParams {
    since: Option<String>,
    category: Option<String>,
}

pub async fn reindex(config: Section<Api>, jobs: Inject<Jobs>, request: Request) -> Reply {
    admin(&config, &request).await?;
    let p: ReindexParams = request.query().await.map_err(laravel::Error::from)?;
    let since = p.since.filter(|s| !s.is_empty());
    if since
        .as_deref()
        .is_some_and(|s| s.parse::<laravel::time::civil::Date>().is_err())
    {
        return fail(
            StatusCode::BAD_REQUEST,
            "since must be a date like 2026-01-31",
        );
    }
    let category = p.category.and_then(|c| c.parse().ok());
    start_maintenance((*jobs).clone(), "reindex", async move {
        let (seen, changed) = maintenance::reindex(since, category).await?;
        Ok(json!({ "seen": seen, "changed": changed }))
    })
}

pub async fn cleanup(config: Section<Api>, jobs: Inject<Jobs>, request: Request) -> Reply {
    admin(&config, &request).await?;
    start_maintenance((*jobs).clone(), "cleanup", async {
        let removed = runtime::clean().await?;
        Ok(json!({
            "retention": removed.retention,
            "obfuscated": removed.obfuscated,
            "adult": removed.adult,
        }))
    })
}

pub async fn maintenance_status(
    config: Section<Api>,
    jobs: Inject<Jobs>,
    request: Request,
) -> Reply {
    admin(&config, &request).await?;
    let filters = runtime::filters();
    let (running, last) = jobs.with(|s| (s.maintenance.clone(), s.last_maintenance.clone()));
    let mut body = json!({
        "running": running,
        "last": last,
        "retention_days": filters.retention_days,
        "skip_obfuscated": filters.skip_obfuscated,
        "maintenance_at": std::env::var("MAINTENANCE_AT").unwrap_or_else(|_| "04:30".into()),
    });
    if filters.retention_days > 0 {
        let cut = releases::days_ago(filters.retention_days)
            .map(|d| scanner::stored(d.in_tz("UTC").map_or(0, |z| z.timestamp().as_second())));
        if let Some(cut) = cut {
            body["older_than_retention"] = db::table("releases")
                .filter(col("posted").lt(cut))
                .count()
                .await?
                .into();
        }
    }
    ok(body)
}

pub async fn spotnet_status(config: Section<Api>, request: Request) -> Reply {
    admin(&config, &request).await?;
    ok(spotnet::status().await?)
}
