//! The admin commands of `backend/app/cli.py`, and the header scanner.

use std::sync::Arc;
use std::time::Duration;

use laravel::console::{Console, command};
use laravel::db::{self, col, values};

use crate::cleanup::{self, Filters};
use crate::scanner::{self, Group, Limits, Settings};
use crate::schema;
use crate::usenet::nntp::{self, Connector, Pool};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    env(name).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Group names go into NNTP commands: letters, digits and the punctuation real group names use.
pub fn group_name_ok(name: &str) -> bool {
    name.len() <= 255
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".+_-".contains(c))
}

fn new_key() -> laravel::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Create the tables and the search index when they are missing.
#[command("db:init")]
pub async fn init(console: &mut Console) -> laravel::Result<()> {
    schema::create().await?;
    console.success("The tables are there.");
    Ok(())
}

/// Add a newsgroup to pull.
#[command("add-group")]
pub async fn add_group(name: String, console: &mut Console) -> laravel::Result<u8> {
    let name = name.to_lowercase();
    if !group_name_ok(&name) {
        console.error("Not a valid group name (letters, digits and . + _ - only).");
        return Ok(1);
    }
    db::table("groups")
        .insert(values! { name: name.clone(), last_article: 0, active: true })
        .await?;
    console.success(format!("Added {name}."));
    Ok(0)
}

/// Create a user and print its API key.
#[command("create-user")]
pub async fn create_user(
    name: String,
    #[arg(long)] admin: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let key = new_key()?;
    db::table("users")
        .insert(values! { username: name.clone(), api_key: key.clone(), is_admin: admin })
        .await?;
    console.info(format!("{name} API key: {key}"));
    Ok(())
}

/// Give a user a new API key; the old one stops working at once.
#[command("rotate-key")]
pub async fn rotate_key(name: String, console: &mut Console) -> laravel::Result<u8> {
    let key = new_key()?;
    let changed = db::table("users")
        .filter(col("username").eq(name.clone()))
        .update(values! { api_key: key.clone() })
        .await?;
    if changed == 0 {
        console.error(format!("No such user: {name}"));
        return Ok(1);
    }
    console.info(format!("{name} new API key: {key}"));
    Ok(0)
}

/// List the groups and users.
#[command("list")]
pub async fn list(console: &mut Console) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct User {
        username: String,
        is_admin: bool,
    }
    let groups: Vec<Group> = db::table("groups").get().await?;
    for group in groups {
        console.info(format!("group {} {}", group.name, group.last_article));
    }
    let users: Vec<User> = db::table("users").get().await?;
    for user in users {
        let role = if user.is_admin { " (admin)" } else { "" };
        console.info(format!("user {}{role}", user.username));
    }
    Ok(())
}

fn flag(name: &str, default: bool) -> bool {
    env(name).map_or(default, |v| {
        ["1", "true", "yes", "on"].contains(&v.trim().to_lowercase().as_str())
    })
}

fn filters() -> Filters {
    Filters {
        adult: flag("IMPORT_ADULT", true),
        skip_obfuscated: flag("SKIP_OBFUSCATED", false),
        retention_days: env_or("RETENTION_DAYS", 0),
    }
}

fn settings() -> Settings {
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
        },
        filters: filters(),
    }
}

fn connector(host: String) -> Connector {
    let port = env_or("NNTP_PORT", 563);
    let tls = env("NNTP_SSL").is_none_or(|v| v == "1");
    let user = env("NNTP_USER").unwrap_or_default();
    let password = env("NNTP_PASS").unwrap_or_default();
    let compress = flag("NNTP_COMPRESS", true);
    Arc::new(move || {
        let (host, user, password) = (host.clone(), user.clone(), password.clone());
        Box::pin(async move {
            let mut client = nntp::connect(&host, port, tls).await?;
            client.login(&user, &password).await?;
            if compress {
                client.compress().await?;
            }
            Ok(client)
        })
    })
}

async fn pass(console: &mut Console) -> laravel::Result<bool> {
    let Some(host) = env("NNTP_HOST") else {
        console.error("NNTP_HOST is not set.");
        return Ok(false);
    };
    let settings = settings();
    let groups: Vec<Group> = db::table("groups")
        .filter(col("active").eq(true))
        .order_by(col("name").asc())
        .get()
        .await?;
    let mut pool = Pool::open(connector(host), env_or("NNTP_CONNECTIONS", 8).max(1)).await?;
    let mut failed = false;
    for group in groups {
        match scanner::pull(&mut pool, &group, &settings).await {
            Ok((headers, made)) => {
                console.info(format!(
                    "{}: {headers} headers, {made} releases",
                    group.name
                ));
            }
            Err(error) => {
                failed = true;
                console.error(format!("{}: {error}", group.name));
                let message: String = error.to_string().chars().take(255).collect();
                db::table("groups")
                    .filter(col("id").eq(group.id))
                    .update(values! { last_error: message })
                    .await?;
            }
        }
    }
    pool.close().await;
    Ok(!failed)
}

async fn clean(console: &mut Console) -> laravel::Result<()> {
    let removed = cleanup::run(&filters()).await?;
    console.info(format!(
        "cleanup: {} past retention, {} random names, {} adult",
        removed.retention, removed.obfuscated, removed.adult
    ));
    Ok(())
}

/// Apply retention and the release filters to what is already there, and tidy the database.
#[command("cleanup")]
pub async fn cleanup_now(console: &mut Console) -> laravel::Result<()> {
    clean(console).await
}

/// Pull new headers of every active group.
#[command("scan")]
pub async fn scan(
    /// Keep running: a pass every SCAN_INTERVAL seconds and the cleanup daily at MAINTENANCE_AT.
    #[arg(long)]
    forever: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let maintenance = std::env::var("MAINTENANCE_AT").unwrap_or_else(|_| "04:30".into());
    let mut due = cleanup::next_run(&maintenance);
    loop {
        if !forever {
            return Ok(u8::from(!pass(console).await?));
        }
        // A provider that is down for a while must not end the scanner.
        if let Err(error) = pass(console).await {
            console.error(format!("scan: {error}"));
        }
        if due.is_some_and(|due| laravel::time::Timestamp::now() >= due) {
            if let Err(error) = clean(console).await {
                console.error(format!("cleanup: {error}"));
            }
            due = cleanup::next_run(&maintenance);
        }
        tokio::time::sleep(Duration::from_secs(env_or("SCAN_INTERVAL", 300))).await;
    }
}
