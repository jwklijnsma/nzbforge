//! Retention and junk releases (port of `backend/app/cleanup.py`).

use laravel::db::{self, col};
use laravel::time::{Timestamp, tz::TimeZone};

use crate::schema;

const CHUNK: u64 = 10_000;

/// Which releases are wanted at all.
pub struct Filters {
    /// IMPORT_ADULT: false leaves adult releases out and removes the ones there.
    pub adult: bool,
    /// SKIP_OBFUSCATED: no releases whose name is only a random string.
    pub skip_obfuscated: bool,
    /// RETENTION_DAYS: 0 keeps everything.
    pub retention_days: i64,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            adult: true,
            skip_obfuscated: false,
            retention_days: 0,
        }
    }
}

impl Filters {
    pub fn wanted(&self, name: &str, category: u32) -> bool {
        let adult = (6000..7000).contains(&category);
        let random = (7000..8000).contains(&category) && is_obfuscated(name);
        (self.adult || !adult) && !(self.skip_obfuscated && random)
    }
}

/// A whole name that is a random string: 16+ hex characters, or 20+ letters and digits mixed, without
/// the dots, spaces or dashes a real release name has between its words.
pub fn is_obfuscated(name: &str) -> bool {
    let name = name.trim();
    let hex = name.len() >= 16 && name.bytes().all(|b| b.is_ascii_hexdigit());
    let mixed = name.len() >= 20
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
        && name.bytes().any(|b| b.is_ascii_digit())
        && name.bytes().any(|b| b.is_ascii_alphabetic());
    hex || mixed
}

/// The next time it is `at` ("04:30", server time). None turns maintenance off.
pub fn next_run(at: &str) -> Option<Timestamp> {
    let (hour, minute) = at.trim().split_once(':')?;
    let zone = TimeZone::system();
    let now = zone.to_datetime(Timestamp::now());
    let today = now.date().at(
        hour.parse().ok().filter(|h| (0..24).contains(h))?,
        minute.parse().ok().filter(|m| (0..60).contains(m))?,
        0,
        0,
    );
    let day = if today > now {
        today
    } else {
        today.tomorrow().ok()?
    };
    zone.to_timestamp(day).ok()
}

#[derive(Debug, Default, PartialEq)]
pub struct Removed {
    pub retention: u64,
    pub obfuscated: u64,
    pub adult: u64,
}

#[derive(db::FromRow)]
struct Found {
    id: i64,
    name: String,
    spot_msgid: Option<String>,
}

/// The Spotnet tables exist only in a database the Python application made.
async fn has_spot_tables() -> laravel::Result<bool> {
    Ok(db::table("sqlite_master")
        .filter(col("name").is_in(["spot_comments", "spot_reports"]))
        .count()
        .await?
        == 2)
}

async fn delete(rows: &[Found]) -> laravel::Result<u64> {
    if rows.is_empty() {
        return Ok(0);
    }
    let spots: Vec<String> = rows.iter().filter_map(|r| r.spot_msgid.clone()).collect();
    if !spots.is_empty() && has_spot_tables().await? {
        for table in ["spot_comments", "spot_reports"] {
            db::table(table)
                .filter(col("spot_msgid").is_in(&spots))
                .delete()
                .await?;
        }
    }
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    db::table("releases")
        .filter(col("id").is_in(&ids))
        .delete()
        .await?;
    // Counted here: SQLite's row count also includes what the word index triggers touch.
    Ok(ids.len() as u64)
}

/// Releases after `after`, in id order, that the condition picks.
async fn page(condition: &Condition, after: i64) -> laravel::Result<Vec<Found>> {
    let query = db::table("releases")
        .select(["id", "name", "spot_msgid"])
        .filter(col("id").gt(after));
    let query = match condition {
        Condition::Before(cut) => query.filter(col("posted").lt(cut.clone())),
        Condition::Category(low) => query.filter(col("category").between(*low, *low + 999)),
    };
    query.order_by(col("id").asc()).limit(CHUNK).get().await
}

enum Condition {
    Before(String),
    Category(i64),
}

/// Delete what matches, a chunk at a time so the scanner and the web server keep going.
async fn sweep(condition: Condition, only: impl Fn(&Found) -> bool) -> laravel::Result<u64> {
    let (mut after, mut gone) = (0, 0);
    loop {
        let mut rows = page(&condition, after).await?;
        let Some(last) = rows.last() else {
            return Ok(gone);
        };
        after = last.id;
        rows.retain(|r| only(r));
        gone += delete(&rows).await?;
    }
}

pub async fn run(filters: &Filters) -> laravel::Result<Removed> {
    let mut removed = Removed::default();
    if filters.retention_days > 0 {
        let cut = Timestamp::now().as_second() - filters.retention_days * 86_400;
        let cut = Timestamp::from_second(cut)?
            .in_tz("UTC")?
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string();
        removed.retention = sweep(Condition::Before(cut), |_| true).await?;
    }
    if filters.skip_obfuscated {
        removed.obfuscated = sweep(Condition::Category(7000), |r| {
            r.spot_msgid.is_none() && is_obfuscated(&r.name)
        })
        .await?;
    }
    if !filters.adult {
        removed.adult = sweep(Condition::Category(6000), |_| true).await?;
    }
    schema::statement("PRAGMA optimize").await?;
    schema::statement("PRAGMA wal_checkpoint(TRUNCATE)").await?;
    Ok(removed)
}
