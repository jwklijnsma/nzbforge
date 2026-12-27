use std::sync::Mutex;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Source};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::inertia;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::cleanup;
use crate::http::headers::security_headers;
use crate::runtime::{self, Jobs};

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_routing(|routing, _| {
            routing.web(crate::routes::pages);
            routing.routes(crate::routes::routes);
        })
        .with_config(|config, _| database(config))
        .with_services(|app| {
            app.instance(Jobs::default());
            app.instance(Due::default());
        })
        .with_middleware(|middleware, _| {
            middleware.append(security_headers);
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
            // A reverse proxy on the same machine tells the address people use.
            let proxies =
                std::env::var("FORWARDED_ALLOW_IPS").unwrap_or_else(|_| "127.0.0.1,::1".into());
            if let Err(error) = middleware.try_trust_proxies(trusted_hosts(&proxies)) {
                tracing::warn!("trusting no proxies: {error}");
            }
            // Without this, production answers only the host in APP_URL, while Prowlarr may use a
            // name or an address. NZBFORGE_TRUSTED_HOSTS lists the others.
            let hosts = trusted_hosts(&std::env::var("NZBFORGE_TRUSTED_HOSTS").unwrap_or_default());
            if !hosts.is_empty() {
                middleware.trust_hosts(hosts);
            } else if std::env::var_os("APP_URL").is_none() {
                // With no address configured at all, every name the server is reached by is fine.
                middleware.trust_hosts(["*"]);
            }
        })
        // The scanner and the daily cleanup run inside the web server.
        .with_ticks(|ticks, _| {
            ticks
                .every(1.second(), async |jobs: Inject<Jobs>| jobs.tick().await)
                .name("scanner")
                .immediately()
                .when(|host| host.is_server());
            ticks
                .every(60.seconds(), crate::schema::build_word_index)
                .name("search-index")
                .immediately()
                .when(|host| host.is_server());
            ticks
                .every(60.seconds(), maintenance_tick)
                .name("maintenance")
                .when(|host| host.is_server());
        })
}

/// The SQLite settings, and database addresses as the earlier Python version wrote them.
fn database(config: &mut laravel::config::Config) {
    let name = config.database.default.clone();
    let Some(connection) = config.database.connections.get_mut(&name) else {
        return;
    };
    let Source::Url(url) = &mut connection.source else {
        return;
    };
    if !url.starts_with("sqlite:") {
        return;
    }
    *url = sqlite_url(url);
    // The cache is per connection. The system keeps the file in memory too, while there is room.
    let cache = runtime::env_or("DB_CACHE_MB", 32_u32).clamp(1, 4096) * 1024;
    let sorting = if runtime::low_memory() {
        "PRAGMA temp_store=FILE"
    } else {
        "PRAGMA temp_store=MEMORY"
    };
    for sql in [
        // The scanner and the web requests share the file.
        "PRAGMA busy_timeout=30000",
        "PRAGMA synchronous=NORMAL",
        sorting,
        "PRAGMA journal_size_limit=536870912",
    ] {
        initialize(connection, sql);
    }
    // `cache` is a number.
    initialize(
        connection,
        db::AssertSqlSafe(format!("PRAGMA cache_size=-{cache}")),
    );
    if runtime::low_memory() {
        connection.max_connections = runtime::env_or("DB_MAX_CONNECTIONS", 3);
    }
}

fn initialize(connection: &mut ConnectionConfig, sql: impl db::SqlSafeStr) {
    *connection =
        std::mem::replace(connection, ConnectionConfig::new("sqlite::memory:")).initialize(sql);
}

/// `sqlite:///file` is relative to the working directory, as SQLAlchemy reads it, and a file that
/// does not exist yet is created.
pub fn sqlite_url(url: &str) -> String {
    if url.contains(":memory:") || url.contains('?') {
        return url.to_string();
    }
    let path = url.trim_start_matches("sqlite:");
    let path = path.strip_prefix("///").unwrap_or(path);
    format!("sqlite:{path}?mode=rwc")
}

/// Runs the cleanup once a day at MAINTENANCE_AT (server time; empty turns it off).
async fn maintenance_tick(due: Inject<Due>) -> laravel::Result<()> {
    let at = std::env::var("MAINTENANCE_AT").unwrap_or_else(|_| "04:30".into());
    let next = cleanup::next_run(&at);
    let mut planned = due
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if planned.is_some_and(|time| Timestamp::now() >= time) {
        runtime::clean().await?;
        planned = None;
    }
    *due.0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = planned.or(next);
    Ok(())
}

#[derive(Default)]
struct Due(Mutex<Option<Timestamp>>);

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {}

/// The entries of a comma separated list of host names and addresses.
pub fn trusted_hosts(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(str::to_string)
        .collect()
}
