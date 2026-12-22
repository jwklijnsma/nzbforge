//! The admin commands of `backend/app/cli.py`, and the header scanner.

use std::time::Duration;

use laravel::console::{Console, command};
use laravel::db::{self, col, values};

use crate::scanner::{self, Group, Limits, Settings};
use crate::{schema, usenet::nntp};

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

async fn pass(console: &mut Console) -> laravel::Result<bool> {
    let Some(host) = env("NNTP_HOST") else {
        console.error("NNTP_HOST is not set.");
        return Ok(false);
    };
    let tls = env("NNTP_SSL").is_none_or(|v| v == "1");
    let settings = Settings {
        batch: env_or("SCAN_BATCH", 10_000),
        initial_articles: env_or("INITIAL_ARTICLES", 200_000),
        limits: Limits {
            min_completion: env_or("MIN_COMPLETION", 0.90),
            expire_days: env_or("EXPIRE_DAYS", 3),
        },
    };
    let groups: Vec<Group> = db::table("groups")
        .filter(col("active").eq(true))
        .get()
        .await?;
    let mut failed = false;
    for group in groups {
        // One connection per group: a failed group can't leave the next one a half-read reply.
        let result = async {
            let mut client = nntp::connect(&host, env_or("NNTP_PORT", 563), tls).await?;
            let user = env("NNTP_USER").unwrap_or_default();
            client
                .login(&user, &env("NNTP_PASS").unwrap_or_default())
                .await?;
            let counts = scanner::pull(&mut client, &group, &settings).await?;
            client.quit().await;
            Ok::<_, laravel::Error>(counts)
        }
        .await;
        match result {
            Ok((headers, made)) => {
                console.info(format!(
                    "{}: {headers} headers, {made} releases",
                    group.name
                ));
            }
            Err(error) => {
                failed = true;
                console.error(format!("{}: {error}", group.name));
            }
        }
    }
    Ok(!failed)
}

/// Pull new headers of every active group.
#[command("scan")]
pub async fn scan(
    /// Keep running, one pass every SCAN_INTERVAL seconds.
    #[arg(long)]
    forever: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    loop {
        let ok = pass(console).await?;
        if !forever {
            return Ok(u8::from(!ok));
        }
        tokio::time::sleep(Duration::from_secs(env_or("SCAN_INTERVAL", 300))).await;
    }
}
