//! Requests through the real routes.

use app::releases::{imdb_id, terms};
use laravel::Application;
use laravel::db;
use laravel::testing::prelude::*;

fn configured(allowed_ips: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            ("NZBFORGE_API_ALLOWED_IPS", allowed_ips),
        ])
        .with_config(|config, _| {
            // One connection that stays open, or every query would get its own empty database.
            let mut memory = laravel::config::database::ConnectionConfig::new("sqlite::memory:");
            memory.max_connections = 1;
            memory.idle_timeout = None;
            memory.max_lifetime = None;
            config.database.default = "memory".into();
            config.database.add_connection("memory", memory);
        })
        .create()
}

fn open() -> Application {
    configured("")
}

fn restricted() -> Application {
    configured("10.0.0.0/8")
}

async fn seed() -> laravel::Result<()> {
    for sql in [
        "CREATE TABLE users (id INTEGER PRIMARY KEY, username VARCHAR(64), api_key VARCHAR(64), is_admin BOOLEAN)",
        "CREATE TABLE releases (id INTEGER PRIMARY KEY, guid VARCHAR(40), name VARCHAR(512), \
         searchname VARCHAR(512), group_name VARCHAR(255), poster VARCHAR(255), posted DATETIME, size BIGINT, \
         category INTEGER, season INTEGER, episode INTEGER, files INTEGER, grabs INTEGER, files_data JSON, \
         title VARCHAR(512), year INTEGER, imdbid VARCHAR(16), tvdbid INTEGER, tmdbid INTEGER, overview TEXT, \
         poster_url VARCHAR(512), rating FLOAT)",
        "INSERT INTO users VALUES (1, 'admin', 'secret-key', 1)",
        "INSERT INTO releases (id, guid, name, searchname, group_name, poster, posted, size, category, season, \
         episode, files, grabs, files_data, title, tvdbid) VALUES \
         (1, 'movie', 'Some.Movie.2024', 'some movie 2024', 'alt.test', 'p', '2024-01-01 10:00:00.000000', 10, \
          2040, NULL, NULL, 1, 0, '[{\"name\":\"a.rar\",\"total\":1,\"parts\":[[1,\"m1@x\",10]]}]', NULL, NULL), \
         (2, 'ep1', 'Show.S01E01', 'show s01e01', 'alt.test', 'p', '2025-01-01 10:00:00.000000', 20, \
          5040, 1, 1, 1, 0, '[]', 'Show', 42), \
         (3, 'ep2', 'Show.S01E02', 'show s01e02', 'alt.test', 'p', '2025-02-01 10:00:00.000000', 30, \
          5040, 1, 2, 1, 0, '[]', NULL, NULL)",
    ] {
        db::default_connection()?
            .query(db::AssertSqlSafe(sql.to_string()))
            .statement()
            .await?;
    }
    Ok(())
}

#[test]
fn search_text_and_imdb_ids_are_normalised() {
    assert_eq!(terms("The%Matrix_1999  x"), ["the", "matrix", "1999", "x"]);
    assert_eq!(terms(&"a ".repeat(50)).len(), 12);
    assert_eq!(imdb_id("tt12345").as_deref(), Some("tt0012345"));
    assert_eq!(imdb_id("none"), None);
}

#[laravel::test(app = open)]
async fn caps_and_health_need_no_key(app: Application) {
    app.get("/api?t=caps")
        .await
        .assert_ok()
        .assert_see("<caps>");
    app.get("/healthz").await.assert_ok().assert_see("ok");
}

#[laravel::test(app = open)]
async fn a_wrong_or_missing_key_is_refused(app: Application) -> laravel::Result<()> {
    seed().await?;
    for url in ["/api?t=search", "/api?t=search&apikey=wrong"] {
        app.get(url).await.assert_see("Incorrect user credentials");
    }
    Ok(())
}

#[laravel::test(app = open)]
async fn search_filters_by_words_category_and_episode(app: Application) -> laravel::Result<()> {
    seed().await?;
    app.get("/api?t=search&apikey=secret-key")
        .await
        .assert_see("total=\"3\"")
        .assert_see_in_order(&["Show.S01E02", "Show.S01E01", "Some.Movie.2024"]);
    app.get("/api?t=movie&apikey=secret-key&q=movie&cat=2000")
        .await
        .assert_see("total=\"1\"")
        .assert_see("Some.Movie.2024");
    app.get("/api?t=tvsearch&apikey=secret-key&season=1&ep=2")
        .await
        .assert_see("Show.S01E02")
        .assert_dont_see("Show.S01E01");
    app.get("/api?t=search&apikey=secret-key&limit=1&offset=1")
        .await
        .assert_see("total=\"3\"")
        .assert_see("Show.S01E01")
        .assert_dont_see("Show.S01E02");
    Ok(())
}

#[laravel::test(app = open)]
async fn an_id_search_includes_releases_that_share_the_title(
    app: Application,
) -> laravel::Result<()> {
    seed().await?;
    app.get("/api?t=tvsearch&apikey=secret-key&tvdbid=42")
        .await
        .assert_see("total=\"2\"")
        .assert_dont_see("Some.Movie");
    Ok(())
}

#[laravel::test(app = open)]
async fn get_hands_out_the_nzb_and_counts_the_grab(app: Application) -> laravel::Result<()> {
    seed().await?;
    app.get("/api?t=get&apikey=secret-key&id=movie")
        .await
        .assert_ok()
        .assert_header("content-type", "application/x-nzb")
        .assert_see("m1@x</segment>");
    app.get("/api?t=details&apikey=secret-key&id=movie")
        .await
        .assert_see("name=\"grabs\" value=\"1\"");
    app.get("/api?t=get&apikey=secret-key&id=nope")
        .await
        .assert_see("No such item");
    app.get("/api?t=get&apikey=secret-key&id=ep1")
        .await
        .assert_see("NZB not available");
    app.get("/api?t=bogus&apikey=secret-key")
        .await
        .assert_see("No such function");
    Ok(())
}

#[laravel::test(app = restricted)]
async fn the_key_only_works_from_an_allowed_address(app: Application) -> laravel::Result<()> {
    seed().await?;
    app.get("/api?t=search&apikey=secret-key")
        .with_ip([203, 0, 113, 7])
        .await
        .assert_see("not allowed from this IP address");
    app.get("/api?t=watchlist&apikey=secret-key")
        .with_ip([203, 0, 113, 7])
        .await
        .assert_see("not allowed from this IP address");
    app.get("/api?t=search&apikey=secret-key")
        .with_ip([10, 1, 2, 3])
        .await
        .assert_see("total=\"3\"");
    Ok(())
}
