//! The web page, its JSON API and the background jobs behind it.

use app::console::admin_key_problem;
use app::downloader::Downloader;
use app::runtime::{Jobs, group_pattern_ok};
use app::schema;
use laravel::Application;
use laravel::db::{self, col};
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn application() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            ("DOWNLOADER", "nzbget"),
            ("DOWNLOADER_URL", "http://downloader.test:6789"),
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

async fn seed() -> laravel::Result<()> {
    schema::create().await?;
    for sql in [
        "INSERT INTO users (username, api_key, is_admin) VALUES ('admin', 'admin-key', 1), ('jan', 'user-key', 0)",
        "INSERT INTO releases (guid, name, searchname, group_name, poster, posted, size, category, files, grabs, \
         files_data, rating, resolution, languages) VALUES \
         ('old', 'Some.Movie.2024.1080p', 'some movie 2024 1080p', 'alt.test', 'p', '2024-01-01 10:00:00.000000', 500, \
          2040, 1, 0, '[{\"name\":\"a.rar\",\"total\":2,\"parts\":[[1,\"m1@x\",10]]}]', NULL, '1080p', 'Dutch'), \
         ('new', 'Show.S01E01', 'show s01e01', 'alt.test', 'p', '2025-01-01 10:00:00.000000', 20, \
          5040, 1, 0, '[]', 8.5, '720p', 'English')",
    ] {
        schema::statement(sql).await?;
    }
    Ok(())
}

async fn get(app: &Application, path: &str, key: &str) -> Value {
    let response = app.get(path).header("x-api-key", key).await;
    response.assert_ok();
    response.json()
}

fn guids(reply: &Value) -> Vec<&str> {
    reply["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["guid"].as_str().unwrap())
        .collect()
}

#[laravel::test(app = application)]
async fn the_page_is_served_with_browser_protection(app: Application) -> laravel::Result<()> {
    app.get("/")
        .await
        .assert_ok()
        .assert_see("data-page")
        .assert_header("x-frame-options", "DENY")
        .assert_header("x-content-type-options", "nosniff");
    Ok(())
}

#[laravel::test(app = application)]
async fn a_key_is_needed_and_admin_pages_need_an_admin(app: Application) -> laravel::Result<()> {
    seed().await?;
    app.get("/web/me").await.assert_status(401);
    app.get("/web/me")
        .header("x-api-key", "wrong")
        .await
        .assert_status(401);
    let me = get(&app, "/web/me", "user-key").await;
    assert_eq!(me["username"], "jan");
    assert_eq!(me["downloader"], "NZBGet");
    for path in ["/web/groups", "/web/maintenance"] {
        app.get(path)
            .header("x-api-key", "user-key")
            .await
            .assert_status(403);
    }
    Ok(())
}

#[laravel::test(app = application)]
async fn search_filters_and_sorts(app: Application) -> laravel::Result<()> {
    seed().await?;
    let all = get(&app, "/web/search", "user-key").await;
    assert_eq!(guids(&all), ["new", "old"]);
    assert_eq!(all["total"], 2);
    for (query, expected) in [
        ("q=movie", vec!["old"]),
        ("cat=5000", vec!["new"]),
        ("resolution=1080p,2160p", vec!["old"]),
        ("lang=dutch", vec!["old"]),
        ("maxage=1", vec![]),
        ("sort=size&order=desc", vec!["old", "new"]),
        // Without a rating: last, in either direction.
        ("sort=rating&order=asc", vec!["new", "old"]),
        ("limit=1&offset=1", vec!["old"]),
    ] {
        let reply = get(&app, &format!("/web/search?{query}"), "user-key").await;
        assert_eq!(guids(&reply), expected, "{query}");
    }
    Ok(())
}

#[laravel::test(app = application)]
async fn categories_and_details(app: Application) -> laravel::Result<()> {
    seed().await?;
    let tree = get(&app, "/web/categories", "user-key").await;
    assert_eq!(tree["total"], 2);
    assert_eq!(tree["categories"][1]["name"], "Movies");
    assert_eq!(tree["categories"][1]["count"], 1);

    let detail = get(&app, "/web/release/old", "user-key").await;
    assert_eq!(detail["category_name"], "Movies > HD");
    assert_eq!(detail["posted"], "2024-01-01T10:00:00Z");
    assert_eq!(
        detail["file_list"],
        json!([{ "name": "a.rar", "parts": 1, "total": 2, "size": 10 }])
    );
    app.get("/web/release/nope")
        .header("x-api-key", "user-key")
        .await
        .assert_status(404);

    let stats = get(&app, "/web/stats", "user-key").await;
    assert_eq!(stats["releases"], 2);
    assert_eq!(stats["newest"], "2025-01-01T10:00:00Z");
    Ok(())
}

#[laravel::test(app = application)]
async fn groups_are_added_switched_and_removed(app: Application) -> laravel::Result<()> {
    seed().await?;
    let admin = ("x-api-key", "admin-key");
    app.post("/web/groups")
        .header(admin.0, admin.1)
        .json(json!({ "name": " Alt.Binaries.Test " }))
        .await
        .assert_ok();
    for bad in [
        json!({ "name": "alt.binaries.test" }),
        json!({ "name": "a b\r\nQUIT" }),
    ] {
        app.post("/web/groups")
            .header(admin.0, admin.1)
            .json(bad)
            .await
            .assert_status(400);
    }
    app.patch("/web/groups/alt.binaries.test")
        .header(admin.0, admin.1)
        .json(json!({ "active": false }))
        .await
        .assert_ok()
        .assert_json(json!({ "active": false }));
    app.delete("/web/groups/alt.binaries.test")
        .header(admin.0, admin.1)
        .await
        .assert_ok();
    let groups = get(&app, "/web/groups", "admin-key").await;
    assert_eq!(groups, json!([]));
    Ok(())
}

#[laravel::test(app = application)]
async fn a_release_is_sent_to_the_downloader(app: Application) -> laravel::Result<()> {
    seed().await?;
    let http = client::fake().with("downloader.test*", json!({ "result": 7 }));

    app.post("/web/release/old/send")
        .header("x-api-key", "user-key")
        .await
        .assert_ok()
        .assert_json(json!({ "ok": true }));

    http.assert_sent_count(1);
    let grabs: Option<i64> = db::table("releases")
        .filter(col("guid").eq("old"))
        .value("grabs")
        .await?;
    assert_eq!(grabs, Some(1));
    Ok(())
}

#[laravel::test(app = application)]
async fn a_refusal_of_the_downloader_is_reported(app: Application) -> laravel::Result<()> {
    seed().await?;
    let _http = client::fake().with("downloader.test*", json!({ "result": 0 }));

    app.post("/web/release/old/send")
        .header("x-api-key", "user-key")
        .await
        .assert_status(502)
        .assert_see("NZBGet refused the NZB");
    Ok(())
}

#[test]
fn downloader_categories_follow_the_setting() {
    let mut downloader = Downloader {
        kind: Some("sabnzbd".into()),
        url: Some("http://x".into()),
        user: None,
        password: None,
        apikey: None,
        categories: None,
        priority: None,
    };
    assert_eq!(downloader.category_for(2040), "movies");
    downloader.categories = Some("2000=Films,2040=HD".into());
    assert_eq!(downloader.category_for(2040), "HD");
    assert_eq!(downloader.category_for(2030), "Films");
    assert_eq!(downloader.category_for(5000), "");
}

#[test]
fn weak_admin_keys_and_wild_patterns_are_refused() {
    assert!(admin_key_problem("short").is_some());
    assert!(admin_key_problem("change-me-please").is_some());
    assert!(admin_key_problem("0123456789abcdef").is_none());
    assert!(group_pattern_ok("alt.binaries.*"));
    assert!(!group_pattern_ok("alt.* QUIT"));
}

#[test]
fn status_has_what_the_page_reads() {
    let status = Jobs::default().status();
    assert_eq!(status["scanner"]["state"], "idle");
    assert_eq!(status["import"]["state"], "idle");
    assert_eq!(status["scanner"]["queued"], json!([]));
}

#[laravel::test(app = application)]
async fn a_user_follows_searches_and_reads_them_as_a_feed(app: Application) -> laravel::Result<()> {
    seed().await?;
    let add = async |key: &str, body: Value| {
        app.post("/web/watchlist")
            .header("x-api-key", key)
            .json(&body)
            .await
    };
    // Nothing followed: an empty feed, not every release.
    let feed = async |key: &str| {
        app.get(&format!("/api?t=watchlist&apikey={key}"))
            .await
            .text()
    };
    assert!(feed("user-key").await.contains("total=\"0\""));

    add("user-key", json!({ "q": "show" })).await.assert_ok();
    add("user-key", json!({ "q": "Show" }))
        .await
        .assert_status(409);
    add("user-key", json!({ "q": "movie", "cat": 5000 }))
        .await
        .assert_ok();
    for bad in [
        json!({}),
        json!({ "q": " -- " }),
        json!({ "q": "x", "cat": "2000" }),
    ] {
        add("user-key", bad).await.assert_status(400);
    }

    let list = get(&app, "/web/watchlist", "user-key").await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(list[0]["q"], "movie");
    assert_eq!(list[0]["category_name"], "TV");
    // The movie is not a TV release, so only the show is in the feed.
    let xml = feed("user-key").await;
    assert!(xml.contains("total=\"1\"") && xml.contains("Show.S01E01"));
    assert!(!xml.contains("Some.Movie"));

    // Another user sees and removes nothing of it.
    let id = list[1]["id"].as_i64().unwrap();
    assert_eq!(get(&app, "/web/watchlist", "admin-key").await, json!([]));
    let remove = async |key: &str| {
        app.delete(&format!("/web/watchlist/{id}"))
            .header("x-api-key", key)
            .await
    };
    remove("admin-key").await.assert_status(404);
    remove("user-key").await.assert_ok();
    assert!(feed("user-key").await.contains("total=\"0\""));
    app.get("/web/watchlist").await.assert_status(401);
    Ok(())
}

#[laravel::test(app = application)]
async fn a_watchlist_takes_odd_searches_and_has_an_end(app: Application) -> laravel::Result<()> {
    seed().await?;
    let add = async |q: String| {
        app.post("/web/watchlist")
            .header("x-api-key", "user-key")
            .json(json!({ "q": q }))
            .await
    };
    // Syntax of the word index and of XML is only text here.
    for q in [
        "show\" OR \"movie",
        "show* NEAR(",
        "<show> & 'x'",
        "Zażółć é",
    ] {
        add(q.to_string()).await.assert_ok();
    }
    app.get("/api?t=watchlist&apikey=user-key")
        .await
        .assert_ok()
        .assert_see("total=\"0\"");
    add("x".repeat(201)).await.assert_status(400);
    for number in 4..100 {
        add(format!("title {number}")).await.assert_ok();
    }
    add("one too many".into()).await.assert_status(400);
    // The largest feed there can be still answers, and only with what matches.
    app.delete("/web/watchlist/1")
        .header("x-api-key", "user-key")
        .await
        .assert_ok();
    add("show".into()).await.assert_ok();
    app.get("/api?t=watchlist&apikey=user-key")
        .await
        .assert_see("total=\"1\"")
        .assert_see("Show.S01E01");
    Ok(())
}

#[laravel::test(app = application)]
async fn a_feed_is_paged_newest_first_and_names_a_release_once(
    app: Application,
) -> laravel::Result<()> {
    seed().await?;
    // Both searches find the show.
    for q in ["show", "s01e01", "some movie"] {
        app.post("/web/watchlist")
            .header("x-api-key", "admin-key")
            .json(json!({ "q": q }))
            .await
            .assert_ok();
    }
    app.get("/api?t=watchlist&apikey=admin-key")
        .await
        .assert_see("total=\"2\"")
        .assert_see_in_order(&["Show.S01E01", "Some.Movie.2024.1080p"]);
    app.get("/api?t=watchlist&apikey=admin-key&limit=1&offset=1")
        .await
        .assert_see("total=\"2\"")
        .assert_see("Some.Movie.2024.1080p")
        .assert_dont_see("Show.S01E01");
    app.get("/api?t=watchlist&apikey=wrong")
        .await
        .assert_see("Incorrect user credentials");
    Ok(())
}
