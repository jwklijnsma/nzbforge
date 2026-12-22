use std::sync::Mutex;

use laravel::Application;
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
        .with_services(|app| {
            app.instance(Jobs::default());
            app.instance(Due::default());
        })
        .with_middleware(|middleware, _| {
            middleware.append(security_headers);
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
            // Without this, production answers only the host in APP_URL, while Prowlarr may use a
            // name or an address. NZBFORGE_TRUSTED_HOSTS lists the others.
            let hosts = trusted_hosts(&std::env::var("NZBFORGE_TRUSTED_HOSTS").unwrap_or_default());
            if !hosts.is_empty() {
                middleware.trust_hosts(hosts);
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
                .every(60.seconds(), maintenance_tick)
                .name("maintenance")
                .when(|host| host.is_server());
        })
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
