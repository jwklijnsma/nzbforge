use laravel::config::Section;

/// The same variables the Python application reads.
#[derive(Clone, Section)]
pub struct Api {
    /// Addresses and networks that may use an API key; empty allows every address.
    #[env("NZBFORGE_API_ALLOWED_IPS")]
    pub allowed_ips: Option<String>,

    /// Set behind a reverse proxy: take the client address from X-Forwarded-For.
    #[env("NZBFORGE_API_TRUST_PROXY")]
    pub trust_proxy: Option<String>,
}
