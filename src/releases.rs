//! Read side of the `releases` table.

use laravel::db::{self, col};
use laravel::time::Timestamp;
use laravel::time::civil::DateTime;

use crate::newznab::Item;
use crate::schema;
use crate::usenet::nzb;
use crate::usenet::parser::search_name;

/// Characters of a search text, and words of it, that are used.
const MAX_QUERY: usize = 200;
const MAX_TERMS: usize = 12;
/// Totals are exact up to this many matches.
const COUNT_CAP: u64 = 10_000;

/// The columns of `Release`. The part list (`files_data`) is left out: it is megabytes for a large
/// release, and a page of results would hold a hundred of them.
const COLUMNS: [&str; 19] = [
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
    "imdbid",
    "tvdbid",
    "tmdbid",
    "poster_url",
    "rating",
    "year",
    "overview",
];

#[derive(db::FromRow)]
pub struct Release {
    pub id: i64,
    pub guid: String,
    pub name: String,
    pub group_name: String,
    pub poster: String,
    pub posted: DateTime,
    pub size: i64,
    pub category: i64,
    pub files: i64,
    pub grabs: i64,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub imdbid: Option<String>,
    pub tvdbid: Option<i64>,
    pub tmdbid: Option<i64>,
    pub poster_url: Option<String>,
    pub rating: Option<f64>,
    pub year: Option<i64>,
    pub overview: Option<String>,
}

impl From<Release> for Item {
    fn from(r: Release) -> Self {
        Item {
            guid: r.guid,
            name: r.name,
            group_name: r.group_name,
            poster: r.poster,
            posted: r.posted,
            size: r.size,
            category: u32::try_from(r.category).unwrap_or(8000),
            files: r.files,
            grabs: r.grabs,
            season: r.season,
            episode: r.episode,
            imdbid: r.imdbid,
            tvdbid: r.tvdbid,
            tmdbid: r.tmdbid,
            poster_url: r.poster_url,
            rating: r.rating,
            year: r.year,
            overview: r.overview,
        }
    }
}

#[derive(Default)]
pub struct Search {
    pub q: Option<String>,
    pub cat: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    /// Posted at or after this moment (UTC).
    pub since: Option<DateTime>,
    pub tvdbid: Option<i64>,
    pub imdbid: Option<String>,
    pub tmdbid: Option<i64>,
}

/// The words of a search text, as they are matched against `searchname`.
pub fn terms(q: &str) -> Vec<String> {
    let q: String = q.chars().take(MAX_QUERY).collect();
    q.to_lowercase()
        .replace(['%', '_'], " ")
        .split_whitespace()
        .take(MAX_TERMS)
        .map(str::to_string)
        .collect()
}

/// The words of a search as an FTS5 query: each must be there, as a word or the start of one.
pub fn match_query(q: &str) -> String {
    q.chars()
        .take(MAX_QUERY)
        .collect::<String>()
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(MAX_TERMS)
        .map(|word| format!("\"{word}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `tt0012345` from whatever form the client sends the IMDb id in.
pub fn imdb_id(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| format!("tt{digits:0>7}"))
}

pub async fn find(guid: &str) -> laravel::Result<Option<Release>> {
    db::table("releases")
        .select(COLUMNS)
        .filter(col("guid").eq(guid.to_string()))
        .first()
        .await
}

/// The files of one release and their parts, for its NZB. Empty for a spot not downloaded yet.
pub async fn files(id: i64) -> laravel::Result<Vec<nzb::File>> {
    let data = db::default_connection()?
        .query("SELECT CAST(files_data AS TEXT) FROM releases WHERE id = ?")
        .bind(id)
        .scalar::<String>()
        .await?
        .unwrap_or_default();
    Ok(serde_json::from_str(&data).unwrap_or_default())
}

pub async fn count_grab(id: i64) -> laravel::Result<()> {
    db::table("releases")
        .filter(col("id").eq(id))
        .increment("grabs", 1)
        .await?;
    Ok(())
}

/// The parsed title of a release that already carries this id, as a search name.
async fn known_title(
    column: &'static str,
    value: db::Value<'static>,
) -> laravel::Result<Option<String>> {
    #[derive(db::FromRow)]
    struct Title {
        title: String,
    }
    let row: Option<Title> = db::table("releases")
        .select(["title"])
        .filter(col(column).eq(value))
        .filter(col("title").is_not_null())
        .first()
        .await?;
    Ok(row.map(|r| search_name(&r.title)).filter(|t| !t.is_empty()))
}

/// The releases that match a search.
pub async fn query(search: &Search) -> laravel::Result<db::Builder> {
    let mut query = db::table("releases");
    let text = search.q.as_deref().unwrap_or_default();
    let words = match_query(text);
    if !words.is_empty() && schema::word_index_ready().await? {
        query = query.filter(db::raw!(
            "id in (select rowid from releases_fts where releases_fts match {words})"
        ));
    } else {
        for term in terms(text) {
            query = query.filter(col("searchname").like(format!("%{term}%")));
        }
    }

    let ids: Vec<i64> = search
        .cat
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .filter_map(|c| c.trim().parse().ok())
        .filter(|&c| (0..1_000_000).contains(&c))
        .collect();
    if !ids.is_empty() {
        query = query.filter(db::any(ids.into_iter().map(|c| {
            if c % 1000 == 0 {
                col("category").between(c, c + 999)
            } else {
                col("category").eq(c)
            }
        })));
    }

    // Releases without metadata still match when they share a title with one that has the id.
    let number = |v: i64| -> db::Value<'static> { v.into() };
    let text = |v: String| -> db::Value<'static> { v.into() };
    let by_id = [
        ("tvdbid", search.tvdbid.map(number)),
        ("tmdbid", search.tmdbid.map(number)),
        (
            "imdbid",
            search.imdbid.as_deref().and_then(imdb_id).map(text),
        ),
    ];
    for (column, value) in by_id {
        let Some(value) = value else { continue };
        query = match known_title(column, value.clone()).await? {
            Some(title) => query.filter(
                col(column).eq(value)
                    | (col(column).is_null() & col("searchname").like(format!("{title}%"))),
            ),
            None => query.filter(col(column).eq(value)),
        };
    }

    if let Some(season) = search.season {
        query = query.filter(col("season").eq(season));
    }
    if let Some(episode) = search.episode {
        query = query.filter(col("episode").eq(episode));
    }
    if let Some(since) = search.since {
        let since = since.strftime("%Y-%m-%d %H:%M:%S").to_string();
        query = query.filter(col("posted").ge(since));
    }

    Ok(query)
}

/// Matches, exact up to COUNT_CAP, and whether there are more.
pub async fn count(query: db::Builder) -> laravel::Result<(u64, bool)> {
    #[derive(db::FromRow)]
    struct Id {
        #[allow(dead_code)]
        id: i64,
    }
    let matches: Vec<Id> = query.select(["id"]).limit(COUNT_CAP + 1).get().await?;
    let found = matches.len() as u64;
    Ok((found.min(COUNT_CAP), found > COUNT_CAP))
}

/// Newest first: one page of releases and the number of matches.
pub async fn search(
    search: &Search,
    limit: u64,
    offset: u64,
) -> laravel::Result<(Vec<Release>, u64)> {
    page(query(search).await?, limit, offset).await
}

/// Newest first: one page of what a query matches, and the number of matches.
pub async fn page(
    query: db::Builder,
    limit: u64,
    offset: u64,
) -> laravel::Result<(Vec<Release>, u64)> {
    let (total, _) = count(query.clone()).await?;
    let rows = query
        .select(COLUMNS)
        .order_by(col("posted").desc())
        .limit(limit)
        .offset(offset)
        .get()
        .await?;
    Ok((rows, total))
}

/// The moment `days` ago, for `Search::since`.
pub fn days_ago(days: i64) -> Option<DateTime> {
    let seconds = days.min(100_000).checked_mul(86_400)?;
    let then = Timestamp::from_second(Timestamp::now().as_second() - seconds).ok()?;
    Some(then.in_tz("UTC").ok()?.datetime())
}
