//! Send an NZB to NZBGet or SABnzbd.

use laravel::config::Section;
use laravel::http::client;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::usenet::nzb;

/// The same variables the Python application reads.
#[derive(Clone, Section)]
pub struct Downloader {
    /// nzbget or sabnzbd.
    #[env("DOWNLOADER")]
    pub kind: Option<String>,
    #[env("DOWNLOADER_URL")]
    pub url: Option<String>,
    #[env("DOWNLOADER_USER")]
    pub user: Option<String>,
    #[env("DOWNLOADER_PASS")]
    pub password: Option<String>,
    #[env("DOWNLOADER_APIKEY")]
    pub apikey: Option<String>,
    /// "2000=Movies,5000=Series": Newznab category to downloader category.
    #[env("DOWNLOADER_CATEGORIES")]
    pub categories: Option<String>,
    /// low, normal, high, veryhigh or force.
    #[env("DOWNLOADER_PRIORITY")]
    pub priority: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Nzbget,
    Sabnzbd,
}

impl Downloader {
    fn kind(&self) -> Option<Kind> {
        self.url.as_deref().filter(|url| !url.is_empty())?;
        match self.kind.as_deref()?.trim().to_lowercase().as_str() {
            "nzbget" => Some(Kind::Nzbget),
            "sabnzbd" => Some(Kind::Sabnzbd),
            _ => None,
        }
    }

    /// What the web page calls it; None when none is set up.
    pub fn name(&self) -> Option<&'static str> {
        self.kind().map(|kind| match kind {
            Kind::Nzbget => "NZBGet",
            Kind::Sabnzbd => "SABnzbd",
        })
    }

    pub fn category_for(&self, category: i64) -> String {
        let parent = category - category % 1000;
        if let Some(mapping) = self.categories.as_deref().filter(|m| !m.is_empty()) {
            let find = |wanted: i64| {
                mapping
                    .split(',')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(id, _)| id.trim().parse() == Ok(wanted))
                    .map(|(_, name)| name.to_string())
            };
            return find(category).or_else(|| find(parent)).unwrap_or_default();
        }
        let sab = self.kind() == Some(Kind::Sabnzbd);
        let (nzbget, sabnzbd) = match parent {
            1000 | 4000 => ("Software", "software"),
            2000 => ("Movies", "movies"),
            3000 => ("Music", "audio"),
            5000 => ("Series", "tv"),
            _ => ("", ""),
        };
        (if sab { sabnzbd } else { nzbget }).to_string()
    }

    /// The error texts are shown to the user: they never carry the address or the API key.
    pub async fn send(&self, body: &str, title: &str, category: i64) -> Result<(), String> {
        let Some(kind) = self.kind() else {
            return Err("No downloader configured (DOWNLOADER and DOWNLOADER_URL)".into());
        };
        let url = self
            .url
            .as_deref()
            .unwrap_or_default()
            .trim_end_matches('/');
        // http(s) only and no credentials in the address: they have their own variables.
        let authority = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
            .map(|rest| rest.split('/').next().unwrap_or_default());
        if authority.is_none_or(|a| a.is_empty() || a.contains('@')) {
            return Err(
                "DOWNLOADER_URL must be http:// or https://host:port without a user name or password"
                    .into(),
            );
        }
        let category = self.category_for(category);
        let file = nzb::safe_filename(title, ".nzb");
        let wanted = self
            .priority
            .as_deref()
            .unwrap_or("normal")
            .trim()
            .to_lowercase();
        let failed = |_| "the downloader request failed".to_string();

        // A redirect would carry the credentials to whatever host it names.
        let no_redirect = |transport: client::reqwest::ClientBuilder| {
            transport.redirect(client::reqwest::redirect::Policy::none())
        };
        let response = match kind {
            Kind::Nzbget => {
                let priority = match wanted.as_str() {
                    "low" => -50,
                    "high" => 50,
                    "veryhigh" => 100,
                    "force" => 900,
                    _ => 0,
                };
                let call = json!({ "method": "append", "params": [
                    file, base64(body.as_bytes()), category, priority, false, false, "", 0, "SCORE", []
                ]});
                let mut request = client::post(format!("{url}/jsonrpc")).json(call);
                if let Some(user) = self.user.as_deref().filter(|u| !u.is_empty()) {
                    request =
                        request.basic_auth(user, self.password.as_deref().unwrap_or_default());
                }
                request
                    .configure_transport(no_redirect)
                    .timeout(30.seconds())
                    .await
                    .map_err(failed)?
            }
            Kind::Sabnzbd => {
                let priority = match wanted.as_str() {
                    "low" => -1,
                    "high" | "veryhigh" => 1,
                    "force" => 2,
                    _ => 0,
                };
                let boundary = "nzbforge-2f9c1e7a4b";
                let upload = format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"; filename=\"{file}\"\r\n\
                     Content-Type: application/x-nzb\r\n\r\n{body}\r\n--{boundary}--\r\n"
                );
                client::post(format!("{url}/api"))
                    .query(json!({
                        "mode": "addfile",
                        "apikey": self.apikey.as_deref().unwrap_or_default(),
                        "output": "json",
                        "nzbname": title,
                        "cat": category,
                        "priority": priority,
                    }))
                    .body(upload, &format!("multipart/form-data; boundary={boundary}"))
                    .configure_transport(no_redirect)
                    .timeout(30.seconds())
                    .await
                    .map_err(failed)?
            }
        };
        if !response.successful() {
            return Err(format!(
                "the downloader answered HTTP {}",
                response.status().as_u16()
            ));
        }
        let reply: Value = response
            .json()
            .map_err(|_| "the downloader sent an unreadable answer".to_string())?;
        let accepted = match kind {
            Kind::Nzbget => reply["result"].as_i64().is_some_and(|id| id > 0),
            Kind::Sabnzbd => reply["status"].as_bool() == Some(true),
        };
        if accepted {
            return Ok(());
        }
        let name = self.name().unwrap_or("The downloader");
        let why = reply["error"].as_str().unwrap_or("no reason given");
        Err(format!("{name} refused the NZB: {why}")
            .chars()
            .take(200)
            .collect())
    }
}

fn base64(data: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let bytes = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(bytes[0]) << 16 | u32::from(bytes[1]) << 8 | u32::from(bytes[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
