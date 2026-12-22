use laravel::Application;
use laravel::foundation::ApplicationBuilder;

pub fn configure() -> ApplicationBuilder {
    let app = Application::configure().with_routing(|routing, _| {
        routing.routes(crate::routes::routes);
    });
    // Without this, production answers only the host in APP_URL, while Prowlarr may use a name or an
    // address. NZBFORGE_TRUSTED_HOSTS lists the others.
    let hosts = trusted_hosts(&std::env::var("NZBFORGE_TRUSTED_HOSTS").unwrap_or_default());
    if hosts.is_empty() {
        return app;
    }
    app.with_middleware(move |middleware, _| {
        middleware.trust_hosts(hosts.clone());
    })
}

/// The entries of a comma separated list of host names and addresses.
pub fn trusted_hosts(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(str::to_string)
        .collect()
}
