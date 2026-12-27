//! Header scanner: overview lines -> collections -> releases.

use std::collections::{BTreeMap, HashMap};

use laravel::db::{self, col, values};
use laravel::time::civil::{DateTime, datetime};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

use sha1::{Digest, Sha1};

use crate::cleanup::Filters;
use crate::usenet::nntp::{Nntp, Pool};
use crate::usenet::parser::{
    Subject, categorize, extract_title, file_exts, parse_subject, release_info, search_name,
};

/// The parts of one file: part number -> (message id, bytes).
pub type Parts = BTreeMap<String, (String, i64)>;

#[derive(Serialize, Deserialize, Default)]
pub struct FileData {
    pub total: u64,
    pub parts: Parts,
}

pub struct Header {
    subject: Subject,
    poster: String,
    msgid: String,
    when: i64,
    bytes: i64,
}

/// An overview date ("Mon, 23 Nov 2026 20:00:00 +0100") as Unix time.
pub fn parse_date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mut words = text.split_whitespace().peekable();
    words.next_if(|w| w.ends_with(','));
    let day: i8 = words.next()?.parse().ok()?;
    let month = words.next()?.get(..3)?.to_ascii_lowercase();
    let month = MONTHS.iter().position(|m| *m == month)? as i8 + 1;
    let year: i16 = words.next()?.parse().ok()?;
    let mut clock = words.next()?.split(':').map(str::parse::<i8>);
    let hour = clock.next()?.ok()?;
    let minute = clock.next()?.ok()?;
    let second = clock.next().map_or(Some(0), Result::ok)?;
    let zone = words.next().unwrap_or("+0000");
    let offset = match zone.strip_prefix(['+', '-']) {
        Some(digits) if digits.len() == 4 => {
            let n: i64 = digits.parse().ok()?;
            let seconds = (n / 100) * 3600 + (n % 100) * 60;
            if zone.starts_with('-') {
                -seconds
            } else {
                seconds
            }
        }
        _ => 0,
    };
    let local = DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
    Some(local.in_tz("UTC").ok()?.timestamp().as_second() - offset)
}

pub fn parse_overview(line: &str, now: i64) -> Option<Header> {
    let fields: Vec<&str> = line.split('\t').collect();
    if fields.len() < 7 {
        return None;
    }
    let mut subject = parse_subject(fields[1])?;
    subject.base = subject.base.chars().take(512).collect();
    Some(Header {
        subject,
        poster: fields[2].chars().take(255).collect(),
        msgid: fields[4].to_string(),
        when: parse_date(fields[3]).unwrap_or(now),
        bytes: fields[6].parse().unwrap_or(0),
    })
}

/// A Unix time the way the tables store it (UTC).
pub(crate) fn stored(when: i64) -> String {
    let time = laravel::time::Timestamp::from_second(when)
        .ok()
        .and_then(|t| t.in_tz("UTC").ok())
        .map_or_else(|| datetime(1970, 1, 1, 0, 0, 0, 0), |z| z.datetime());
    time.strftime("%Y-%m-%d %H:%M:%S.000000").to_string()
}

pub(crate) fn unix(time: DateTime) -> laravel::Result<i64> {
    Ok(time.in_tz("UTC")?.timestamp().as_second())
}

#[derive(db::FromRow)]
struct Collection {
    id: i64,
    poster: String,
    base: String,
    set_total: Option<i64>,
    posted: DateTime,
    updated: DateTime,
    data: Value,
    files: Option<Value>,
    have: Option<i64>,
}

fn file_map(value: Value) -> BTreeMap<String, FileData> {
    serde_json::from_value(value).unwrap_or_default()
}

/// Posts looked up or inserted by one statement.
const ROWS: usize = 500;

/// Store a batch of headers. A new post gets one row; later batches add a chunk with only the new parts.
/// Run it inside a transaction.
pub async fn ingest(group_id: i64, headers: Vec<Header>) -> laravel::Result<()> {
    let mut posts: HashMap<(String, String), Vec<Header>> = HashMap::new();
    for header in headers {
        let key = (header.poster.clone(), header.subject.base.clone());
        posts.entry(key).or_default().push(header);
    }

    // One lookup and one insert per few hundred posts: a statement per post was most of the pull.
    let bases: Vec<String> = posts.keys().map(|(_, base)| base.clone()).collect();
    let mut known_posts: HashMap<(String, String), Collection> = HashMap::new();
    for chunk in bases.chunks(ROWS) {
        let found: Vec<Collection> = db::table("collections")
            .filter(col("group_id").eq(group_id))
            .filter(col("base").is_in(chunk.to_vec()))
            .get()
            .await?;
        known_posts.extend(
            found
                .into_iter()
                .map(|c| ((c.poster.clone(), c.base.clone()), c)),
        );
    }
    let mut rows = Vec::new();

    for ((poster, base), headers) in posts {
        let existing = known_posts.remove(&(poster.clone(), base.clone()));
        let mut added: BTreeMap<String, FileData> = BTreeMap::new();
        let mut set_total = headers.iter().find_map(|h| h.subject.set_total);
        let mut newest = headers.iter().map(|h| h.when).max().unwrap_or(0);
        let mut oldest = headers.iter().map(|h| h.when).min().unwrap_or(0);
        for header in headers {
            let file = added.entry(header.subject.file).or_default();
            file.total = header.subject.parts_total;
            file.parts
                .entry(header.subject.part.to_string())
                .or_insert((header.msgid, header.bytes));
        }
        let new_parts: i64 = added.values().map(|f| f.parts.len() as i64).sum();

        let Some(old) = existing else {
            let files: BTreeMap<&String, u64> = added.iter().map(|(n, f)| (n, f.total)).collect();
            rows.push(values! {
                    group_id: group_id,
                    poster: poster,
                    base: base,
                    set_total: set_total.map(|t| t as i64),
                    posted: stored(oldest),
                    updated: stored(newest),
                    data: serde_json::to_string(&added)?,
                    files: serde_json::to_string(&files)?,
                    have: new_parts,
            });
            if rows.len() == ROWS {
                db::table("collections")
                    .insert(std::mem::take(&mut rows))
                    .await?;
            }
            continue;
        };

        // Count only parts that were not stored before (a range can be read twice after a failure).
        let known = collection_parts(old.id, old.data).await?;
        let mut files: BTreeMap<String, u64> = old
            .files
            .and_then(|f| serde_json::from_value(f).ok())
            .unwrap_or_else(|| known.iter().map(|(n, f)| (n.clone(), f.total)).collect());
        for (name, file) in &mut added {
            files.entry(name.clone()).or_insert(file.total);
            if let Some(stored) = known.get(name) {
                file.parts
                    .retain(|part, _| !stored.parts.contains_key(part));
            }
        }
        added.retain(|_, f| !f.parts.is_empty());
        let fresh: i64 = added.values().map(|f| f.parts.len() as i64).sum();
        let have = old
            .have
            .unwrap_or_else(|| known.values().map(|f| f.parts.len() as i64).sum());
        if !added.is_empty() {
            let chunk: BTreeMap<&String, &Parts> =
                added.iter().map(|(n, f)| (n, &f.parts)).collect();
            db::table("collection_chunks")
                .insert(values! { collection_id: old.id, parts: serde_json::to_string(&chunk)? })
                .await?;
        }
        newest = newest.max(unix(old.updated)?);
        oldest = oldest.min(unix(old.posted)?);
        set_total = old.set_total.map(|t| t as u64).or(set_total);
        db::table("collections")
            .filter(col("id").eq(old.id))
            .update(values! {
                set_total: set_total.map(|t| t as i64),
                posted: stored(oldest),
                updated: stored(newest),
                files: serde_json::to_string(&files)?,
                have: have + fresh,
            })
            .await?;
    }
    if !rows.is_empty() {
        db::table("collections").insert(rows).await?;
    }
    Ok(())
}

/// All parts of a collection: its own data plus every chunk.
async fn collection_parts(id: i64, data: Value) -> laravel::Result<BTreeMap<String, FileData>> {
    #[derive(db::FromRow)]
    struct Chunk {
        parts: Value,
    }
    let mut files = file_map(data);
    let chunks: Vec<Chunk> = db::table("collection_chunks")
        .select(["parts"])
        .filter(col("collection_id").eq(id))
        .order_by(col("id").asc())
        .get()
        .await?;
    for chunk in chunks {
        let parts: BTreeMap<String, Parts> =
            serde_json::from_value(chunk.parts).unwrap_or_default();
        for (name, parts) in parts {
            files.entry(name).or_default().parts.extend(parts);
        }
    }
    Ok(files)
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Ready,
    Stale,
    Wait,
}

pub struct Limits {
    pub min_completion: f64,
    pub expire_days: i64,
    /// Unfinished posts are dropped only once the pull is this many seconds past them.
    pub expire_behind: i64,
    /// Drop a collection this long after its newest part, complete or not. 0 = never.
    pub collection_max_days: i64,
}

/// What to do with a collection. `idle`: seconds since its newest part was posted; `behind`: how far the
/// group's pull has gone past it in posting time.
pub fn verdict(
    idle: i64,
    behind: i64,
    have: u64,
    want: u64,
    files: u64,
    set_total: Option<u64>,
    limits: &Limits,
) -> Verdict {
    if idle < 600 || behind < 600 {
        return Verdict::Wait;
    }
    let completion = if want == 0 {
        0.0
    } else {
        (have as f64 / want as f64).min(1.0)
    };
    let whole = completion >= 0.99 && set_total.is_none_or(|total| files >= total);
    let enough = completion >= limits.min_completion && idle > 7200 && behind > 7200;
    if whole || enough {
        Verdict::Ready
    } else if (idle > limits.expire_days * 86_400 && behind > limits.expire_behind)
        || (limits.collection_max_days > 0 && idle > limits.collection_max_days * 86_400)
    {
        Verdict::Stale
    } else {
        Verdict::Wait
    }
}

/// A collection as `finalize` looks at it.
#[derive(db::FromRow)]
struct Pending {
    id: i64,
    poster: String,
    base: String,
    set_total: Option<i64>,
    posted: DateTime,
    updated: DateTime,
    files: Option<Value>,
    have: Option<i64>,
}

async fn make_release(
    collection: &Pending,
    group: &str,
    files: BTreeMap<String, FileData>,
    filters: &Filters,
) -> laravel::Result<bool> {
    let key = format!("{group}|{}|{}", collection.poster, collection.base);
    let guid: String = Sha1::digest(key.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut size = 0;
    let mut main_files = 0;
    let mut data = Vec::new();
    for (name, file) in &files {
        let mut parts: Vec<(u64, &str, i64)> = file
            .parts
            .iter()
            .map(|(n, (msgid, bytes))| (n.parse().unwrap_or(0), msgid.as_str(), *bytes))
            .collect();
        parts.sort_unstable();
        size += parts.iter().map(|p| p.2).sum::<i64>();
        main_files += i64::from(!name.to_lowercase().ends_with(".par2"));
        data.push(serde_json::json!({ "name": name, "total": file.total, "parts": parts }));
    }

    let base = &collection.base;
    let (category, season, episode) =
        categorize(base, &file_exts(files.keys().map(String::as_str)));
    if !filters.wanted(base, category) {
        return Ok(false);
    }
    let (title, year) = extract_title(base);
    let info = release_info(base);
    // A release that is already there (the same guid) is left as it is.
    let inserted = db::table("releases")
        .insert_or_ignore(values! {
            guid: guid,
            name: base.clone(),
            searchname: search_name(base),
            group_name: group.to_string(),
            poster: collection.poster.clone(),
            posted: collection.posted.strftime("%Y-%m-%d %H:%M:%S.000000").to_string(),
            size: size,
            category: i64::from(category),
            season: season.map(i64::from),
            episode: episode.map(i64::from),
            files: main_files.max(1),
            grabs: 0,
            files_data: serde_json::to_string(&data)?,
            title: title,
            year: year.map(i64::from),
            resolution: info.resolution,
            source: info.source,
            video_codec: info.video_codec,
            hdr: info.hdr,
            audio: info.audio,
            languages: info.languages,
            subtitles: info.subtitles,
            edition: info.edition,
            release_group: info.release_group,
            info_at: stored(laravel::time::Timestamp::now().as_second()),
        })
        .await?;
    Ok(inserted > 0)
}

/// Turn complete collections of a group into releases and drop stale ones. Returns the releases made.
pub async fn finalize(
    group_id: i64,
    group: &str,
    pulled_to: i64,
    settings: &Settings,
) -> laravel::Result<u64> {
    let now = laravel::time::Timestamp::now().as_second();
    let mut made = 0;
    let mut after = 0;
    loop {
        // Without the parts (`data`): most posts on a page are not ready yet.
        let page: Vec<Pending> = db::table("collections")
            .select([
                "id",
                "poster",
                "base",
                "set_total",
                "posted",
                "updated",
                "files",
                "have",
            ])
            .filter(col("group_id").eq(group_id))
            .filter(col("id").gt(after))
            .order_by(col("id").asc())
            .limit(1000)
            .get()
            .await?;
        let Some(last) = page.last() else {
            return Ok(made);
        };
        after = last.id;
        // One commit for the whole page: a commit per release was slow on large pulls.
        let mut pending = Some(page);
        made += db::transaction(async |_| {
            let page = pending.take().unwrap_or_default();
            finalize_page(page, group, pulled_to, settings, now).await
        })
        .await?;
    }
}

/// The stored parts of these collections, without their later chunks.
async fn first_parts(ids: &[i64]) -> laravel::Result<HashMap<i64, Value>> {
    #[derive(db::FromRow)]
    struct Parts {
        id: i64,
        data: Value,
    }
    let rows: Vec<Parts> = db::table("collections")
        .select(["id", "data"])
        .filter(col("id").is_in(ids.to_vec()))
        .get()
        .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.data)).collect())
}

/// Collections whose parts are in memory at the same time.
const BUILD: usize = 50;

async fn finalize_page(
    page: Vec<Pending>,
    group: &str,
    pulled_to: i64,
    settings: &Settings,
    now: i64,
) -> laravel::Result<u64> {
    let limits = &settings.limits;
    let mut made = 0;
    let mut done = Vec::new();
    let mut ready = Vec::new();
    for mut collection in page {
        let known = collection
            .files
            .take()
            .and_then(|f| serde_json::from_value(f).ok());
        let totals: BTreeMap<String, u64> = match known {
            Some(totals) => totals,
            // Stored by an older version: the totals are only with the parts.
            None => first_parts(&[collection.id])
                .await?
                .into_values()
                .flat_map(file_map)
                .map(|(n, f)| (n, f.total))
                .collect(),
        };
        let updated = unix(collection.updated)?;
        let verdict = verdict(
            now - updated,
            pulled_to - updated,
            collection.have.unwrap_or(0).max(0) as u64,
            totals.values().sum(),
            totals.len() as u64,
            collection.set_total.map(|t| t as u64),
            limits,
        );
        if verdict == Verdict::Wait {
            continue;
        }
        done.push(collection.id);
        if verdict == Verdict::Ready {
            ready.push(collection);
        }
    }
    for chunk in ready.chunks(BUILD) {
        let ids: Vec<i64> = chunk.iter().map(|c| c.id).collect();
        let mut parts = first_parts(&ids).await?;
        for collection in chunk {
            let data = parts.remove(&collection.id).unwrap_or_default();
            let files = collection_parts(collection.id, data).await?;
            made += u64::from(make_release(collection, group, files, &settings.filters).await?);
        }
    }
    for ids in done.chunks(ROWS) {
        db::table("collection_chunks")
            .filter(col("collection_id").is_in(ids.to_vec()))
            .delete()
            .await?;
        db::table("collections")
            .filter(col("id").is_in(ids.to_vec()))
            .delete()
            .await?;
    }
    Ok(made)
}

#[derive(db::FromRow)]
pub struct Group {
    pub id: i64,
    pub name: String,
    pub last_article: i64,
    pub pulled_to: Option<DateTime>,
    pub headers_seen: Option<i64>,
    pub binaries_seen: Option<i64>,
}

pub struct Settings {
    pub batch: u64,
    pub initial_articles: u64,
    /// A group never pulled starts at its first article of this many days ago. 0 = off.
    pub initial_days: i64,
    /// A group far behind jumps ahead to this many days ago. 0 = off.
    pub catch_up_days: i64,
    /// Don't start on a group without posts in this many days. 0 = off.
    pub skip_stale_days: i64,
    /// Switch a group off when, after this many headers, hardly any are binary posts. 0 = off.
    pub skip_junk_after: i64,
    pub skip_junk_ratio: f64,
    pub limits: Limits,
    pub filters: Filters,
    /// Within one long group, releases are also made this often.
    pub postprocess_every: std::time::Duration,
    /// Told (last article read, first and last of this pull, headers in the last step).
    pub progress: Progress,
}

pub type Progress = Arc<dyn Fn(u64, u64, u64, u64) + Send + Sync>;

impl Default for Settings {
    fn default() -> Self {
        Self {
            batch: 10_000,
            initial_articles: 200_000,
            initial_days: 0,
            catch_up_days: 0,
            skip_stale_days: 30,
            skip_junk_after: 50_000,
            skip_junk_ratio: 0.01,
            limits: Limits {
                min_completion: 0.90,
                expire_days: 3,
                expire_behind: 6 * 3600,
                collection_max_days: 0,
            },
            filters: Filters::default(),
            postprocess_every: std::time::Duration::from_secs(300),
            progress: Arc::new(|_, _, _, _| {}),
        }
    }
}

/// Groups at least this many headers behind are looked at for catching up.
const CATCH_UP_MIN: u64 = 100_000;

fn overview_date(line: &str) -> Option<i64> {
    parse_date(line.split('\t').nth(3)?)
}

/// Posting date of the newest article still on the server.
async fn newest_date(nntp: &mut Nntp, first: u64, last: u64) -> std::io::Result<Option<i64>> {
    if last < first || last == 0 {
        return Ok(None);
    }
    let lines = nntp.xover(first.max(last.saturating_sub(20)), last).await?;
    Ok(lines.iter().rev().find_map(|l| overview_date(l)))
}

/// Posting date of the first article at or after `from` that still exists (gaps are common).
async fn date_near(nntp: &mut Nntp, mut from: u64, last: u64) -> std::io::Result<Option<i64>> {
    let mut span = 50;
    while from <= last && span <= 50_000 {
        let lines = nntp.xover(from, last.min(from + span - 1)).await?;
        if let Some(date) = lines.iter().find_map(|l| overview_date(l)) {
            return Ok(Some(date));
        }
        from += span;
        span *= 4;
    }
    Ok(None)
}

/// First article number posted at or after `since`, by binary search as Spotweb does: about twenty
/// small requests instead of reading millions of headers to get there.
pub async fn article_at(
    nntp: &mut Nntp,
    first: u64,
    last: u64,
    since: i64,
) -> std::io::Result<u64> {
    if date_near(nntp, first, last)
        .await?
        .is_none_or(|d| d >= since)
    {
        return Ok(first);
    }
    let (mut low, mut high) = (first, last);
    while high - low > 1000 {
        let middle = (low + high) / 2;
        match date_near(nntp, middle, high).await? {
            Some(date) if date < since => low = middle,
            _ => high = middle,
        }
    }
    Ok(low)
}

async fn switch_off(group_id: i64, reason: String) -> laravel::Result<()> {
    tracing::info!("group {group_id} switched off: {reason}");
    let message: String = format!("Skipped: {reason}").chars().take(255).collect();
    db::table("groups")
        .filter(col("id").eq(group_id))
        .update(values! { active: false, last_error: message })
        .await?;
    Ok(())
}

/// Where to start reading a group: None when it is switched off as dead or has nothing to read.
async fn start(
    pool: &mut Pool,
    group: &Group,
    settings: &Settings,
    first: u64,
    last: u64,
) -> laravel::Result<Option<u64>> {
    if last < first || last == 0 {
        return Ok(None);
    }
    let now = laravel::time::Timestamp::now().as_second();
    let mut read = group.last_article.max(0) as u64;
    if read > last {
        read = 0; // the provider renumbered the group
    }
    let mut nntp = pool.take().await?;
    nntp.select(&group.name).await?;
    let mut from = None;
    if read == 0 {
        if settings.skip_stale_days > 0 || settings.initial_days > 0 {
            let newest = newest_date(&mut nntp, first, last).await?;
            if let Some(newest) = newest {
                db::table("groups")
                    .filter(col("id").eq(group.id))
                    .update(values! { newest_post: stored(newest) })
                    .await?;
                let days = settings.skip_stale_days;
                if days > 0 && newest < now - days * 86_400 {
                    pool.put(nntp);
                    switch_off(
                        group.id,
                        format!("no new posts in {days} days (SKIP_STALE_DAYS)"),
                    )
                    .await?;
                    return Ok(None);
                }
                if settings.initial_days > 0 {
                    let since = now - settings.initial_days * 86_400;
                    from = Some(article_at(&mut nntp, first, last, since).await?);
                }
            }
        }
    } else if settings.catch_up_days > 0 && last - read > CATCH_UP_MIN {
        let since = now - settings.catch_up_days * 86_400;
        let next = first.max(read + 1);
        if date_near(&mut nntp, next, last)
            .await?
            .is_some_and(|d| d < since)
        {
            read = read.max(
                article_at(&mut nntp, next, last, since)
                    .await?
                    .saturating_sub(1),
            );
        }
    }
    pool.put(nntp);
    Ok(Some(match read {
        0 => (last + 1)
            .saturating_sub(settings.initial_articles)
            .max(first)
            .max(from.unwrap_or(0)),
        read => (read + 1).max(first),
    }))
}

/// At most one range of `batch` articles per connection, from `from` on.
fn window(from: u64, last: u64, batch: u64, connections: usize) -> Vec<(u64, u64)> {
    (0..connections as u64)
        .map(|i| from + i * batch)
        .take_while(|&a| a <= last)
        .map(|a| (a, last.min(a + batch - 1)))
        .collect()
}

/// Read a group from where it was left to its newest article, then build its releases.
pub async fn pull(
    pool: &mut Pool,
    group: &Group,
    settings: &Settings,
) -> laravel::Result<(u64, u64)> {
    let (first, last) = pool.group(&group.name).await?;
    let group_id = group.id;
    db::table("groups")
        .filter(col("id").eq(group_id))
        .update(values! {
            server_first: first as i64,
            server_last: last as i64,
            last_error: None::<String>,
        })
        .await?;
    let mut headers = 0;
    let mut pulled_to = match group.pulled_to {
        Some(time) => unix(time)?,
        None => 0,
    };
    let mut seen = group.headers_seen.unwrap_or(0);
    let mut binaries = group.binaries_seen.unwrap_or(0);
    let batch = settings.batch.max(1);
    let mut next = start(pool, group, settings, first, last).await?;
    let begin = next.unwrap_or(0);
    if next.is_some() {
        (settings.progress)(begin, begin, last, 0);
    }

    let mut made = 0;
    let mut built = std::time::Instant::now();
    let mut ahead = None;
    while let Some(from) = next.filter(|&from| from <= last) {
        if built.elapsed() >= settings.postprocess_every && pulled_to > 0 {
            made += finalize(group_id, &group.name, pulled_to, settings).await?;
            built = std::time::Instant::now();
        }
        // One range per connection; they are saved in order, so the position only moves over saved headers.
        let (ranges, fetching) = ahead.take().unwrap_or_else(|| {
            let ranges = window(from, last, batch, pool.size());
            let fetching = pool.start_overviews(&group.name, &ranges);
            (ranges, fetching)
        });
        next = ranges.last().map(|&(_, to)| to + 1);
        let results = pool.finish(fetching).await;
        // Ask for the next ranges now, so they arrive while these are being saved.
        ahead = next.filter(|&a| a <= last).map(|a| {
            let ranges = window(a, last, batch, pool.size());
            let fetching = pool.start_overviews(&group.name, &ranges);
            (ranges, fetching)
        });
        for (&(_, to), lines) in ranges.iter().zip(results) {
            let lines = lines?;
            let lines_read = lines.len() as u64;
            headers += lines_read;
            let now = laravel::time::Timestamp::now().as_second();
            let parsed: Vec<Header> = lines
                .iter()
                .filter_map(|l| parse_overview(l, now))
                .collect();
            pulled_to = parsed
                .iter()
                .map(|h| h.when.min(now))
                .fold(pulled_to, i64::max);
            seen += lines.len() as i64;
            binaries += parsed.len() as i64;
            // A batch and the position it moves the group to are saved together or not at all.
            let mut pending = Some(parsed);
            db::transaction(async |_| {
                ingest(group_id, pending.take().unwrap_or_default()).await?;
                db::table("groups")
                    .filter(col("id").eq(group_id))
                    .update(values! {
                        last_article: to as i64,
                        pulled_to: stored(pulled_to),
                        scanned_at: stored(now),
                        headers_seen: seen,
                        binaries_seen: binaries,
                    })
                    .await?;
                Ok(())
            })
            .await?;
            (settings.progress)(to, begin, last, lines_read);
            let junk = settings.skip_junk_after > 0
                && seen >= settings.skip_junk_after
                && (binaries as f64) < settings.skip_junk_ratio * seen as f64;
            if junk {
                switch_off(
                    group_id,
                    format!("{binaries} binary posts in {seen} headers (SKIP_JUNK_RATIO)"),
                )
                .await?;
                next = None;
                break;
            }
        }
    }
    made += finalize(group_id, &group.name, pulled_to, settings).await?;
    Ok((headers, made))
}
