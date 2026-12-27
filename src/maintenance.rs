//! Running the current parser over releases that are already there.

use std::collections::BTreeSet;

use laravel::db::{self, col, values};
use laravel::time::Timestamp;

use crate::scanner;
use crate::usenet::parser::{categorize, extract_title, file_exts, release_info};

/// The columns of `Stored`.
const COLUMNS: [&str; 8] = [
    "id",
    "name",
    "category",
    "season",
    "episode",
    "title",
    "year",
    "spot_msgid",
];

#[derive(db::FromRow)]
struct Stored {
    id: i64,
    name: String,
    category: i64,
    season: Option<i64>,
    episode: Option<i64>,
    title: Option<String>,
    year: Option<i64>,
    spot_msgid: Option<String>,
}

/// The kinds of files in a release. SQLite takes the names out of the part list, which can be
/// megabytes, one release at a time.
async fn extensions(id: i64) -> laravel::Result<BTreeSet<String>> {
    let names = db::default_connection()?
        .query(
            "SELECT group_concat(json_extract(f.value, '$.name'), char(10)) \
             FROM releases, json_each(releases.files_data) f WHERE releases.id = ?",
        )
        .bind(id)
        .scalar::<Option<String>>()
        .await?
        .flatten()
        .unwrap_or_default();
    Ok(file_exts(names.lines()))
}

fn now() -> String {
    scanner::stored(Timestamp::now().as_second())
}

async fn write_details(id: i64, name: &str) -> laravel::Result<()> {
    let info = release_info(name);
    db::table("releases")
        .filter(col("id").eq(id))
        .update(values! {
            resolution: info.resolution,
            source: info.source,
            video_codec: info.video_codec,
            hdr: info.hdr,
            audio: info.audio,
            languages: info.languages,
            subtitles: info.subtitles,
            edition: info.edition,
            release_group: info.release_group,
            info_at: now(),
        })
        .await?;
    Ok(())
}

/// Fill the details of releases indexed before they existed, and look at "Other" again.
pub async fn tag_pending(limit: u64) -> laravel::Result<usize> {
    let rows: Vec<Stored> = db::table("releases")
        .select(COLUMNS)
        .filter(col("info_at").is_null())
        .limit(limit)
        .get()
        .await?;
    for row in &rows {
        write_details(row.id, &row.name).await?;
        if row.category == 8000 {
            let (category, _, _) = categorize(&row.name, &extensions(row.id).await?);
            db::table("releases")
                .filter(col("id").eq(row.id))
                .update(values! { category: i64::from(category) })
                .await?;
        }
    }
    Ok(rows.len())
}

/// Parse every release again: category, episode, title, year and details. A release whose title
/// changes gets its metadata looked up again. Spots keep the category Spotnet gave them.
/// Returns (looked at, changed).
pub async fn reindex(since: Option<String>, category: Option<i64>) -> laravel::Result<(u64, u64)> {
    let (mut after, mut seen, mut changed) = (0, 0, 0);
    loop {
        let mut query = db::table("releases").filter(col("id").gt(after));
        if let Some(since) = &since {
            query = query.filter(col("posted").ge(since.clone()));
        }
        if let Some(category) = category {
            query = if category % 1000 == 0 {
                query.filter(col("category").between(category, category + 999))
            } else {
                query.filter(col("category").eq(category))
            };
        }
        let rows: Vec<Stored> = query
            .select(COLUMNS)
            .order_by(col("id").asc())
            .limit(5000)
            .get()
            .await?;
        let Some(last) = rows.last() else {
            return Ok((seen, changed));
        };
        after = last.id;
        seen += rows.len() as u64;
        db::transaction(async |_| {
            for row in &rows {
                let spot = row.spot_msgid.as_deref().is_some_and(|id| !id.is_empty());
                let (mut category, mut season, mut episode) =
                    (row.category, row.season, row.episode);
                if !spot {
                    let (found, found_season, found_episode) =
                        categorize(&row.name, &extensions(row.id).await?);
                    category = i64::from(found);
                    season = found_season.map(i64::from);
                    episode = found_episode.map(i64::from);
                }
                let cleaned = if spot {
                    row.name.replace(['(', ')', '[', ']', '{', '}'], " ")
                } else {
                    row.name.clone()
                };
                let (title, year) = extract_title(&cleaned);
                let year = year.map(i64::from);
                let renamed = title != row.title || year != row.year;
                write_details(row.id, &row.name).await?;
                if renamed || (category, season, episode) != (row.category, row.season, row.episode)
                {
                    changed += 1;
                    let release = db::table("releases").filter(col("id").eq(row.id));
                    release
                        .clone()
                        .update(values! {
                            category: category,
                            season: season,
                            episode: episode,
                            title: title,
                            year: year,
                        })
                        .await?;
                    if renamed {
                        release
                            .update(values! { enriched_at: None::<String> })
                            .await?;
                    }
                }
            }
            Ok(())
        })
        .await?;
    }
}
