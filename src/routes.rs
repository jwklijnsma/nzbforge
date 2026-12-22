use laravel::prelude::*;

use crate::http::api;

/// No session, cookies or CSRF: the clients authenticate with their API key.
pub fn routes(route: &mut Router) {
    route.get("/api", api::newznab);
    route.get("/healthz", async || "ok");
}
