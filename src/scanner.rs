//! Header scanner: overview lines -> collections -> releases (port of the core of `backend/app/scanner.py`).

use std::collections::{BTreeMap, HashMap};

use laravel::db::{self, col, values};
use laravel::time::civil::{DateTime, datetime};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::usenet::nntp::Nntp;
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
fn stored(when: i64) -> String {
    let time = laravel::time::Timestamp::from_second(when)
        .ok()
        .and_then(|t| t.in_tz("UTC").ok())
        .map_or_else(|| datetime(1970, 1, 1, 0, 0, 0, 0), |z| z.datetime());
    time.strftime("%Y-%m-%d %H:%M:%S.000000").to_string()
}

fn unix(time: DateTime) -> laravel::Result<i64> {
    Ok(time.in_tz("UTC")?.timestamp().as_second())
}

#[derive(db::FromRow)]
struct Collection {
    id: i64,
    group_id: i64,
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

/// Store a batch of headers. A new post gets one row; later batches add a chunk with only the new parts.
/// Run it inside a transaction.
pub async fn ingest(group_id: i64, headers: Vec<Header>) -> laravel::Result<()> {
    let mut posts: HashMap<(String, String), Vec<Header>> = HashMap::new();
    for header in headers {
        let key = (header.poster.clone(), header.subject.base.clone());
        posts.entry(key).or_default().push(header);
    }

    for ((poster, base), headers) in posts {
        let existing: Option<Collection> = db::table("collections")
            .filter(col("group_id").eq(group_id))
            .filter(col("base").eq(base.clone()))
            .filter(col("poster").eq(poster.clone()))
            .first()
            .await?;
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
            db::table("collections")
                .insert(values! {
                    group_id: group_id,
                    poster: poster,
                    base: base,
                    set_total: set_total.map(|t| t as i64),
                    posted: stored(oldest),
                    updated: stored(newest),
                    data: serde_json::to_string(&added)?,
                    files: serde_json::to_string(&files)?,
                    have: new_parts,
                })
                .await?;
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
    } else if idle > limits.expire_days * 86_400 && behind > 6 * 3600 {
        Verdict::Stale
    } else {
        Verdict::Wait
    }
}

async fn make_release(
    collection: &Collection,
    group: &str,
    files: BTreeMap<String, FileData>,
) -> laravel::Result<bool> {
    let key = format!("{group}|{}|{}", collection.poster, collection.base);
    let guid: String = Sha1::digest(key.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let exists = db::table("releases")
        .filter(col("guid").eq(guid.clone()))
        .count()
        .await?;
    if exists > 0 {
        return Ok(false);
    }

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
    let (title, year) = extract_title(base);
    let info = release_info(base);
    db::table("releases")
        .insert(values! {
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
    Ok(true)
}

/// Turn complete collections of a group into releases and drop stale ones. Returns the releases made.
pub async fn finalize(
    group_id: i64,
    group: &str,
    pulled_to: i64,
    limits: &Limits,
) -> laravel::Result<u64> {
    let now = laravel::time::Timestamp::now().as_second();
    let mut made = 0;
    let mut after = 0;
    loop {
        let page: Vec<Collection> = db::table("collections")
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
        for mut collection in page {
            debug_assert_eq!(collection.group_id, group_id);
            let data = std::mem::take(&mut collection.data);
            let totals: BTreeMap<String, u64> = collection
                .files
                .take()
                .and_then(|f| serde_json::from_value(f).ok())
                .unwrap_or_else(|| {
                    file_map(data.clone())
                        .into_iter()
                        .map(|(n, f)| (n, f.total))
                        .collect()
                });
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
            if verdict == Verdict::Ready {
                let files = collection_parts(collection.id, data).await?;
                made += u64::from(make_release(&collection, group, files).await?);
            }
            db::table("collection_chunks")
                .filter(col("collection_id").eq(collection.id))
                .delete()
                .await?;
            db::table("collections")
                .filter(col("id").eq(collection.id))
                .delete()
                .await?;
        }
    }
}

#[derive(db::FromRow)]
pub struct Group {
    pub id: i64,
    pub name: String,
    pub last_article: i64,
    pub pulled_to: Option<DateTime>,
}

pub struct Settings {
    pub batch: u64,
    pub initial_articles: u64,
    pub limits: Limits,
}

/// Read a group from where it was left to its newest article, then build its releases.
pub async fn pull(
    nntp: &mut Nntp,
    group: &Group,
    settings: &Settings,
) -> laravel::Result<(u64, u64)> {
    let (first, last) = nntp.group(&group.name).await?;
    let mut from = match group.last_article.max(0) as u64 {
        0 => (last + 1)
            .saturating_sub(settings.initial_articles)
            .max(first),
        read => (read + 1).max(first),
    };
    let mut headers = 0;
    let mut pulled_to = match group.pulled_to {
        Some(time) => unix(time)?,
        None => 0,
    };
    while from <= last {
        let to = last.min(from + settings.batch.max(1) - 1);
        let lines = nntp.xover(from, to).await?;
        headers += lines.len() as u64;
        let now = laravel::time::Timestamp::now().as_second();
        let parsed: Vec<Header> = lines
            .iter()
            .filter_map(|l| parse_overview(l, now))
            .collect();
        pulled_to = parsed
            .iter()
            .map(|h| h.when.min(now))
            .fold(pulled_to, i64::max);
        // A batch and the position it moves the group to are saved together or not at all.
        let group_id = group.id;
        let mut transaction = Some(parsed);
        db::transaction(async |_| {
            ingest(group_id, transaction.take().unwrap_or_default()).await?;
            db::table("groups")
                .filter(col("id").eq(group_id))
                .update(values! {
                    last_article: to as i64,
                    pulled_to: stored(pulled_to),
                    scanned_at: stored(now),
                })
                .await?;
            Ok(())
        })
        .await?;
        from = to + 1;
    }
    let made = finalize(group.id, &group.name, pulled_to, &settings.limits).await?;
    Ok((headers, made))
}
