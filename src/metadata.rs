//! Posters and descriptions: TV from TVmaze (no key), movies from TMDB when TMDB_API_KEY is set,
//! else from Cinemeta (no key; Stremio's IMDb-based catalogue). Also reads the NFO files of releases.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use laravel::cache;
use laravel::db::{self, col, values};
use laravel::http::client;
use laravel::prelude::*;
use laravel::time::Timestamp;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::runtime::{env, env_or};
use crate::scanner::stored;
use crate::usenet::nntp::Pool;

pub struct Settings {
    pub tmdb_key: Option<String>,
    pub per_pass: u64,
    pub workers: usize,
    /// None when CINEMETA is not 1.
    pub cinemeta: Option<String>,
}

pub fn settings() -> Settings {
    let cinemeta = env("CINEMETA_URL").unwrap_or_else(|| "https://v3-cinemeta.strem.io".into());
    Settings {
        tmdb_key: env("TMDB_API_KEY"),
        per_pass: env_or("ENRICH_PER_PASS", 1000),
        workers: env_or("ENRICH_WORKERS", 8).max(1),
        cinemeta: env("CINEMETA")
            .is_none_or(|v| v == "1")
            .then(|| cinemeta.trim_end_matches('/').to_string()),
    }
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct Info {
    pub meta_title: Option<String>,
    pub year: Option<i64>,
    pub overview: Option<String>,
    pub poster_url: Option<String>,
    pub rating: Option<f64>,
    pub imdbid: Option<String>,
    pub tvdbid: Option<i64>,
    pub tmdbid: Option<i64>,
    pub genres: Option<String>,
    pub website: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Wanted {
    tv: bool,
    title: String,
    /// Movies only: a show's year is its premiere, not the file's.
    year: Option<i64>,
}

/// Spaces the requests to one site, so parallel lookups stay inside its rate limit.
async fn wait_turn(host: &'static str, per_second: u64) {
    static NEXT: LazyLock<Mutex<HashMap<&str, Instant>>> = LazyLock::new(Default::default);
    let at = {
        let mut next = NEXT.lock().unwrap_or_else(|p| p.into_inner());
        let slot = next.entry(host).or_insert_with(Instant::now);
        let at = (*slot).max(Instant::now());
        *slot = at + Duration::from_millis(1000 / per_second);
        at
    };
    tokio::time::sleep_until(at.into()).await;
}

/// The JSON at `url`; None for a 404.
async fn get(url: &str, query: Value) -> Result<Option<Value>, String> {
    let (host, per_second) = if url.starts_with("https://api.tvmaze.com") {
        ("tvmaze", 2) // 20 calls per 10 s
    } else if url.starts_with("https://api.themoviedb.org") {
        ("tmdb", 20)
    } else {
        ("cinemeta", 5)
    };
    for attempt in 1..=2 {
        wait_turn(host, per_second).await;
        let response = client::get(url)
            .query(query.clone())
            .header("user-agent", "nzbforge/0.1")
            .header("accept", "application/json")
            .timeout(20.seconds())
            .await
            // The error text could name the address, which can carry an API key.
            .map_err(|_| format!("{host}: request failed"))?;
        let status = response.status().as_u16();
        if status == 429 && attempt == 1 {
            let wait = response
                .header("retry-after")
                .and_then(|v| v.parse().ok())
                .unwrap_or(2u64);
            tokio::time::sleep(Duration::from_secs(wait.min(10))).await;
            continue;
        }
        if status == 404 {
            return Ok(None);
        }
        if !response.successful() {
            return Err(format!("{host}: HTTP {status}"));
        }
        if response.bytes().len() > 4 << 20 {
            return Err(format!("{host}: answer too large"));
        }
        return response
            .json::<Value>()
            .map(Some)
            .map_err(|_| format!("{host}: unreadable answer"));
    }
    Err(format!("{host}: rate limited"))
}

/// The address if it is plain http(s): it ends up as a link or an image in the browser.
fn web_address(url: Option<String>) -> Option<String> {
    url.map(|u| u.trim().to_string()).filter(|u| {
        let lower = u.to_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    })
}

/// Text without HTML tags, entities decoded, white space collapsed.
pub fn clean(value: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^>]+>").unwrap());
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("&(#[0-9]+|#x[0-9a-fA-F]+|amp|lt|gt|quot|apos|nbsp);").unwrap()
    });
    let value = TAG.replace_all(value, " ");
    let value = ENTITY.replace_all(&value, |found: &regex::Captures| {
        let code = |n: Option<u32>| n.and_then(char::from_u32).unwrap_or(' ').to_string();
        match &found[1] {
            "amp" => "&".into(),
            "lt" => "<".into(),
            "gt" => ">".into(),
            "quot" => "\"".into(),
            "apos" => "'".into(),
            "nbsp" => " ".into(),
            hex if hex.starts_with("#x") => code(u32::from_str_radix(&hex[2..], 16).ok()),
            number => code(number[1..].parse().ok()),
        }
    });
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text(value: &Value) -> Option<String> {
    value.as_str().filter(|v| !v.is_empty()).map(str::to_string)
}

fn year_of(value: &Value) -> Option<i64> {
    value.as_str()?.get(..4)?.parse().ok()
}

fn names(value: &Value) -> Option<String> {
    let names: Vec<&str> = value.as_array()?.iter().filter_map(Value::as_str).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

async fn tvmaze(title: &str) -> Result<Option<Info>, String> {
    let url = "https://api.tvmaze.com/singlesearch/shows";
    let Some(show) = get(url, json!({ "q": title })).await? else {
        return Ok(None);
    };
    Ok(Some(Info {
        meta_title: text(&show["name"]),
        year: year_of(&show["premiered"]),
        overview: show["summary"].as_str().map(clean),
        poster_url: text(&show["image"]["medium"]),
        rating: show["rating"]["average"].as_f64(),
        imdbid: text(&show["externals"]["imdb"]),
        tvdbid: show["externals"]["thetvdb"].as_i64(),
        genres: names(&show["genres"]),
        website: text(&show["url"]),
        ..Info::default()
    }))
}

fn tmdb_genre(id: i64) -> Option<&'static str> {
    Some(match id {
        28 => "Action",
        12 => "Adventure",
        16 => "Animation",
        35 => "Comedy",
        80 => "Crime",
        99 => "Documentary",
        18 => "Drama",
        10751 => "Family",
        14 => "Fantasy",
        36 => "History",
        27 => "Horror",
        10402 => "Music",
        9648 => "Mystery",
        10749 => "Romance",
        878 => "Science Fiction",
        10770 => "TV Movie",
        53 => "Thriller",
        10752 => "War",
        37 => "Western",
        _ => return None,
    })
}

async fn tmdb_movie(key: &str, title: &str, year: Option<i64>) -> Result<Option<Info>, String> {
    let mut query = json!({ "api_key": key, "query": title });
    if let Some(year) = year {
        query["year"] = year.into();
    }
    let found = get("https://api.themoviedb.org/3/search/movie", query).await?;
    let Some(movie) = found.as_ref().and_then(|f| f["results"].get(0)) else {
        return Ok(None);
    };
    let Some(id) = movie["id"].as_i64() else {
        return Ok(None);
    };
    let url = format!("https://api.themoviedb.org/3/movie/{id}/external_ids");
    let external = get(&url, json!({ "api_key": key }))
        .await
        .unwrap_or_default();
    let genres: Vec<&str> = movie["genre_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| tmdb_genre(g.as_i64()?))
        .collect();
    Ok(Some(Info {
        meta_title: text(&movie["title"]),
        year: year_of(&movie["release_date"]),
        overview: movie["overview"].as_str().map(clean),
        poster_url: text(&movie["poster_path"])
            .map(|path| format!("https://image.tmdb.org/t/p/w342{path}")),
        rating: movie["vote_average"]
            .as_f64()
            .filter(|&r| r > 0.0)
            .map(|r| (r * 10.0).round() / 10.0),
        imdbid: external.and_then(|e| text(&e["imdb_id"])),
        tmdbid: Some(id),
        genres: (!genres.is_empty()).then(|| genres.join(", ")),
        website: Some(format!("https://www.themoviedb.org/movie/{id}")),
        ..Info::default()
    }))
}

fn simple(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// One path segment, percent-encoded.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Search the catalogue, pick the best title and year match, then fetch its details.
async fn cinemeta(base: &str, wanted: &Wanted) -> Result<Option<Info>, String> {
    let kind = if wanted.tv { "series" } else { "movie" };
    let url = format!(
        "{base}/catalog/{kind}/top/search={}.json",
        encode(&wanted.title)
    );
    let found = get(&url, json!({})).await?.unwrap_or_default();
    // (title and year, year, title): higher is better.
    let score = |meta: &Value| {
        let same_name = simple(meta["name"].as_str().unwrap_or_default()) == simple(&wanted.title);
        let year_ok = wanted.year.is_none_or(|year| {
            year_of(&meta["releaseInfo"]).is_some_and(|y| (y - year).abs() <= 1)
        });
        (same_name && year_ok, year_ok, same_name)
    };
    let mut best: Option<&Value> = None;
    // The first (most relevant) one wins a tie.
    for meta in found["metas"].as_array().into_iter().flatten().take(10) {
        if best.is_none_or(|b| score(meta) > score(b)) {
            best = Some(meta);
        }
    }
    let Some(best) = best else { return Ok(None) };
    if !wanted.tv && wanted.year.is_some() && !score(best).1 {
        return Ok(None); // the wrong film is worse than no film
    }
    let Some(id) = best["id"].as_str() else {
        return Ok(None);
    };
    let url = format!("{base}/meta/{kind}/{}.json", encode(id));
    let details = get(&url, json!({})).await?.unwrap_or_default();
    let d = &details["meta"];
    let imdb = text(&d["imdb_id"])
        .or_else(|| text(&best["imdb_id"]))
        .unwrap_or_else(|| id.to_string());
    let imdb = imdb.starts_with("tt").then_some(imdb);
    let number = |v: &Value| v.as_i64().or_else(|| v.as_str()?.parse().ok());
    Ok(Some(Info {
        meta_title: text(&d["name"]).or_else(|| text(&best["name"])),
        year: year_of(&d["year"])
            .or_else(|| year_of(&d["releaseInfo"]))
            .or_else(|| year_of(&best["releaseInfo"])),
        overview: d["description"].as_str().map(clean),
        poster_url: text(&d["poster"]).or_else(|| text(&best["poster"])),
        rating: d["imdbRating"]
            .as_str()
            .and_then(|r| r.parse().ok())
            .or_else(|| d["imdbRating"].as_f64()),
        website: imdb
            .as_ref()
            .map(|imdb| format!("https://www.imdb.com/title/{imdb}/")),
        imdbid: imdb,
        genres: names(&d["genres"]).or_else(|| names(&d["genre"])),
        tmdbid: number(&d["moviedb_id"]),
        tvdbid: number(&d["tvdb_id"]),
    }))
}

/// The first source that knows the title wins; when one fails the next is tried.
async fn lookup(settings: &Settings, wanted: &Wanted) -> Result<Option<Info>, String> {
    let mut failure = None;
    let first = if wanted.tv {
        Some(tvmaze(&wanted.title).await)
    } else if let Some(key) = &settings.tmdb_key {
        Some(tmdb_movie(key, &wanted.title, wanted.year).await)
    } else {
        None
    };
    match first {
        Some(Ok(Some(info))) => return Ok(Some(info)),
        Some(Err(error)) => failure = Some(error),
        _ => {}
    }
    if let Some(base) = &settings.cinemeta {
        match cinemeta(base, wanted).await {
            Ok(Some(info)) => return Ok(Some(info)),
            Ok(None) => {}
            Err(error) => failure = Some(error),
        }
    }
    failure.map_or(Ok(None), Err)
}

#[derive(db::FromRow)]
struct Pending {
    id: i64,
    category: i64,
    title: String,
    year: Option<i64>,
}

impl Pending {
    fn wanted(&self) -> Wanted {
        let tv = self.category >= 5000;
        Wanted {
            tv,
            title: self.title.clone(),
            year: self.year.filter(|_| !tv),
        }
    }
}

/// What an earlier release with the same title (an earlier episode, say) already has.
async fn earlier(wanted: &Wanted) -> laravel::Result<Option<Info>> {
    #[derive(db::FromRow)]
    struct Row {
        meta_title: Option<String>,
        year: Option<i64>,
        overview: Option<String>,
        poster_url: Option<String>,
        rating: Option<f64>,
        imdbid: Option<String>,
        tvdbid: Option<i64>,
        tmdbid: Option<i64>,
        genres: Option<String>,
        website: Option<String>,
    }
    let low = if wanted.tv { 5000 } else { 2000 };
    let mut query = db::table("releases")
        .filter(col("category").ge(low))
        .filter(col("category").lt(low + 1000))
        .filter(col("title").eq(wanted.title.clone()))
        .filter(col("meta_title").is_not_null())
        .filter(col("genres").is_not_null());
    if let Some(year) = wanted.year {
        query = query.filter(col("year").eq(year));
    }
    let row: Option<Row> = query.order_by(col("enriched_at").desc()).first().await?;
    Ok(row.map(|r| Info {
        meta_title: r.meta_title,
        year: r.year,
        overview: r.overview,
        poster_url: r.poster_url,
        rating: r.rating,
        imdbid: r.imdbid,
        tvdbid: r.tvdbid,
        tmdbid: r.tmdbid,
        genres: r.genres,
        website: r.website,
    }))
}

async fn save(id: i64, info: Option<&Info>) -> laravel::Result<()> {
    let release = || db::table("releases").filter(col("id").eq(id));
    if let Some(info) = info {
        macro_rules! set {
            ($field:ident, $value:expr) => {
                if let Some(value) = $value {
                    release().update(values! { $field: value }).await?;
                }
            };
        }
        let filled = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
        set!(meta_title, filled(&info.meta_title));
        set!(year, info.year);
        set!(overview, filled(&info.overview));
        set!(poster_url, web_address(info.poster_url.clone()));
        set!(rating, info.rating);
        set!(imdbid, filled(&info.imdbid));
        set!(tvdbid, info.tvdbid);
        set!(tmdbid, info.tmdbid);
        set!(website, web_address(info.website.clone()));
        release()
            .update(values! { genres: info.genres.clone().unwrap_or_default() })
            .await?;
    }
    // "Looked up, none known" stops checking it again on every pass.
    release()
        .filter(col("genres").is_null())
        .update(values! { genres: "".to_string() })
        .await?;
    release()
        .update(values! { enriched_at: stored(Timestamp::now().as_second()) })
        .await?;
    Ok(())
}

/// Look up TV and movie releases without details. Returns how many were matched.
pub async fn enrich_pending(settings: &Settings) -> laravel::Result<u64> {
    let movies = settings.tmdb_key.is_some() || settings.cinemeta.is_some();
    let rows: Vec<Pending> = db::default_connection()?
        .query(
            // New releases, plus ones matched before genres were stored.
            "SELECT id, category, title, year FROM releases WHERE title IS NOT NULL \
             AND (category BETWEEN 5000 AND 5999 OR (? AND category BETWEEN 2000 AND 2999)) \
             AND (enriched_at IS NULL OR (meta_title IS NOT NULL AND genres IS NULL)) \
             ORDER BY posted DESC LIMIT ?",
        )
        .bind(movies)
        .bind(settings.per_pass as i64)
        .select_as()
        .await?;
    let mut results: HashMap<Wanted, Option<Info>> = HashMap::new();
    let mut missing = HashSet::new();
    let key = |w: &Wanted| {
        format!(
            "metadata:{}:{}:{}",
            w.tv,
            w.year.unwrap_or(0),
            w.title.to_lowercase()
        )
    };
    for wanted in rows.iter().map(Pending::wanted) {
        if results.contains_key(&wanted) || missing.contains(&wanted) {
            continue;
        }
        // An answer of an earlier pass (also "not found"), then what the database has.
        if let Some((info,)) = cache::get::<(Option<Info>,)>(&key(&wanted)).await? {
            results.insert(wanted, info);
        } else if let Some(info) = earlier(&wanted).await? {
            results.insert(wanted, Some(info));
        } else {
            missing.insert(wanted);
        }
    }
    let answers: Vec<(Wanted, Result<Option<Info>, String>)> = stream::iter(missing)
        .map(|wanted| async move {
            let answer = lookup(settings, &wanted).await;
            (wanted, answer)
        })
        .buffer_unordered(settings.workers)
        .collect()
        .await;
    for (wanted, answer) in answers {
        match answer {
            Ok(info) => {
                cache::put(&key(&wanted), (info.clone(),), 12.hours()).await?;
                results.insert(wanted, info);
            }
            // It stays pending; the next pass tries again.
            Err(error) => tracing::warn!("lookup failed for {:?}: {error}", wanted.title),
        }
    }
    let mut found = 0;
    for row in &rows {
        if let Some(info) = results.get(&row.wanted()) {
            found += u64::from(info.is_some());
            save(row.id, info.as_ref()).await?;
        }
    }
    if !rows.is_empty() {
        tracing::info!("enrich: {found} of {} releases matched", rows.len());
    }
    Ok(found)
}

/// yEnc body lines as the bytes they encode.
pub fn yenc_decode(lines: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in lines {
        if line.starts_with(b"=ybegin") {
            inside = true;
        } else if line.starts_with(b"=yend") {
            break;
        } else if inside && !line.starts_with(b"=ypart") {
            let mut escaped = false;
            for &byte in line {
                if escaped {
                    out.push(byte.wrapping_sub(106));
                    escaped = false;
                } else if byte == b'=' {
                    escaped = true;
                } else {
                    out.push(byte.wrapping_sub(42));
                }
            }
        }
    }
    out
}

/// UTF-8 when it is that, else the DOS code page NFO art is drawn in.
pub fn nfo_text(data: &[u8]) -> String {
    const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    let data: Vec<u8> = data
        .iter()
        .take(20_000)
        .copied()
        .filter(|&b| b != 0)
        .collect();
    String::from_utf8(data).unwrap_or_else(|error| {
        let high: Vec<char> = CP437.chars().collect();
        error
            .into_bytes()
            .iter()
            .map(|&b| {
                if b < 0x80 {
                    char::from(b)
                } else {
                    high[usize::from(b - 0x80)]
                }
            })
            .collect()
    })
}

/// Download the first segment of the .nfo of the newest releases not looked at yet.
pub async fn fetch_nfos(pool: &mut Pool, limit: usize) -> laravel::Result<u64> {
    #[derive(db::FromRow)]
    struct Unread {
        id: i64,
        files_data: Value,
    }
    let rows: Vec<Unread> = db::table("releases")
        .select(["id", "files_data"])
        .filter(col("nfo_at").is_null())
        .order_by(col("posted").desc())
        .limit(limit as u64 * 5)
        .get()
        .await?;
    let (mut ids, mut segments, mut without) = (Vec::new(), Vec::new(), Vec::new());
    for row in rows {
        if ids.len() >= limit {
            break;
        }
        let segment = row
            .files_data
            .as_array()
            .into_iter()
            .flatten()
            .find(|f| {
                f["name"]
                    .as_str()
                    .is_some_and(|n| n.to_lowercase().ends_with(".nfo"))
            })
            .and_then(|f| f["parts"][0][1].as_str());
        match segment {
            Some(segment) => {
                ids.push(row.id);
                segments.push(segment.to_string());
            }
            None => without.push(row.id),
        }
    }
    let now = stored(Timestamp::now().as_second());
    for chunk in without.chunks(500) {
        db::table("releases")
            .filter(col("id").is_in(chunk.to_vec()))
            .update(values! { nfo_at: now.clone() })
            .await?;
    }
    let bodies = pool.fetch_all("BODY", &segments).await;
    let mut done = 0;
    for (id, body) in ids.into_iter().zip(bodies) {
        let release = || db::table("releases").filter(col("id").eq(id));
        match body {
            Ok(body) => {
                let data = body.map(|lines| yenc_decode(&lines)).unwrap_or_default();
                if !data.is_empty() {
                    release().update(values! { nfo: nfo_text(&data) }).await?;
                    done += 1;
                }
                release().update(values! { nfo_at: now.clone() }).await?;
            }
            // Try again next time.
            Err(error) => tracing::warn!("NFO fetch failed: {error}"),
        }
    }
    Ok(done)
}
