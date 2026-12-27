//! What the console and the web server share: settings from the environment, a scan pass, the
//! group import and the status the web page shows.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use laravel::db::{self, col, values};
use laravel::time::Timestamp;
use serde::Serialize;

use crate::cleanup::{self, Filters};
use crate::scanner::{self, Group, Limits, Settings};
use crate::usenet::nntp::{self, Connector, Pool};

/// PROFILE=spotnet: Spotweb-like, no alt.binaries pulling and a year of spots. What is set wins.
const SPOTNET_PROFILE: [(&str, &str); 4] = [
    ("SPOTNET", "1"),
    ("BINARIES", "0"),
    ("SPOTNET_DAYS", "365"),
    ("RETENTION_DAYS", "365"),
];

/// LOW_MEMORY: smaller steps everywhere, for a small computer. What is set wins.
const LOW_MEMORY: [(&str, &str); 9] = [
    ("NNTP_CONNECTIONS", "2"),
    ("SCAN_BATCH", "2000"),
    ("NNTP_MAX_RESPONSE_MB", "32"),
    ("NFO_PER_PASS", "25"),
    ("ENRICH_PER_PASS", "200"),
    ("ENRICH_WORKERS", "2"),
    ("DB_CACHE_MB", "4"),
    ("DB_MAX_CONNECTIONS", "3"),
    ("NZB_MAX_SEGMENTS", "250000"),
];

/// With this much memory or less, LOW_MEMORY is on unless it is set to 0.
const SMALL: u64 = 1 << 30;

fn set(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn env(name: &str) -> Option<String> {
    let default = |list: &[(&str, &str)]| {
        list.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    };
    set(name)
        .or_else(|| {
            set("PROFILE")
                .filter(|p| p.trim().eq_ignore_ascii_case("spotnet"))
                .and_then(|_| default(&SPOTNET_PROFILE))
        })
        .or_else(|| default(&LOW_MEMORY).filter(|_| low_memory()))
}

/// LOW_MEMORY=1/0 forces the low-memory mode on or off; without it, the memory there is decides.
pub fn low_memory() -> bool {
    static SMALL_COMPUTER: LazyLock<bool> = LazyLock::new(|| {
        let read = |path| std::fs::read_to_string(path).unwrap_or_default();
        // Control groups version 2, or 1 on an older system.
        let mut cgroup = read("/sys/fs/cgroup/memory.max");
        if cgroup.is_empty() {
            cgroup = read("/sys/fs/cgroup/memory/memory.limit_in_bytes");
        }
        memory_limit(&read("/proc/meminfo"), &cgroup).is_some_and(|bytes| bytes <= SMALL)
    });
    match set("LOW_MEMORY") {
        Some(mode) if !mode.trim().eq_ignore_ascii_case("auto") => truthy(&mode),
        _ => *SMALL_COMPUTER,
    }
}

/// The memory nzbforge may use, in bytes: the computer's, or less when its container has a limit.
pub fn memory_limit(meminfo: &str, cgroup: &str) -> Option<u64> {
    let total = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .map(|kilobytes| kilobytes * 1024);
    // "max" when there is no limit.
    let limit = cgroup.trim().parse::<u64>().ok();
    total.into_iter().chain(limit).min()
}

pub fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    env(name)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

pub fn flag(name: &str, default: bool) -> bool {
    env(name).map_or(default, |v| truthy(&v))
}

pub fn truthy(value: &str) -> bool {
    ["1", "true", "yes", "on"].contains(&value.trim().to_lowercase().as_str())
}

pub fn filters() -> Filters {
    Filters {
        adult: flag("IMPORT_ADULT", true),
        skip_obfuscated: flag("SKIP_OBFUSCATED", false),
        retention_days: env_or("RETENTION_DAYS", 0),
    }
}

pub fn settings() -> Settings {
    let default = Settings::default();
    Settings {
        batch: env_or("SCAN_BATCH", default.batch),
        initial_articles: env_or("INITIAL_ARTICLES", default.initial_articles),
        initial_days: env_or("INITIAL_DAYS", default.initial_days),
        catch_up_days: env_or("CATCH_UP_DAYS", default.catch_up_days),
        skip_stale_days: env_or("SKIP_STALE_DAYS", default.skip_stale_days),
        skip_junk_after: env_or("SKIP_JUNK_AFTER", default.skip_junk_after),
        skip_junk_ratio: env_or("SKIP_JUNK_RATIO", default.skip_junk_ratio),
        limits: Limits {
            min_completion: env_or("MIN_COMPLETION", default.limits.min_completion),
            expire_days: env_or("EXPIRE_DAYS", default.limits.expire_days),
            collection_max_days: env_or("COLLECTION_MAX_DAYS", default.limits.collection_max_days),
            expire_behind: (env_or("EXPIRE_BEHIND_HOURS", 6.0_f64) * 3600.0) as i64,
        },
        filters: filters(),
        postprocess_every: std::time::Duration::from_secs(env_or("POSTPROCESS_EVERY", 300)),
        progress: default.progress,
    }
}

pub fn connections() -> usize {
    env_or("NNTP_CONNECTIONS", 8).max(1)
}

pub fn scan_interval() -> u64 {
    env_or("SCAN_INTERVAL", 300)
}

/// Opens logged-in connections to NNTP_HOST. None when no provider is set.
pub fn connector() -> Option<Connector> {
    let host = env("NNTP_HOST")?;
    let port = env_or("NNTP_PORT", 563);
    let tls = env("NNTP_SSL").is_none_or(|v| v == "1");
    let user = env("NNTP_USER").unwrap_or_default();
    let password = env("NNTP_PASS").unwrap_or_default();
    let compress = flag("NNTP_COMPRESS", true);
    Some(Arc::new(move || {
        let (host, user, password) = (host.clone(), user.clone(), password.clone());
        Box::pin(async move {
            let mut client = nntp::connect(&host, port, tls).await?;
            client.login(&user, &password).await?;
            if compress {
                client.compress().await?;
            }
            Ok(client)
        })
    }))
}

/// SCANNER=1/0 forces the background scanner on or off; without it, it runs when NNTP_HOST is set.
pub fn scanner_enabled() -> bool {
    match env("SCANNER") {
        Some(mode) if truthy(&mode) => true,
        Some(mode)
            if ["0", "false", "no", "off"].contains(&mode.trim().to_lowercase().as_str()) =>
        {
            false
        }
        _ => env("NNTP_HOST").is_some(),
    }
}

/// The time now, as the web page reads it.
pub fn now_iso() -> String {
    iso(Timestamp::now().as_second())
}

fn iso(unix: i64) -> String {
    scanner::stored(unix)[..19].replace(' ', "T") + "Z"
}

#[derive(Serialize, Clone, Default)]
pub struct Summary {
    pub groups: u64,
    pub headers: u64,
    pub releases: u64,
    pub errors: Vec<String>,
    pub only: Option<Vec<String>>,
    pub finished: String,
    pub seconds: u64,
}

#[derive(Serialize, Clone)]
pub struct Scanner {
    pub state: String,
    pub group: Option<String>,
    pub group_index: usize,
    pub group_count: usize,
    pub article: u64,
    pub article_from: u64,
    pub article_to: u64,
    pub headers: u64,
    pub rate: u64,
    pub connections: usize,
    pub compressed: bool,
    pub started: Option<String>,
    pub next_run: Option<String>,
    pub last_pass: Option<Summary>,
    pub queued: Vec<String>,
    pub enabled: bool,
}

impl Default for Scanner {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            group: None,
            group_index: 0,
            group_count: 0,
            article: 0,
            article_from: 0,
            article_to: 0,
            headers: 0,
            rate: 0,
            connections: 0,
            compressed: false,
            started: None,
            next_run: None,
            last_pass: None,
            queued: Vec::new(),
            enabled: false,
        }
    }
}

impl Scanner {
    /// A new pass: everything from zero but the summary of the last one.
    fn restarted(&self) -> Scanner {
        Scanner {
            state: "connecting".into(),
            started: Some(now_iso()),
            compressed: flag("NNTP_COMPRESS", true),
            last_pass: self.last_pass.clone(),
            ..Scanner::default()
        }
    }
}

#[derive(Serialize, Clone)]
pub struct Import {
    pub state: String,
    pub pattern: Option<String>,
    pub matched: u64,
    pub added: u64,
    pub error: Option<String>,
    pub started: Option<String>,
    pub finished: Option<String>,
}

#[derive(Default)]
pub struct State {
    pub scanner: Scanner,
    pub import: Option<Import>,
    /// Groups asked for with "pull now".
    pub requested: BTreeSet<String>,
    /// "Pull all groups now".
    pub pull_all: bool,
    /// When the next automatic pass starts (unix time).
    pub due: i64,
    /// The maintenance job running, and the result of the last one.
    pub maintenance: Option<String>,
    pub last_maintenance: Option<serde_json::Value>,
}

/// One per application: what the background work is doing.
#[derive(Default, Clone)]
pub struct Jobs(Arc<Mutex<State>>);

impl Jobs {
    pub fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(
            &mut self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    pub fn status(&self) -> serde_json::Value {
        self.with(|state| {
            let mut scanner = state.scanner.clone();
            scanner.queued = state.requested.iter().cloned().collect();
            scanner.enabled = scanner_enabled();
            let import = state.import.clone().unwrap_or(Import {
                state: "idle".into(),
                pattern: None,
                matched: 0,
                added: 0,
                error: None,
                started: None,
                finished: None,
            });
            serde_json::json!({ "scanner": scanner, "import": import })
        })
    }

    /// Runs the pass that is asked for or due, if any. The server calls this every second.
    pub async fn tick(&self) -> laravel::Result<()> {
        let enabled = scanner_enabled();
        let request = self.with(|state| {
            let asked = state.pull_all || !state.requested.is_empty();
            if !asked && !(enabled && Timestamp::now().as_second() >= state.due) {
                return None;
            }
            let all = std::mem::take(&mut state.pull_all) || !asked;
            let names = std::mem::take(&mut state.requested);
            Some((!all).then_some(names))
        });
        let Some(only) = request else {
            return Ok(());
        };
        let Some(connector) = connector() else {
            return Ok(());
        };
        let result = pass(connector, settings(), connections(), only, self).await;
        self.with(|state| {
            state.due = Timestamp::now().as_second() + scan_interval() as i64;
            state.scanner.state = if scanner_enabled() {
                "waiting".into()
            } else {
                "idle".into()
            };
            state.scanner.next_run = scanner_enabled().then(|| iso(state.due));
        });
        result.map(|_| ())
    }
}

/// One pass over all active groups, or over the groups in `only`.
pub async fn pass(
    connector: Connector,
    mut settings: Settings,
    connections: usize,
    only: Option<BTreeSet<String>>,
    jobs: &Jobs,
) -> laravel::Result<Summary> {
    let started = Instant::now();
    let mut summary = Summary {
        only: only.as_ref().map(|names| names.iter().cloned().collect()),
        ..Summary::default()
    };
    jobs.with(|state| {
        state.scanner = state.scanner.restarted();
    });

    let result = async {
        let mut query = db::table("groups");
        query = match &only {
            Some(names) => {
                query.filter(col("name").is_in(names.iter().cloned().collect::<Vec<_>>()))
            }
            None => query.filter(col("active").eq(true)),
        };
        let groups: Vec<Group> = if only.is_some() || flag("BINARIES", true) {
            query.order_by(col("name").asc()).get().await?
        } else {
            Vec::new()
        };
        let mut pool = Pool::open(connector, connections).await?;
        let size = pool.size();
        jobs.with(|state| state.scanner.connections = size);

        let watcher = jobs.clone();
        settings.progress = Arc::new(move |article, from, to, headers| {
            watcher.with(|state| {
                let scanner = &mut state.scanner;
                scanner.article = article;
                scanner.article_from = from;
                scanner.article_to = to;
                scanner.headers += headers;
                let seconds = started.elapsed().as_secs().max(1);
                scanner.rate = scanner.headers / seconds;
            });
        });

        let count = groups.len();
        // Posters and descriptions turn up during a long pass, not only after it.
        let mut enriched = Instant::now();
        let every = env_or("ENRICH_EVERY", 60);
        for (index, group) in groups.iter().enumerate() {
            jobs.with(|state| {
                let scanner = &mut state.scanner;
                scanner.state = "scanning".into();
                scanner.group = Some(group.name.clone());
                scanner.group_index = index + 1;
                scanner.group_count = count;
                (scanner.article, scanner.article_from, scanner.article_to) = (0, 0, 0);
                state.requested.remove(&group.name);
            });
            match scanner::pull(&mut pool, group, &settings).await {
                Ok((headers, made)) => {
                    tracing::info!("{}: {headers} headers, {made} releases", group.name);
                    summary.groups += 1;
                    summary.headers += headers;
                    summary.releases += made;
                }
                // This group only: carry on with the others.
                Err(error) => {
                    tracing::warn!("{}: skipped ({error})", group.name);
                    summary.errors.push(format!("{}: {error}", group.name));
                    let message: String = error.to_string().chars().take(255).collect();
                    db::table("groups")
                        .filter(col("id").eq(group.id))
                        .update(values! { last_error: message })
                        .await?;
                }
            }
            if enriched.elapsed().as_secs() >= every {
                enrich().await;
                enriched = Instant::now();
            }
        }
        // Spotnet runs in every pass over all groups.
        if only.is_none() && crate::spotnet::enabled() {
            crate::spotnet::pull(&mut pool, jobs, &mut summary).await;
        }
        let nfos = env_or("NFO_PER_PASS", 100);
        if nfos > 0 {
            jobs.with(|state| {
                state.scanner.state = "reading NFO files".into();
                state.scanner.group = None;
            });
            if let Err(error) = crate::metadata::fetch_nfos(&mut pool, nfos).await {
                tracing::warn!("nfo: {error}");
            }
        }
        pool.close().await;
        jobs.with(|state| {
            state.scanner.state = "looking up metadata".into();
            state.scanner.group = None;
        });
        enrich().await;
        Ok::<_, laravel::Error>(())
    }
    .await;

    if let Err(error) = &result {
        summary.errors.push(error.to_string());
    }
    summary.finished = now_iso();
    summary.seconds = started.elapsed().as_secs();
    jobs.with(|state| {
        state.scanner.state = "idle".into();
        state.scanner.group = None;
        state.scanner.last_pass = Some(summary.clone());
    });
    result.map(|()| summary)
}

/// Details of new releases; a site that is down must not fail the pass.
async fn enrich() {
    if let Err(error) = crate::metadata::enrich_pending(&crate::metadata::settings()).await {
        tracing::warn!("metadata lookup failed: {error}");
    }
}

/// The groups most indexers start with.
const POPULAR: &str = "anime ath audiobooks b4e bloaf blu-ray bluray boneless cd.image cores dc documentaries \
    dvd dvdr e-book e-book.flood e-book.technical ebook etc frogs games ghosts hdtv hdtv.x264 highspeed \
    inner-sanctum misc mom moovee movies.divx movies.x264 movies.xvid mp3 mp3.audiobooks multimedia \
    multimedia.anime multimedia.anime.highspeed multimedia.documentaries music.flac nl sounds.flac \
    sounds.lossless sounds.mp3 sounds.mp3.complete_cd teevee town tun tv u-4all usenet-space-cowboys warez \
    welovehelix x264";

/// Group names go into NNTP commands: letters, digits and the punctuation real names use.
pub fn group_name_ok(name: &str) -> bool {
    name.len() <= 255
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".+_-".contains(c))
}

/// Like a group name, but with the wildcards of LIST ACTIVE.
pub fn group_pattern_ok(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern.len() <= 255
        && pattern
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+_*?,!-".contains(c))
}

#[derive(db::FromRow)]
struct Known {
    name: String,
    active: bool,
    last_error: Option<String>,
}

/// Add every group of the provider that matches ("popular": the usual ones) and has `min_articles`.
/// `only`: switch every other group off (nothing is deleted). Returns (added, matched).
pub async fn import_groups(
    connector: &Connector,
    pattern: &str,
    min_articles: u64,
    only: bool,
) -> laravel::Result<(u64, u64)> {
    let popular = pattern == "popular";
    let wanted: HashSet<String> = POPULAR
        .split_whitespace()
        .map(|name| format!("alt.binaries.{name}"))
        .collect();
    let mut client = connector().await?;
    let listed = client
        .list_active(if popular { "alt.binaries.*" } else { pattern })
        .await?;
    client.quit().await;

    let known: Vec<Known> = db::table("groups").get().await?;
    let mut have: HashSet<String> = known.iter().map(|group| group.name.clone()).collect();
    let mut keep = HashSet::new();
    let mut added = 0;
    let mut new = Vec::new();
    for (name, first, last, status) in listed {
        let articles = (last + 1).saturating_sub(first);
        // Aliases, removed groups and (almost) empty groups are of no use.
        if (popular && !wanted.contains(&name))
            || status.starts_with(['=', 'x'])
            || articles < min_articles
            || !group_name_ok(&name)
        {
            continue;
        }
        keep.insert(name.clone());
        if have.insert(name.clone()) {
            new.push((name, first, last));
        }
    }
    db::transaction(async |_| {
        added = 0;
        for (name, first, last) in &new {
            db::table("groups")
                .insert(values! {
                    name: name.clone(),
                    last_article: 0,
                    active: true,
                    server_first: *first as i64,
                    server_last: *last as i64,
                })
                .await?;
            added += 1;
        }
        if only && !keep.is_empty() {
            // Groups switched off as dead or junk stay off.
            let skipped: HashSet<&str> = known
                .iter()
                .filter(|g| {
                    !g.active
                        && g.last_error
                            .as_deref()
                            .is_some_and(|e| e.starts_with("Skipped: "))
                })
                .map(|g| g.name.as_str())
                .collect();
            for name in &have {
                if skipped.contains(name.as_str()) {
                    continue;
                }
                db::table("groups")
                    .filter(col("name").eq(name.clone()))
                    .update(values! { active: keep.contains(name) })
                    .await?;
            }
        }
        Ok(())
    })
    .await?;
    Ok((added, keep.len() as u64))
}

/// Apply retention and the release filters now.
pub async fn clean() -> laravel::Result<cleanup::Removed> {
    let removed = cleanup::run(&filters()).await?;
    crate::schema::optimize(flag("MAINTENANCE_VACUUM", false)).await?;
    Ok(removed)
}
