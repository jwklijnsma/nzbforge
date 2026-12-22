//! Lookups against faked sites, and NFO decoding.

use app::metadata::{self, Settings, clean, nfo_text, yenc_decode};
use app::schema;
use laravel::Application;
use laravel::db::{self, col};
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::json;

fn application() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .with_config(|config, _| {
            let mut memory = laravel::config::database::ConnectionConfig::new("sqlite::memory:");
            memory.max_connections = 1;
            memory.idle_timeout = None;
            memory.max_lifetime = None;
            config.database.default = "memory".into();
            config.database.add_connection("memory", memory);
        })
        .create()
}

fn settings() -> Settings {
    Settings {
        tmdb_key: None,
        per_pass: 100,
        workers: 4,
        cinemeta: Some("https://cinemeta.test".into()),
    }
}

#[test]
fn text_from_sites_and_posts() {
    assert_eq!(
        clean("<p>A &amp; B &#39;c&#x27;</p>\n  <b>d</b>"),
        "A & B 'c' d"
    );
    // "Hi" plus an escaped byte, between the yEnc lines.
    let lines: Vec<Vec<u8>> = [
        b"=ybegin line=128 size=3 name=a.nfo".to_vec(),
        vec![b'H' + 42, b'i' + 42, b'=', b'@'],
        b"=yend size=3".to_vec(),
    ]
    .into();
    assert_eq!(yenc_decode(&lines), [b'H', b'i', b'@'.wrapping_sub(106)]);
    assert_eq!(nfo_text("héllo".as_bytes()), "héllo");
    assert_eq!(nfo_text(&[0xC9, 0xCD, 0x00, 0xBB]), "╔═╗");
}

#[derive(db::FromRow)]
struct Row {
    meta_title: Option<String>,
    overview: Option<String>,
    poster_url: Option<String>,
    imdbid: Option<String>,
    genres: Option<String>,
    enriched_at: Option<String>,
}

async fn row(guid: &str) -> laravel::Result<Row> {
    Ok(db::table("releases")
        .filter(col("guid").eq(guid.to_string()))
        .first()
        .await?
        .unwrap())
}

#[laravel::test(app = application)]
async fn shows_and_films_are_looked_up(_app: Application) -> laravel::Result<()> {
    schema::create().await?;
    for (guid, title, category) in [("tv", "Some Show", 5040), ("film", "Some Film", 2040)] {
        db::table("releases")
            .insert(db::values! {
                guid: guid, name: title, searchname: title, group_name: "g", poster: "p",
                posted: "2026-01-01 00:00:00.000000", size: 1, category: category, files: 1,
                grabs: 0, files_data: "[]", title: title,
            })
            .await?;
    }
    let http = client::fake()
        .with(
            "api.tvmaze.com/*",
            json!({
                "name": "Some Show", "premiered": "2020-01-01", "summary": "<p>Good.</p>",
                "image": { "medium": "javascript:alert(1)" }, "externals": { "imdb": "tt1" },
                "genres": ["Drama"],
            }),
        )
        .with(
            "cinemeta.test/catalog/*",
            json!({ "metas": [{ "id": "tt2", "name": "Some Film", "releaseInfo": "2024" }] }),
        )
        .with(
            "cinemeta.test/meta/*",
            json!({ "meta": { "name": "Some Film", "description": "A film.", "poster": "https://img/p.jpg" } }),
        );

    assert_eq!(metadata::enrich_pending(&settings()).await?, 2);

    let show = row("tv").await?;
    assert_eq!(show.overview.as_deref(), Some("Good."));
    assert_eq!(show.genres.as_deref(), Some("Drama"));
    assert_eq!(show.imdbid.as_deref(), Some("tt1"));
    // Only http(s) addresses end up in the page.
    assert_eq!(show.poster_url, None);
    let film = row("film").await?;
    assert_eq!(film.meta_title.as_deref(), Some("Some Film"));
    assert_eq!(film.poster_url.as_deref(), Some("https://img/p.jpg"));
    assert_eq!(film.genres.as_deref(), Some(""));
    assert!(film.enriched_at.is_some());
    http.assert_sent_count(3);
    // Done releases are not asked about again.
    assert_eq!(metadata::enrich_pending(&settings()).await?, 0);
    http.assert_sent_count(3);
    Ok(())
}
