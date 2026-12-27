//! The SQLite tables. A database of the earlier Python version is upgraded in place.

use laravel::db;

const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY, username VARCHAR(64) NOT NULL UNIQUE, \
     api_key VARCHAR(64) NOT NULL UNIQUE, is_admin BOOLEAN NOT NULL)",
    "CREATE TABLE IF NOT EXISTS \"groups\" (id INTEGER PRIMARY KEY, name VARCHAR(255) NOT NULL UNIQUE, \
     last_article BIGINT NOT NULL, active BOOLEAN NOT NULL, server_first BIGINT, server_last BIGINT, \
     scanned_at DATETIME, last_error VARCHAR(255), newest_post DATETIME, headers_seen BIGINT, \
     binaries_seen BIGINT, pulled_to DATETIME)",
    "CREATE TABLE IF NOT EXISTS collections (id INTEGER PRIMARY KEY, group_id INTEGER NOT NULL, \
     poster VARCHAR(255) NOT NULL, base VARCHAR(512) NOT NULL, set_total INTEGER, posted DATETIME NOT NULL, \
     updated DATETIME NOT NULL, data JSON NOT NULL, files JSON, have INTEGER, UNIQUE (group_id, poster, base))",
    "CREATE TABLE IF NOT EXISTS collection_chunks (id INTEGER PRIMARY KEY, \
     collection_id INTEGER NOT NULL REFERENCES collections (id) ON DELETE CASCADE, parts JSON NOT NULL)",
    "CREATE INDEX IF NOT EXISTS ix_collection_chunks_collection_id ON collection_chunks (collection_id)",
    "CREATE INDEX IF NOT EXISTS ix_collections_group_base ON collections (group_id, base)",
    "CREATE TABLE IF NOT EXISTS releases (id INTEGER PRIMARY KEY, guid VARCHAR(40) NOT NULL UNIQUE, \
     name VARCHAR(512) NOT NULL, searchname VARCHAR(512) NOT NULL, group_name VARCHAR(255) NOT NULL, \
     poster VARCHAR(255) NOT NULL, posted DATETIME NOT NULL, size BIGINT NOT NULL, category INTEGER NOT NULL, \
     season INTEGER, episode INTEGER, files INTEGER NOT NULL, grabs INTEGER NOT NULL, files_data JSON NOT NULL, \
     title VARCHAR(512), meta_title VARCHAR(512), year INTEGER, imdbid VARCHAR(16), tvdbid INTEGER, \
     tmdbid INTEGER, overview TEXT, poster_url VARCHAR(512), rating FLOAT, nfo TEXT, enriched_at DATETIME, \
     nfo_at DATETIME, genres VARCHAR(255), website VARCHAR(512), resolution VARCHAR(16), source VARCHAR(16), \
     video_codec VARCHAR(16), hdr VARCHAR(64), audio VARCHAR(32), languages VARCHAR(128), \
     subtitles VARCHAR(64), edition VARCHAR(128), release_group VARCHAR(32), info_at DATETIME, \
     spot_msgid VARCHAR(255), spot_nzb JSON, spot_tag VARCHAR(128), spot_description TEXT, \
     spotter_id VARCHAR(32), spot_full_at DATETIME, spot_comments INTEGER, spot_rating FLOAT, \
     spot_reports INTEGER)",
    "CREATE INDEX IF NOT EXISTS ix_releases_posted ON releases (posted)",
    "CREATE INDEX IF NOT EXISTS ix_releases_category ON releases (category)",
    "CREATE INDEX IF NOT EXISTS ix_releases_searchname ON releases (searchname)",
    "CREATE INDEX IF NOT EXISTS ix_releases_spot_msgid ON releases (spot_msgid)",
    "CREATE INDEX IF NOT EXISTS ix_releases_imdbid ON releases (imdbid)",
    "CREATE INDEX IF NOT EXISTS ix_releases_tvdbid ON releases (tvdbid)",
    "CREATE INDEX IF NOT EXISTS ix_releases_tmdbid ON releases (tmdbid)",
    "CREATE INDEX IF NOT EXISTS ix_releases_resolution ON releases (resolution)",
    "CREATE INDEX IF NOT EXISTS ix_releases_source ON releases (source)",
    "CREATE INDEX IF NOT EXISTS ix_releases_size ON releases (size)",
    "CREATE INDEX IF NOT EXISTS ix_releases_grabs ON releases (grabs)",
    "CREATE INDEX IF NOT EXISTS ix_releases_rating ON releases (rating)",
    "CREATE INDEX IF NOT EXISTS ix_releases_title ON releases (title)",
    "CREATE TABLE IF NOT EXISTS spotnet_state (name VARCHAR(16) PRIMARY KEY, \"group\" VARCHAR(255) NOT NULL, \
     last_article BIGINT NOT NULL, server_first BIGINT, server_last BIGINT, scanned_at DATETIME, \
     last_error VARCHAR(255), found BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS spot_comments (id INTEGER PRIMARY KEY, msgid VARCHAR(255) NOT NULL UNIQUE, \
     spot_msgid VARCHAR(255) NOT NULL, posted DATETIME NOT NULL, rating INTEGER NOT NULL, poster VARCHAR(255), \
     spotter_id VARCHAR(32), body TEXT, verified BOOLEAN)",
    "CREATE INDEX IF NOT EXISTS ix_spot_comments_spot_msgid ON spot_comments (spot_msgid)",
    "CREATE TABLE IF NOT EXISTS spot_reports (id INTEGER PRIMARY KEY, msgid VARCHAR(255) NOT NULL UNIQUE, \
     spot_msgid VARCHAR(255) NOT NULL, reporter VARCHAR(255) NOT NULL, keyword VARCHAR(32) NOT NULL)",
    "CREATE INDEX IF NOT EXISTS ix_spot_reports_spot_msgid ON spot_reports (spot_msgid)",
    "CREATE TABLE IF NOT EXISTS spot_blocks (msgid VARCHAR(255) PRIMARY KEY, reason VARCHAR(64) NOT NULL, \
     at DATETIME NOT NULL)",
    "CREATE TABLE IF NOT EXISTS watches (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL, \
     q VARCHAR(200) NOT NULL, cat INTEGER, added DATETIME NOT NULL)",
    "CREATE INDEX IF NOT EXISTS ix_watches_user_id ON watches (user_id)",
];

/// The word index of the release names, kept up to date by triggers.
const WORD_INDEX: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS nzbforge_meta (key VARCHAR(64) PRIMARY KEY, value TEXT)",
    "CREATE VIRTUAL TABLE IF NOT EXISTS releases_fts USING fts5(searchname, content='releases', \
     content_rowid='id', tokenize='unicode61 remove_diacritics 2')",
    "CREATE TRIGGER IF NOT EXISTS releases_fts_ai AFTER INSERT ON releases BEGIN \
     INSERT INTO releases_fts(rowid, searchname) VALUES (new.id, new.searchname); END",
    "CREATE TRIGGER IF NOT EXISTS releases_fts_ad AFTER DELETE ON releases BEGIN \
     INSERT INTO releases_fts(releases_fts, rowid, searchname) VALUES ('delete', old.id, old.searchname); END",
    "CREATE TRIGGER IF NOT EXISTS releases_fts_au AFTER UPDATE OF searchname ON releases BEGIN \
     INSERT INTO releases_fts(releases_fts, rowid, searchname) VALUES ('delete', old.id, old.searchname); \
     INSERT INTO releases_fts(rowid, searchname) VALUES (new.id, new.searchname); END",
];

pub async fn statement(sql: &'static str) -> laravel::Result<()> {
    db::default_connection()?.query(sql).statement().await?;
    Ok(())
}

async fn number(sql: &'static str) -> laravel::Result<i64> {
    Ok(db::default_connection()?
        .query(sql)
        .scalar::<i64>()
        .await?
        .unwrap_or(0))
}

/// (name, type) of every column of a CREATE TABLE statement, and the table's name.
fn columns(sql: &str) -> Option<(&str, Vec<(&str, &str)>)> {
    let rest = sql.strip_prefix("CREATE TABLE IF NOT EXISTS ")?;
    let (table, body) = rest.split_once(" (")?;
    let columns = body
        .split(", ")
        .filter_map(|definition| {
            let mut words = definition.trim_end_matches(')').split(' ');
            let (name, kind) = (words.next()?, words.next()?);
            // Constraints and the column lists inside them are not columns.
            (name != "UNIQUE" && !name.ends_with(')') && kind != "(group_id,")
                .then_some((name, kind))
        })
        .collect();
    Some((table.trim_matches('"'), columns))
}

/// New columns are added to tables an older version made, always as nullable ones.
async fn add_missing_columns() -> laravel::Result<()> {
    for sql in TABLES {
        let Some((table, wanted)) = columns(sql) else {
            continue;
        };
        let have: Vec<String> = db::default_connection()?
            .query("SELECT name AS value FROM pragma_table_info(?)")
            .bind(table.to_string())
            .select_as::<Name>()
            .await?
            .into_iter()
            .map(|row| row.value)
            .collect();
        for (name, kind) in wanted {
            let name = name.trim_matches('"');
            if have.iter().any(|h| h == name) || !matches!(kind.chars().next(), Some('A'..='Z')) {
                continue;
            }
            let kind = kind.trim_end_matches([',', ')']);
            // Table, column and type all come from TABLES above.
            let alter = format!("ALTER TABLE \"{table}\" ADD COLUMN \"{name}\" {kind}");
            db::default_connection()?
                .query(db::AssertSqlSafe(alter))
                .statement()
                .await?;
        }
    }
    Ok(())
}

#[derive(db::FromRow)]
struct Name {
    value: String,
}

pub async fn create() -> laravel::Result<()> {
    // New databases can give freed space back; an existing one is left as it is.
    statement("PRAGMA auto_vacuum=INCREMENTAL").await?;
    // Readers keep going while the scanner writes.
    statement("PRAGMA journal_mode=WAL").await?;
    let is_table = |sql: &&&str| sql.starts_with("CREATE TABLE");
    for sql in TABLES.iter().filter(is_table) {
        statement(sql).await?;
    }
    add_missing_columns().await?;
    // "Other" was 7000 before Books got that number. Ebooks are 7020, so a plain 7000 is always old.
    statement("UPDATE releases SET category = 8000 WHERE category = 7000").await?;
    for sql in TABLES.iter().filter(|sql| !is_table(sql)) {
        statement(sql).await?;
    }
    for sql in WORD_INDEX {
        statement(sql).await?;
    }
    // Releases from here on are indexed by the triggers; the ones before need the build.
    statement(
        "INSERT OR IGNORE INTO nzbforge_meta (key, value) VALUES ('fts_built_to', '0'), \
         ('fts_build_top', (SELECT CAST(coalesce(max(id), 0) AS TEXT) FROM releases))",
    )
    .await
}

/// Releases indexed per transaction, so the scanner never waits long.
const CHUNK: i64 = 50_000;

/// Index the releases that were there before the word index, a chunk at a time. Search uses LIKE
/// until this is done; a restart continues where it was.
pub async fn build_word_index() -> laravel::Result<()> {
    if number("SELECT count(*) FROM sqlite_master WHERE name IN ('releases_fts', 'nzbforge_meta')")
        .await?
        < 2
    {
        return Ok(());
    }
    let top =
        number("SELECT CAST(value AS INTEGER) FROM nzbforge_meta WHERE key = 'fts_build_top'")
            .await?;
    loop {
        let built =
            number("SELECT CAST(value AS INTEGER) FROM nzbforge_meta WHERE key = 'fts_built_to'")
                .await?;
        if built >= top {
            return Ok(());
        }
        let end = top.min(built + CHUNK);
        db::transaction(async |_| {
            db::default_connection()?
                .query(
                    "INSERT INTO releases_fts(rowid, searchname) \
                     SELECT id, searchname FROM releases WHERE id > ? AND id <= ?",
                )
                .bind(built)
                .bind(end)
                .statement()
                .await?;
            db::table("nzbforge_meta")
                .filter(db::col("key").eq("fts_built_to"))
                .update(db::values! { value: end.to_string() })
                .await?;
            Ok(())
        })
        .await?;
        tracing::info!("search index: {end} of {top} releases");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Keep the file healthy: statistics, the write-ahead log folded back, freed pages given back.
pub async fn optimize(vacuum: bool) -> laravel::Result<()> {
    for sql in [
        "PRAGMA analysis_limit=1000",
        "PRAGMA optimize",
        "PRAGMA wal_checkpoint(TRUNCATE)",
    ] {
        statement(sql).await?;
    }
    let free = number("PRAGMA freelist_count").await?;
    if number("PRAGMA auto_vacuum").await? == 2 && free > 0 {
        statement("PRAGMA incremental_vacuum(262144)").await?;
    } else if vacuum && free * 10 > number("PRAGMA page_count").await? {
        // Needs about as much free disk space as the database takes, and blocks writes.
        statement("PRAGMA auto_vacuum=INCREMENTAL").await?;
        statement("VACUUM").await?;
    }
    Ok(())
}

/// True when the word index exists and covers the releases that were there before it.
pub async fn word_index_ready() -> laravel::Result<bool> {
    if number("SELECT count(*) FROM sqlite_master WHERE name IN ('releases_fts', 'nzbforge_meta')")
        .await?
        < 2
    {
        return Ok(false);
    }
    Ok(number(
        "SELECT CASE WHEN count(*) = 2 AND \
         max(CASE WHEN key = 'fts_built_to' THEN CAST(value AS INTEGER) END) >= \
         max(CASE WHEN key = 'fts_build_top' THEN CAST(value AS INTEGER) END) THEN 1 ELSE 0 END \
         FROM nzbforge_meta WHERE key IN ('fts_built_to', 'fts_build_top')",
    )
    .await?
        == 1)
}
