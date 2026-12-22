//! Browser hardening headers on every response.

use laravel::http::{Next, Request, Response, middleware};

/// The page loads one script and one style sheet from its own origin and talks to its own origin.
/// Posters are images from any site a spotter names; React's style attributes need 'unsafe-inline'.
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' https: http: data:; connect-src 'self'; object-src 'none'; base-uri 'self'; \
    form-action 'self'; frame-ancestors 'none'";

#[middleware]
pub async fn security_headers(request: Request, next: Next) -> Response {
    let path = request.path().to_string();
    // API answers hold API keys (the NZB links): never cached.
    let api = path == "/api" || path.starts_with("/web") || path.starts_with("/auth");
    let response = next.run(request).await;
    let response = response
        .with_header("x-content-type-options", "nosniff")
        .with_header("referrer-policy", "no-referrer")
        .with_header("x-frame-options", "DENY")
        .with_header("cross-origin-opener-policy", "same-origin");
    if api {
        response.with_header("cache-control", "no-store")
    } else if laravel::config().app.debug {
        response // Vite's development server is another origin
    } else {
        response.with_header("content-security-policy", CSP)
    }
}
