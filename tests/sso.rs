//! Single sign-on against a faked provider.

use app::schema;
use app::sso::safe_next;
use laravel::Application;
use laravel::db::{self, col};
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const IDP: &str = "https://idp.test/app";

fn application() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            ("NZBFORGE_OIDC_ISSUER", "https://idp.test/app/"),
            ("NZBFORGE_OIDC_CLIENT_ID", "nzbforge"),
            ("NZBFORGE_OIDC_CLIENT_SECRET", "secret"),
            ("NZBFORGE_PUBLIC_URL", "https://nzb.test"),
            ("NZBFORGE_OIDC_ADMIN_GROUPS", "admins"),
            // Nobody's address is allowed: only a signed-in browser may use a key.
            ("NZBFORGE_API_ALLOWED_IPS", "192.0.2.1"),
        ])
        .with_config(|config, _| {
            let mut memory = laravel::config::database::ConnectionConfig::new("sqlite::memory:");
            memory.max_connections = 1;
            memory.idle_timeout = None;
            memory.max_lifetime = None;
            config.database.default = "memory".into();
            config.database.add_connection("memory", memory);
        })
        .create()
}

/// An unsigned token: the signature is not looked at, the token comes from the provider itself.
fn id_token(claims: &Value) -> String {
    let hex: String = claims
        .to_string()
        .bytes()
        .map(|b| format!("{b:08b}"))
        .collect();
    let abc = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let payload: String = hex
        .as_bytes()
        .chunks(6)
        .map(|chunk| {
            let bits = format!("{:0<6}", std::str::from_utf8(chunk).unwrap());
            char::from(abc[usize::from_str_radix(&bits, 2).unwrap()])
        })
        .collect();
    format!("x.{payload}.y")
}

/// The cookie `name=value` of a reply.
fn cookie(cookies: &[String], name: &str) -> String {
    cookies
        .iter()
        .find_map(|c| c.split(';').next().filter(|c| c.starts_with(name)))
        .unwrap()
        .to_string()
}

fn set_cookies(response: &TestResponse) -> Vec<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .collect()
}

#[test]
fn only_paths_on_this_site_are_followed() {
    for bad in ["//evil.example", "/\\evil", "https://evil", "/a\r\nb", ""] {
        assert_eq!(safe_next(bad), "/", "{bad:?}");
    }
    assert_eq!(safe_next("/releases?q=1"), "/releases?q=1");
}

#[laravel::test(app = application)]
async fn signing_in_hands_out_the_users_key(app: Application) -> laravel::Result<()> {
    schema::create().await?;
    let http = client::fake().with(
        "idp.test/app/.well-known/*",
        json!({
            "issuer": "https://idp.test/app/",
            "authorization_endpoint": format!("{IDP}/authorize"),
            "token_endpoint": format!("{IDP}/token"),
        }),
    );
    app.get("/web/sso").await.assert_ok().assert_see("true");
    app.get("/web/sso-key").await.assert_status(401);

    let login = app.get("/auth/login?next=/spots").await;
    eprintln!("LOGIN {} {:?}", login.status(), login.headers());
    let location = login.header("location").unwrap().to_string();
    assert!(location.starts_with("https://idp.test/app/authorize?"));
    assert!(location.contains("code_challenge_method=S256"));
    let query = |name: &str| {
        location
            .split(['?', '&'])
            .find_map(|p| p.strip_prefix(name)?.strip_prefix('='))
            .unwrap()
            .to_string()
    };
    let (state, nonce) = (query("state"), query("nonce"));
    let pending = cookie(&set_cookies(&login), "nzbforge_login");

    // Another state, or a browser that did not start the login.
    app.get("/auth/callback?state=other&code=c")
        .header("cookie", &pending)
        .await
        .assert_status(403);
    app.get(&format!("/auth/callback?state={state}&code=c"))
        .await
        .assert_status(403);

    drop(http);
    let _http = client::fake()
        .with(
            "idp.test/app/.well-known/*",
            json!({ "issuer": IDP, "token_endpoint": format!("{IDP}/token") }),
        )
        .with(
            "idp.test/app/token",
            json!({ "id_token": id_token(&json!({
            "iss": IDP, "aud": "nzbforge", "exp": 4_000_000_000u64, "nonce": nonce,
            "preferred_username": "sam", "groups": ["admins"],
        })) }),
        );
    let done = app
        .get(&format!("/auth/callback?state={state}&code=c"))
        .header("cookie", &pending)
        .await;
    assert_eq!(done.header("location"), Some("/spots"));
    let session = cookie(&set_cookies(&done), "nzbforge_session");

    let reply = app.get("/web/sso-key").header("cookie", &session).await;
    reply.assert_ok();
    let key: Value = reply.json();
    assert_eq!(
        (&key["username"], &key["is_admin"]),
        (&json!("sam"), &json!(true))
    );
    let api_key = key["api_key"].as_str().unwrap().to_string();
    assert_eq!(
        db::table("users")
            .filter(col("username").eq("sam"))
            .count()
            .await?,
        1
    );

    // The address list holds for the key alone, not for the signed-in browser.
    app.get("/web/me")
        .header("x-api-key", &api_key)
        .await
        .assert_status(403);
    app.get("/web/me")
        .header("x-api-key", &api_key)
        .header("cookie", &session)
        .await
        .assert_ok();

    app.get("/auth/logout").header("cookie", &session).await;
    app.get("/web/sso-key")
        .header("cookie", &session)
        .await
        .assert_status(401);
    Ok(())
}
