use laravel::inertia;
use laravel::prelude::*;

use crate::http::{api, web};
use crate::sso;

/// The web page: one Inertia page, everything else happens in React.
pub fn pages(route: &mut Router) {
    route.get("/", async || inertia::render("App", ()));
}

/// No session, cookies or CSRF: the clients authenticate with their API key.
pub fn routes(route: &mut Router) {
    route.get("/api", api::newznab);
    route.get("/healthz", async || "ok");

    // The JSON API of the web page.
    route.get("/web/me", web::me);
    route.get("/web/search", web::search);
    route.get("/web/watchlist", web::watchlist);
    route.post("/web/watchlist", web::add_watch);
    route.delete("/web/watchlist/{id}", web::delete_watch);
    route.get("/web/categories", web::categories);
    route.get("/web/release/{guid}", web::show);
    route.post("/web/release/{guid}/send", web::send);
    route.get("/web/stats", web::stats);
    route.get("/web/groups", web::groups);
    route.post("/web/groups", web::add_group);
    route.post("/web/groups/import", web::import_groups);
    route.patch("/web/groups/{name}", web::set_group);
    route.delete("/web/groups/{name}", web::delete_group);
    route.post("/web/pull", web::pull);
    route.get("/web/jobs", web::job_status);
    route.get("/web/maintenance", web::maintenance_status);
    route.post("/web/maintenance/reindex", web::reindex);
    route.post("/web/maintenance/cleanup", web::cleanup);
    route.get("/web/spotnet", web::spotnet_status);

    // Single sign-on (optional).
    route.get("/web/sso", sso::info);
    route.get("/web/sso-key", sso::key);
    route.get("/auth/login", sso::login);
    route.get("/auth/callback", sso::callback);
    route.get("/auth/logout", sso::logout);
}
