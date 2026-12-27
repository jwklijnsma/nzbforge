//! The admin commands, the header scanner and the health check.

use std::time::Duration;

use laravel::console::{Console, command};
use laravel::db::{self, col, values};
use laravel::http::client;

use crate::cleanup;
use crate::maintenance;
use crate::runtime::{self, Jobs, group_name_ok};
use crate::scanner::Group;
use crate::schema;

fn new_key() -> laravel::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Create the tables and the search index when they are missing.
#[command("db:init")]
pub async fn init(console: &mut Console) -> laravel::Result<u8> {
    schema::create().await?;
    console.success("The tables are there.");
    if runtime::low_memory() {
        console.info("Low-memory mode is on (LOW_MEMORY=0 switches it off).");
    }
    if db::table("users").count().await? == 0 {
        let chosen = runtime::env("ADMIN_KEY")
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        if let Some(problem) = chosen.as_deref().and_then(admin_key_problem) {
            console.error(format!(
                "ADMIN_KEY {problem}. Set a long random value (openssl rand -hex 16) or remove it."
            ));
            return Ok(1);
        }
        let generated = chosen.is_none();
        let key = match chosen {
            Some(key) => key,
            None => new_key()?,
        };
        db::table("users")
            .insert(values! { username: "admin", api_key: key.clone(), is_admin: true })
            .await?;
        // A generated key is shown once, here; one you chose is never written out.
        if generated {
            console.info(format!("Created the admin user, API key: {key}"));
        } else {
            console.info("Created the admin user with the API key from ADMIN_KEY.");
        }
    }
    maintenance::tag_pending(5000).await?;
    Ok(0)
}

/// Why ADMIN_KEY can't be the first admin's API key.
pub fn admin_key_problem(key: &str) -> Option<&'static str> {
    let lower = key.to_lowercase();
    if key.len() < 12 {
        Some("is shorter than 12 characters")
    } else if ["change-me", "changeme", "replace-me", "your-key", "example"]
        .iter()
        .any(|placeholder| lower.starts_with(placeholder))
    {
        Some("is still the placeholder from the example file")
    } else {
        None
    }
}

/// Add the provider's groups that match a pattern ("popular": the usual ones).
#[command("import-groups")]
pub async fn import_groups(
    pattern: String,
    /// Skip groups with fewer articles than this.
    #[arg(long, default_value_t = 1)]
    min_articles: u64,
    /// Switch off every group that is not matched.
    #[arg(long)]
    only: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    if !runtime::group_pattern_ok(&pattern) {
        console.error("Not a valid group pattern.");
        return Ok(1);
    }
    let Some(connector) = runtime::connector() else {
        console.error("NNTP_HOST is not set.");
        return Ok(1);
    };
    let (added, matched) = runtime::import_groups(&connector, &pattern, min_articles, only).await?;
    console.info(format!("{matched} groups match, {added} new"));
    Ok(0)
}

/// Run the current parser over the releases that are already there.
#[command("reindex")]
pub async fn reindex(
    /// Only releases posted since this day (YYYY-MM-DD).
    #[arg(long)]
    since: Option<String>,
    /// Only this category, e.g. 2000.
    #[arg(long)]
    category: Option<i64>,
    console: &mut Console,
) -> laravel::Result<()> {
    let (seen, changed) = maintenance::reindex(since, category).await?;
    console.info(format!("{seen} releases, {changed} changed"));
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

async fn pass(console: &mut Console) -> laravel::Result<bool> {
    let Some(connector) = runtime::connector() else {
        console.error("NNTP_HOST is not set.");
        return Ok(false);
    };
    let summary = runtime::pass(
        connector,
        runtime::settings(),
        runtime::connections(),
        None,
        &Jobs::default(),
    )
    .await?;
    console.info(format!(
        "{} groups: {} headers, {} releases",
        summary.groups, summary.headers, summary.releases
    ));
    for error in &summary.errors {
        console.error(error.clone());
    }
    Ok(summary.errors.is_empty())
}

async fn clean(console: &mut Console) -> laravel::Result<()> {
    let removed = runtime::clean().await?;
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
        tokio::time::sleep(Duration::from_secs(runtime::scan_interval())).await;
    }
}

/// Ask the running server whether it answers: the container's health check.
#[command("health")]
pub async fn health(console: &mut Console) -> laravel::Result<u8> {
    let port = runtime::env("PORT").unwrap_or_else(|| "8000".into());
    let timeout = runtime::env("HEALTH_TIMEOUT")
        .and_then(|t| t.parse().ok())
        .unwrap_or(25);
    let mut request = client::get(format!("http://127.0.0.1:{port}/healthz"))
        .timeout(Duration::from_secs(timeout));
    // In production the server only answers for the names it knows.
    let configured = runtime::env("APP_URL").and_then(|url| client::reqwest::Url::parse(&url).ok());
    if let Some(host) = configured.as_ref().and_then(|url| url.host_str()) {
        request = request.header("Host", host);
    }
    match request.await {
        Ok(response) if response.successful() => Ok(0),
        Ok(response) => {
            console.error(format!("unhealthy: HTTP {}", response.status().as_u16()));
            Ok(1)
        }
        Err(error) => {
            console.error(format!("unhealthy: {error}"));
            Ok(1)
        }
    }
}
