//! Spotnet: spots, their NZBs, comments and spam reports, read the way Spotweb reads them.
//!
//! Spotnet posts small signed text articles:
//!
//! * spots in free.pt: the list is built from the overview alone, the full spot (description, website,
//!   image and the article ids of its NZB) is read afterwards, SPOTNET_FULL_PER_PASS per pass;
//! * NZBs in alt.binaries.ftd, downloaded the first time someone grabs the spot;
//! * comments in free.usenet, with an optional rating in the message id;
//! * spam reports in free.willey: SPOTNET_REPORT_LIMIT different reporters remove a spot.

pub mod parse;

use std::collections::{BTreeSet, HashMap, HashSet};

use laravel::db::{self, col, values};
use laravel::time::Timestamp;
use laravel::time::civil::DateTime;
use regex::Regex;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use crate::runtime::{Jobs, Summary, env, env_or, flag};
use crate::scanner::{self, stored};
use crate::usenet::nntp::{Connector, Pool};
use crate::usenet::parser::{categorize, extract_title, search_name};
use parse::{Full, Spot, comment_ref, spot_category, spot_info};

const COMMENTS: &str = "comments";

pub struct Settings {
    pub spot_group: String,
    /// Where spots point; read by message id.
    pub nzb_group: String,
    pub comment_group: String,
    pub report_group: String,
    /// First pull: this many days back (0 = INITIAL_ARTICLES).
    pub days: i64,
    /// Full spots (HEAD) read per pass.
    pub full_per_pass: u64,
    /// Comment articles read per pass (0 = no comments).
    pub comments_per_pass: u64,
    /// Remove a spot at this many reporters (0 = never).
    pub report_limit: i64,
    pub adult: bool,
    pub batch: u64,
    pub initial_articles: u64,
    pub keys: Vec<(u32, String)>,
}

pub fn enabled() -> bool {
    flag("SPOTNET", false)
}

pub fn settings() -> Settings {
    let group = |name: &str, default: &str| env(name).unwrap_or_else(|| default.to_string());
    let days: f64 = env_or("SPOTNET_DAYS", 30.0);
    Settings {
        spot_group: group("SPOTNET_SPOT_GROUP", "free.pt"),
        nzb_group: group("SPOTNET_NZB_GROUP", "alt.binaries.ftd"),
        comment_group: group("SPOTNET_COMMENT_GROUP", "free.usenet"),
        report_group: group("SPOTNET_REPORT_GROUP", "free.willey"),
        days: days.ceil() as i64,
        full_per_pass: env_or("SPOTNET_FULL_PER_PASS", 500),
        comments_per_pass: env_or("SPOTNET_COMMENTS_PER_PASS", 500),
        report_limit: env_or("SPOTNET_REPORT_LIMIT", 2),
        adult: flag("IMPORT_ADULT", true),
        batch: env_or("SCAN_BATCH", 10_000).max(1),
        initial_articles: env_or("INITIAL_ARTICLES", 200_000),
        keys: parse::RSA_KEYS
            .iter()
            .map(|&(id, key)| (id, key.to_string()))
            .collect(),
    }
}

fn now() -> i64 {
    Timestamp::now().as_second()
}

fn guid(msgid: &str) -> String {
    Sha1::digest(format!("spot|{msgid}").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn cut(value: &str, length: usize) -> String {
    value.chars().take(length).collect()
}

fn optional(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// The fields of the overview lines: (subject, from, date, message id).
fn overview(lines: &[String]) -> impl Iterator<Item = (&str, &str, &str, &str)> {
    lines.iter().filter_map(|line| {
        let mut fields = line.split('\t').skip(1);
        let (subject, from, date, msgid) = (
            fields.next()?,
            fields.next()?,
            fields.next()?,
            fields.next()?,
        );
        Some((subject, from, date, msgid.trim().trim_matches(['<', '>'])))
    })
}

/// Which of `values` are already in `table`.
async fn known(
    table: &'static str,
    column: &'static str,
    values: Vec<String>,
) -> laravel::Result<HashSet<String>> {
    let mut found = HashSet::new();
    for chunk in values.chunks(500) {
        let here: Vec<String> = db::table(table)
            .filter(col(column).is_in(chunk.to_vec()))
            .pluck(column)
            .await?;
        found.extend(here);
    }
    Ok(found)
}

/// Remove spots (and their comments) and remember not to index them again.
async fn remove_spots(msgids: Vec<String>, reason: &str) -> laravel::Result<()> {
    let blocked = known("spot_blocks", "msgid", msgids.clone()).await?;
    let msgids: Vec<String> = msgids
        .into_iter()
        .filter(|m| !blocked.contains(m))
        .collect();
    for msgid in &msgids {
        db::table("spot_blocks")
            .insert(values! { msgid: msgid.clone(), reason: cut(reason, 64), at: stored(now()) })
            .await?;
    }
    for chunk in msgids.chunks(500) {
        db::table("releases")
            .filter(col("spot_msgid").is_in(chunk.to_vec()))
            .delete()
            .await?;
        // Its comments, and a comment that was moderated.
        for column in ["spot_msgid", "msgid"] {
            db::table("spot_comments")
                .filter(col(column).is_in(chunk.to_vec()))
                .delete()
                .await?;
        }
    }
    Ok(())
}

/// Insert the spot as a release. False when the settings leave it out.
async fn insert_spot(spot: &Spot, posted: i64, settings: &Settings) -> laravel::Result<bool> {
    let title = cut(&spot.title, 512);
    let category = spot_category(spot.category, &spot.subcats, &title);
    if !settings.adult && (6000..7000).contains(&category) {
        return Ok(false);
    }
    let brackets = Regex::new(r"[()\[\]{}]").unwrap();
    let (clean, year) = extract_title(&brackets.replace_all(&title, " "));
    let (season, episode) = if (5000..6000).contains(&category) {
        let (_, season, episode) = categorize(&title, &Default::default());
        (season, episode)
    } else {
        (None, None)
    };
    let (info, genres) = spot_info(spot.category, &spot.subcats, &title);
    db::table("releases")
        .insert(values! {
            guid: guid(&spot.msgid),
            name: title.clone(),
            searchname: cut(&search_name(&title), 512),
            group_name: settings.spot_group.clone(),
            poster: cut(&spot.poster, 255),
            posted: stored(posted),
            size: spot.size,
            category: i64::from(category),
            season: season.map(i64::from),
            episode: episode.map(i64::from),
            files: 1,
            grabs: 0,
            files_data: "[]".to_string(),
            title: clean,
            year: year.map(i64::from),
            info_at: stored(now()),
            spot_msgid: spot.msgid.clone(),
            spot_tag: optional(cut(&spot.tag, 128)),
            spotter_id: optional(spot.spotter_id.clone()),
            genres: genres,
            resolution: info.resolution,
            source: info.source,
            video_codec: info.video_codec,
            hdr: info.hdr,
            audio: info.audio,
            languages: info.languages,
            subtitles: info.subtitles,
            edition: info.edition,
            release_group: info.release_group,
        })
        .await?;
    Ok(true)
}

/// Spots and delete commands of free.pt. `since`: ignore spots posted before this.
pub async fn store_spots(
    lines: &[String],
    since: i64,
    settings: &Settings,
) -> laravel::Result<u64> {
    let (mut spots, mut commands) = (Vec::new(), Vec::new());
    for (subject, from, date, msgid) in overview(lines) {
        let Some(spot) = parse::parse_header(subject, from, msgid, &settings.keys) else {
            continue;
        };
        let posted = scanner::parse_date(date).unwrap_or_else(now).min(now());
        if spot.command.is_some() {
            commands.push((spot, posted));
        } else if spot.keyid != 2 && posted >= since {
            spots.push((spot, posted));
        }
    }
    let ids: Vec<String> = spots.iter().map(|(s, _)| s.msgid.clone()).collect();
    let mut skip = known("releases", "spot_msgid", ids.clone()).await?;
    skip.extend(known("spot_blocks", "msgid", ids).await?);
    let mut added = 0;
    for (spot, posted) in &spots {
        if skip.insert(spot.msgid.clone()) && insert_spot(spot, *posted, settings).await? {
            added += 1;
        }
    }
    for (command, posted) in commands {
        let Some((_, target)) = command.command else {
            continue;
        };
        if !command.personal {
            remove_spots(vec![target], "removed by a moderator").await?;
            continue;
        }
        // Only the spotter themselves, and within 5 days of the spot.
        #[derive(db::FromRow)]
        struct Owner {
            spotter_id: Option<String>,
            posted: DateTime,
        }
        let owner: Option<Owner> = db::table("releases")
            .select(["spotter_id", "posted"])
            .filter(col("spot_msgid").eq(target.clone()))
            .first()
            .await?;
        let Some(owner) = owner else { continue };
        if command.spotter_id.is_empty()
            || owner.spotter_id.as_deref() != Some(command.spotter_id.as_str())
            || (posted - scanner::unix(owner.posted)?).abs() > 5 * 86_400
        {
            continue;
        }
        remove_spots(vec![target], "removed by the spotter").await?;
    }
    Ok(added)
}

/// Comment overviews: which comments exist for the spots we have. Their text is read later.
pub async fn store_comments(lines: &[String]) -> laravel::Result<u64> {
    let found: Vec<(&str, String, i64, &str, &str)> = overview(lines)
        .filter_map(|(_, from, date, msgid)| {
            let (spot, rating) = comment_ref(msgid)?;
            Some((msgid, spot, rating, date, from))
        })
        .collect();
    let spots = known(
        "releases",
        "spot_msgid",
        found.iter().map(|f| f.1.clone()).collect(),
    )
    .await?;
    let ids = found
        .iter()
        .filter(|f| spots.contains(&f.1))
        .map(|f| f.0.to_string())
        .collect();
    let mut have = known("spot_comments", "msgid", ids).await?;
    let mut added = 0;
    for (msgid, spot, rating, date, from) in found {
        if spots.contains(&spot) && have.insert(msgid.to_string()) {
            db::table("spot_comments")
                .insert(values! {
                    msgid: msgid.to_string(),
                    spot_msgid: spot,
                    rating: rating,
                    posted: stored(scanner::parse_date(date).unwrap_or_else(now)),
                    poster: cut(&parse::text(parse::from_name(from)), 255),
                })
                .await?;
            added += 1;
        }
    }
    Ok(added)
}

/// Spam reports: "<keyword> <<spot id>> ..." from each reporter.
pub async fn store_reports(lines: &[String], settings: &Settings) -> laravel::Result<u64> {
    let mut found: HashMap<&str, (String, String, String)> = HashMap::new();
    for (subject, from, _, msgid) in overview(lines) {
        let words: Vec<&str> = subject.split(' ').collect();
        if words.len() > 2 {
            let mut spot = words[1].chars();
            spot.next();
            spot.next_back();
            found.insert(msgid, (spot.collect(), cut(words[0], 32), cut(from, 255)));
        }
    }
    let have = known(
        "spot_reports",
        "msgid",
        found.keys().map(|m| m.to_string()).collect(),
    )
    .await?;
    let mut touched = BTreeSet::new();
    let mut added = 0;
    for (msgid, (spot, keyword, reporter)) in found {
        if have.contains(msgid) || spot.is_empty() {
            continue;
        }
        db::table("spot_reports")
            .insert(values! {
                msgid: msgid.to_string(),
                spot_msgid: spot.clone(),
                keyword: parse::text(&keyword),
                reporter: parse::text(&reporter),
            })
            .await?;
        touched.insert(spot);
        added += 1;
    }
    let mut over = Vec::new();
    for spot in touched {
        let reporters: Vec<String> = db::table("spot_reports")
            .filter(col("spot_msgid").eq(spot.clone()))
            .pluck("reporter")
            .await?;
        let count = reporters.iter().collect::<HashSet<_>>().len() as i64;
        if settings.report_limit > 0 && count >= settings.report_limit {
            over.push(spot);
        } else {
            db::table("releases")
                .filter(col("spot_msgid").eq(spot))
                .update(values! { spot_reports: count })
                .await?;
        }
    }
    if !over.is_empty() {
        let reason = format!("reported as spam ({}+ reporters)", settings.report_limit);
        remove_spots(over, &reason).await?;
    }
    Ok(added)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Feed {
    Reports,
    Spots,
    Comments,
}

impl Feed {
    fn name(self) -> &'static str {
        match self {
            Feed::Reports => "reports",
            Feed::Spots => "spots",
            Feed::Comments => COMMENTS,
        }
    }

    fn group(self, settings: &Settings) -> &str {
        match self {
            Feed::Reports => &settings.report_group,
            Feed::Spots => &settings.spot_group,
            Feed::Comments => &settings.comment_group,
        }
    }

    async fn store(self, lines: &[String], settings: &Settings) -> laravel::Result<u64> {
        match self {
            Feed::Reports => store_reports(lines, settings).await,
            Feed::Spots => {
                let days = if settings.days > 0 {
                    settings.days
                } else {
                    36_500
                };
                store_spots(lines, now() - days * 86_400, settings).await
            }
            Feed::Comments => store_comments(lines).await,
        }
    }
}

#[derive(db::FromRow)]
struct State {
    name: String,
    group: String,
    last_article: i64,
    server_last: Option<i64>,
    scanned_at: Option<DateTime>,
    last_error: Option<String>,
    found: i64,
}

async fn set_state(name: &str, data: db::Values) -> laravel::Result<()> {
    db::table("spotnet_state")
        .filter(col("name").eq(name.to_string()))
        .update(data)
        .await?;
    Ok(())
}

/// A range that keeps failing (providers are slow on old articles) is fetched again in halves; a
/// small piece that still fails is skipped, so one bad range can't stop a group on every pass.
async fn halves(pool: &mut Pool, group: &str, from: u64, to: u64, smallest: u64) -> Vec<String> {
    let mut lines = Vec::new();
    let mut ranges = vec![(from, to)];
    while let Some((from, to)) = ranges.pop() {
        match pool.overviews_latin1(group, &[(from, to)]).await.pop() {
            Some(Ok(found)) => lines.extend(found),
            _ if to - from + 1 > smallest => {
                let middle = (from + to) / 2;
                ranges.push((middle + 1, to));
                ranges.push((from, middle));
            }
            Some(Err(error)) => tracing::warn!("spotnet {group}: skipping {from}-{to}: {error}"),
            None => {}
        }
    }
    lines
}

/// Read the new articles of one Spotnet group and store them, batch by batch.
pub async fn pull_group(
    pool: &mut Pool,
    feed: Feed,
    settings: &Settings,
    jobs: &Jobs,
) -> laravel::Result<u64> {
    let (name, group) = (feed.name(), feed.group(settings));
    let state: Option<State> = db::table("spotnet_state")
        .filter(col("name").eq(name.to_string()))
        .first()
        .await?;
    let mut read = 0;
    match state {
        // Group changed in the settings: start over there.
        Some(state) if state.group == group => read = state.last_article.max(0) as u64,
        Some(_) => {
            set_state(name, values! { group: group.to_string(), last_article: 0 }).await?;
        }
        None => {
            db::table("spotnet_state")
                .insert(values! {
                    name: name.to_string(),
                    group: group.to_string(),
                    last_article: 0,
                    found: 0,
                })
                .await?;
        }
    }
    let (first, last) = match pool.group(group).await {
        Ok(range) => range,
        Err(error) => {
            tracing::warn!("{group}: {error}");
            set_state(name, values! { last_error: cut(&error.to_string(), 255) }).await?;
            return Ok(0);
        }
    };
    set_state(
        name,
        values! {
            server_first: first as i64,
            server_last: last as i64,
            last_error: None::<String>,
        },
    )
    .await?;
    if last < first || last == 0 {
        set_state(name, values! { scanned_at: stored(now()) }).await?;
        return Ok(0);
    }
    if read > last {
        read = 0;
    }
    let from = if read > 0 {
        read + 1
    } else if settings.days > 0 {
        let mut nntp = pool.take().await?;
        nntp.select(group).await?;
        let at =
            scanner::article_at(&mut nntp, first, last, now() - settings.days * 86_400).await?;
        pool.put(nntp);
        at
    } else {
        first.max(last.saturating_sub(settings.initial_articles))
    };
    jobs.with(|state| {
        let scanner = &mut state.scanner;
        scanner.state = format!("spotnet: {name}");
        scanner.group = Some(group.to_string());
        (scanner.article_from, scanner.article_to) = (from, last);
        scanner.article = from.saturating_sub(1);
    });

    let smallest = (settings.batch / 16).max(100);
    let mut next = from;
    let mut total = 0;
    while next <= last {
        let ranges: Vec<(u64, u64)> = (0..pool.size() as u64)
            .map(|i| next + i * settings.batch)
            .take_while(|&a| a <= last)
            .map(|a| (a, last.min(a + settings.batch - 1)))
            .collect();
        next = ranges.last().map_or(last + 1, |&(_, to)| to + 1);
        let results = pool.overviews_latin1(group, &ranges).await;
        for (&(a, b), result) in ranges.iter().zip(results) {
            let lines = match result {
                Ok(lines) => lines,
                Err(error) => {
                    tracing::info!("spotnet {group}: {a}-{b} failed ({error}); halving it");
                    halves(pool, group, a, b, smallest).await
                }
            };
            let mut added = 0;
            db::transaction(async |_| {
                added = feed.store(&lines, settings).await?;
                set_state(name, values! { last_article: b as i64 }).await?;
                db::table("spotnet_state")
                    .filter(col("name").eq(name.to_string()))
                    .increment("found", added as i64)
                    .await?;
                Ok(())
            })
            .await?;
            total += added;
            jobs.with(|state| state.scanner.article = b);
            tracing::info!("spotnet {group}: {b}/{last}, {added} new");
        }
    }
    set_state(name, values! { scanned_at: stored(now()) }).await?;
    Ok(total)
}

async fn apply_full(id: i64, full: Full) -> laravel::Result<()> {
    let web = |url: &str| url.starts_with("http://") || url.starts_with("https://");
    db::table("releases")
        .filter(col("id").eq(id))
        .update(values! { spot_full_at: stored(now()) })
        .await?;
    let release = || db::table("releases").filter(col("id").eq(id));
    if !full.description.is_empty() {
        release()
            .update(values! { spot_description: cut(&full.description, 20_000) })
            .await?;
    }
    if !full.nzb.is_empty() {
        release()
            .update(values! { spot_nzb: serde_json::to_string(&full.nzb)? })
            .await?;
    }
    if web(&full.website) {
        release()
            .filter(col("website").is_null())
            .update(values! { website: cut(&full.website, 512) })
            .await?;
    }
    if web(&full.image) {
        release()
            .filter(col("poster_url").is_null())
            .update(values! { poster_url: cut(&full.image, 512) })
            .await?;
    }
    Ok(())
}

/// Read the full spot (HEAD) of the newest spots that don't have it yet.
pub async fn fetch_full(pool: &mut Pool, limit: u64) -> laravel::Result<u64> {
    if limit == 0 {
        return Ok(0);
    }
    #[derive(db::FromRow)]
    struct Unread {
        id: i64,
        spot_msgid: String,
    }
    let unread: Vec<Unread> = db::table("releases")
        .select(["id", "spot_msgid"])
        .filter(col("spot_msgid").is_not_null())
        .filter(col("spot_full_at").is_null())
        .order_by(col("posted").desc())
        .limit(limit)
        .get()
        .await?;
    let ids: Vec<String> = unread.iter().map(|u| u.spot_msgid.clone()).collect();
    let heads = pool.fetch_all("HEAD", &ids).await;
    let mut done = 0;
    for (spot, head) in unread.into_iter().zip(heads) {
        match head {
            Ok(head) => {
                let full = head.map(|h| parse::parse_full(&h)).unwrap_or_default();
                apply_full(spot.id, full).await?;
                done += 1;
            }
            Err(error) => tracing::warn!("full spot {}: {error}", spot.spot_msgid),
        }
    }
    Ok(done)
}

/// Read and check the newest comments not read yet; update their spots' comment count and rating.
pub async fn fetch_comments(pool: &mut Pool, limit: u64) -> laravel::Result<u64> {
    if limit == 0 {
        return Ok(0);
    }
    #[derive(db::FromRow)]
    struct Unread {
        msgid: String,
        spot_msgid: String,
    }
    let unread: Vec<Unread> = db::table("spot_comments")
        .select(["msgid", "spot_msgid"])
        .filter(col("verified").is_null())
        .order_by(col("posted").desc())
        .limit(limit)
        .get()
        .await?;
    let ids: Vec<String> = unread.iter().map(|u| u.msgid.clone()).collect();
    let articles = pool.fetch_all("ARTICLE", &ids).await;
    let mut touched = BTreeSet::new();
    let count = unread.len() as u64;
    for (comment, article) in unread.into_iter().zip(articles) {
        let article = match article {
            Ok(article) => article,
            Err(error) => {
                tracing::warn!("comment {}: {error}", comment.msgid);
                continue;
            }
        };
        let row = || db::table("spot_comments").filter(col("msgid").eq(comment.msgid.clone()));
        let (spotter, poster, body) = match article {
            Some(lines) => {
                let split = lines.iter().position(Vec::is_empty).unwrap_or(lines.len());
                let body = lines.get(split + 1..).unwrap_or_default();
                let (spotter, poster) =
                    parse::verify_comment(&comment.msgid, &lines[..split], body);
                let text = String::from_utf8_lossy(&body.join(&b'\n')).into_owned();
                (spotter, poster, text)
            }
            None => (None, String::new(), String::new()),
        };
        match spotter {
            Some(spotter) => {
                row()
                    .update(values! {
                        verified: true,
                        spotter_id: spotter,
                        body: cut(&parse::ubb(&body), 10_240),
                    })
                    .await?;
                let poster = cut(&parse::text(&poster), 255);
                if !poster.is_empty() {
                    row().update(values! { poster: poster }).await?;
                }
            }
            None => {
                row().update(values! { verified: false }).await?;
            }
        }
        touched.insert(comment.spot_msgid);
    }
    update_counts(touched).await?;
    Ok(count)
}

async fn update_counts(spots: BTreeSet<String>) -> laravel::Result<()> {
    for spot in spots {
        let ratings: Vec<i64> = db::table("spot_comments")
            .filter(col("spot_msgid").eq(spot.clone()))
            .filter(col("verified").eq(true))
            .pluck("rating")
            .await?;
        let rated: Vec<i64> = ratings.iter().copied().filter(|&r| r > 0).collect();
        let average = (!rated.is_empty())
            .then(|| (rated.iter().sum::<i64>() as f64 / rated.len() as f64 * 10.0).round() / 10.0);
        db::table("releases")
            .filter(col("spot_msgid").eq(spot))
            .update(values! {
                spot_comments: (!ratings.is_empty()).then_some(ratings.len() as i64),
                spot_rating: average,
            })
            .await?;
    }
    Ok(())
}

/// One Spotnet round: reports, spots, comments, then full spots and comment articles. A step that
/// fails is noted in the summary and the others still run.
pub async fn pull(pool: &mut Pool, jobs: &Jobs, summary: &mut Summary) {
    let settings = settings();
    let comments = settings.comments_per_pass > 0;
    let stage = |state: &str| {
        jobs.with(|jobs| {
            jobs.scanner.state = state.to_string();
            jobs.scanner.group = None;
        });
    };
    let mut note = |name: &str, result: laravel::Result<u64>| match result {
        Ok(found) => {
            tracing::info!("spotnet {name}: {found}");
            found
        }
        Err(error) => {
            tracing::warn!("spotnet {name} failed: {error}");
            summary.errors.push(format!("spotnet {name}: {error}"));
            0
        }
    };
    let result = pull_group(pool, Feed::Reports, &settings, jobs).await;
    note("reports", result);
    let result = pull_group(pool, Feed::Spots, &settings, jobs).await;
    let spots = note("spots", result);
    if comments {
        let result = pull_group(pool, Feed::Comments, &settings, jobs).await;
        note("comments", result);
    }
    stage("spotnet: full spots");
    let result = fetch_full(pool, settings.full_per_pass).await;
    note("full spots", result);
    if comments {
        stage("spotnet: comments");
        let result = fetch_comments(pool, settings.comments_per_pass).await;
        note("comment articles", result);
    }
    summary.releases += spots;
}

/// Download a spot's NZB into its release, once. Releases that have files are left as they are.
pub async fn ensure_nzb(id: i64, connector: Option<Connector>) -> Result<(), String> {
    #[derive(db::FromRow)]
    struct Wanted {
        files_data: Value,
        spot_msgid: Option<String>,
        spot_nzb: Option<Value>,
        size: i64,
    }
    let text = |error: laravel::Error| error.to_string();
    let wanted: Option<Wanted> = db::table("releases")
        .select(["files_data", "spot_msgid", "spot_nzb", "size"])
        .filter(col("id").eq(id))
        .first()
        .await
        .map_err(text)?;
    let Some(wanted) = wanted else {
        return Err("no such release".into());
    };
    let Some(msgid) = wanted.spot_msgid else {
        return Ok(());
    };
    if wanted.files_data.as_array().is_some_and(|f| !f.is_empty()) {
        return Ok(());
    }
    let connector = connector.ok_or("NNTP_HOST is not set")?;
    let mut nntp = connector().await.map_err(|e| e.to_string())?;
    let mut segments: Vec<String> = wanted
        .spot_nzb
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if segments.is_empty() {
        let head = nntp
            .fetch("HEAD", &msgid)
            .await
            .map_err(|e| e.to_string())?;
        let head = head.ok_or("spot is no longer on the server")?;
        let full = parse::parse_full(&head);
        segments = full.nzb.clone();
        apply_full(id, full).await.map_err(text)?;
    }
    if segments.is_empty() {
        return Err("spot has no NZB".into());
    }
    let mut bodies = Vec::new();
    for segment in &segments {
        let body = nntp
            .fetch("BODY", segment)
            .await
            .map_err(|e| e.to_string())?;
        bodies.push(body.ok_or_else(|| format!("NZB article <{segment}> is not on the server"))?);
    }
    nntp.quit().await;
    let xml = parse::decode_nzb(&bodies)?;
    let files = parse::parse_nzb(&xml, &settings().nzb_group)?;
    if files.is_empty() {
        return Err("NZB has no files".into());
    }
    let (count, size) = parse::files_of(&files);
    db::table("releases")
        .filter(col("id").eq(id))
        .update(values! {
            files_data: serde_json::to_string(&files).map_err(|e| e.to_string())?,
            files: count,
            size: if size > 0 { size } else { wanted.size },
        })
        .await
        .map_err(text)?;
    Ok(())
}

/// What the Admin page shows about Spotnet.
pub async fn status() -> laravel::Result<Value> {
    let settings = settings();
    let states: Vec<State> = db::table("spotnet_state").get().await?;
    let mut groups = Vec::new();
    for feed in [Feed::Spots, Feed::Comments, Feed::Reports] {
        if feed == Feed::Comments && settings.comments_per_pass == 0 {
            continue;
        }
        let state = states.iter().find(|s| s.name == feed.name());
        groups.push(json!({
            "name": feed.name(),
            "group": feed.group(&settings),
            "last_article": state.map_or(0, |s| s.last_article),
            "server_last": state.and_then(|s| s.server_last),
            "found": state.map_or(0, |s| s.found),
            "scanned_at": state
                .and_then(|s| s.scanned_at)
                .map(|at| stored(scanner::unix(at).unwrap_or(0))[..19].replace(' ', "T") + "Z"),
            "error": state.and_then(|s| s.last_error.clone()),
        }));
    }
    let spots = db::table("releases")
        .filter(col("spot_msgid").is_not_null())
        .count()
        .await?;
    let blocked = db::table("spot_blocks").count().await?;
    Ok(json!({
        "enabled": enabled(), "nzb_group": settings.nzb_group, "days": settings.days,
        "report_limit": settings.report_limit, "spots": spots, "blocked": blocked, "groups": groups,
    }))
}
