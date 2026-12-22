//! The SQLite tables, the same as the Python models create them, so both can use one database.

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
];

/// The word index of `backend/app/fts.py`. A database that already has releases but no index is left
/// alone: building it there takes the chunked background build of the Python application.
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

pub async fn create() -> laravel::Result<()> {
    // Readers keep going while the scanner writes.
    statement("PRAGMA journal_mode=WAL").await?;
    for sql in TABLES {
        statement(sql).await?;
    }
    let indexed =
        number("SELECT count(*) FROM sqlite_master WHERE name = 'releases_fts'").await? > 0;
    if indexed || number("SELECT count(*) FROM releases").await? == 0 {
        for sql in WORD_INDEX {
            statement(sql).await?;
        }
        statement(
            "INSERT OR IGNORE INTO nzbforge_meta (key, value) VALUES ('fts_built_to', '0'), ('fts_build_top', '0')",
        )
        .await?;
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
