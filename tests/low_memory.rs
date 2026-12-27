//! The low-memory mode. One test on its own in this file, because it changes the environment.

use app::runtime::{self, env, low_memory};
use laravel::db;

fn set(name: &str, value: &str) {
    // SAFETY: this test binary has one test, and nothing reads the environment next to it here.
    unsafe { std::env::set_var(name, value) }
}

async fn pragma(sql: &'static str) -> laravel::Result<Option<i64>> {
    db::default_connection()?.query(sql).scalar().await
}

/// An application on a new database file, with the settings the server would use.
fn application(name: &str) -> laravel::Application {
    let file = std::env::temp_dir().join(format!("nzbforge-{}-{name}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite".to_string()),
            ("DATABASE_URL", format!("sqlite:///{}", file.display())),
        ])
        .create()
}

#[laravel::test(app = low)]
async fn low_memory_lowers_what_is_not_set() -> laravel::Result<()> {
    assert!(low_memory());
    assert_eq!(runtime::connections(), 2);
    assert_eq!(runtime::settings().batch, 2000);
    assert_eq!(pragma("PRAGMA cache_size").await?, Some(-4096));
    // 1: sorting goes to a file.
    assert_eq!(pragma("PRAGMA temp_store").await?, Some(1));

    // What is set wins, and an empty value counts as not set.
    set("NNTP_CONNECTIONS", "5");
    set("SCAN_BATCH", "");
    assert_eq!(runtime::connections(), 5);
    assert_eq!(runtime::settings().batch, 2000);

    // Next to a profile: each fills in its own settings.
    set("PROFILE", "spotnet");
    assert_eq!(env("SPOTNET").as_deref(), Some("1"));
    assert_eq!(env("ENRICH_WORKERS").as_deref(), Some("2"));

    set("LOW_MEMORY", "0");
    assert!(!low_memory());
    assert_eq!(runtime::settings().batch, 10_000);
    assert_eq!(env("ENRICH_WORKERS"), None);
    Ok(())
}

fn low() -> laravel::Application {
    set("LOW_MEMORY", "1");
    application("low")
}
