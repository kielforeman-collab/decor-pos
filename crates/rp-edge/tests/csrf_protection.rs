//! CSRF double-submit protection + `Secure` cookie toggle
//! (post-v1.3.0 roadmap item 3), edge surface: login mints a
//! readable `rp-pos-csrf` cookie and returns the token in the
//! body; a cookie-authenticated mutating request without a
//! matching `X-CSRF-Token` header is 403 and writes nothing,
//! with the token it succeeds, and Bearer requests are
//! unaffected. `RP_COOKIE_SECURE=true` adds `Secure` to both
//! cookies. The HQ half lives in `rp-api/tests/csrf_protection.rs`.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use rp_auth_http::test_support::{TEST_PASSWORD, seed_test_users};
use rp_auth_http::{CSRF_COOKIE_NAME, SESSION_COOKIE_NAME};
use rp_domain::Currency;
use rp_edge::{Edge, EdgeConfig};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const STORE_ID: u128 = 0x8100;
const ORG_ID: u128 = 0x8200;

fn edge_config() -> EdgeConfig {
    EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "CSRF Test Store".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    }
}

async fn req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let body = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    app.clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

/// All `Set-Cookie` values on a response (login sets two now).
fn set_cookies(res: &axum::response::Response) -> Vec<String> {
    res.headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect()
}

fn cookie_pair(set_cookie: &str) -> String {
    set_cookie.split(';').next().unwrap().trim().to_string()
}

fn find_cookie<'a>(cookies: &'a [String], name: &str) -> &'a str {
    cookies
        .iter()
        .find(|c| c.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("Set-Cookie {name} present: {cookies:?}"))
}

/// Login as admin; returns (bearer token, session cookie pair,
/// csrf cookie pair, csrf token from the body).
async fn login(app: &axum::Router, email: &str) -> (String, String, String, String) {
    let res = req(
        app,
        Method::POST,
        "/pos/auth/login",
        &[],
        Some(json!({"email": email, "password": TEST_PASSWORD})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cookies = set_cookies(&res);
    let session = cookie_pair(find_cookie(&cookies, SESSION_COOKIE_NAME));
    let csrf = cookie_pair(find_cookie(&cookies, CSRF_COOKIE_NAME));
    let body_bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body_bytes).unwrap();
    let bearer = body["token"].as_str().unwrap().to_string();
    let body_csrf = body["csrf_token"].as_str().unwrap().to_string();
    (bearer, session, csrf, body_csrf)
}

fn csrf_value(cookie_pair: &str) -> &str {
    cookie_pair.split_once('=').unwrap().1
}

#[tokio::test]
async fn login_mints_csrf_cookie_matching_the_body_token() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = rp_edge::http::router(edge);

    let res = req(
        &app,
        Method::POST,
        "/pos/auth/login",
        &[],
        Some(json!({"email": users.admin.email, "password": TEST_PASSWORD})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cookies = set_cookies(&res);
    let session = find_cookie(&cookies, SESSION_COOKIE_NAME);
    let csrf = find_cookie(&cookies, CSRF_COOKIE_NAME);
    assert!(session.contains("HttpOnly"), "session stays httpOnly");
    assert!(
        !csrf.contains("HttpOnly"),
        "CSRF cookie must be JS-readable"
    );
    assert!(csrf.contains("; Path=/;"), "csrf path: {csrf}");
    assert!(csrf.contains("; SameSite=Lax;"), "csrf samesite: {csrf}");
    assert!(csrf.contains("; Max-Age="), "csrf max-age: {csrf}");
    // No `Secure` assertion here: `RP_COOKIE_SECURE` is
    // process-global and the secure-toggle test in this same
    // binary sets it concurrently, so a login here can legitimately
    // carry `Secure`. Default-off is pinned deterministically by
    // the `rp-auth-http` unit tests instead.
    let body_bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(
        body["csrf_token"].as_str().unwrap(),
        csrf_value(&cookie_pair(csrf)),
        "body token is the cookie token"
    );
}

#[tokio::test]
async fn cookie_mutation_without_csrf_is_rejected_and_writes_nothing() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = rp_edge::http::router(edge);
    let (_bearer, session, csrf, _body_csrf) = login(&app, &users.admin.email).await;
    let cookie_header = format!("{session}; {csrf}");

    // Cookie-only POST logout with no CSRF header → 403.
    let res = req(
        &app,
        Method::POST,
        "/pos/auth/logout",
        &[("cookie", &cookie_header)],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // The rejected mutation wrote nothing: the session still works.
    let res = req(
        &app,
        Method::GET,
        "/admin/store",
        &[("cookie", &cookie_header)],
        None,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "session survives a 403");

    // A wrong CSRF token is 403 too.
    let res = req(
        &app,
        Method::POST,
        "/pos/auth/logout",
        &[
            ("cookie", &cookie_header),
            ("x-csrf-token", "not-the-token"),
        ],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // A header with no matching cookie is 403 too.
    let res = req(
        &app,
        Method::POST,
        "/pos/auth/logout",
        &[("cookie", &session), ("x-csrf-token", "not-the-token")],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn cookie_mutation_with_csrf_succeeds_and_reads_need_none() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = rp_edge::http::router(edge);
    let (_bearer, session, csrf, _body_csrf) = login(&app, &users.admin.email).await;
    let cookie_header = format!("{session}; {csrf}");
    let token = csrf_value(&csrf);

    // Cookie-only GET needs no CSRF token.
    let res = req(
        &app,
        Method::GET,
        "/admin/store",
        &[("cookie", &cookie_header)],
        None,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "reads need no CSRF");

    // Cookie-only POST logout with the matching header → 200,
    // and logout clears both cookies.
    let res = req(
        &app,
        Method::POST,
        "/pos/auth/logout",
        &[("cookie", &cookie_header), ("x-csrf-token", token)],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cleared = set_cookies(&res);
    assert!(
        cleared
            .iter()
            .any(|c| c.starts_with(SESSION_COOKIE_NAME) && c.contains("Max-Age=0")),
        "session cookie cleared: {cleared:?}"
    );
    assert!(
        cleared
            .iter()
            .any(|c| c.starts_with(CSRF_COOKIE_NAME) && c.contains("Max-Age=0")),
        "CSRF cookie cleared: {cleared:?}"
    );

    // The session is now revoked, cookie or Bearer.
    let res = req(
        &app,
        Method::GET,
        "/admin/store",
        &[("cookie", &cookie_header)],
        None,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bearer_mutation_needs_no_csrf_token() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = rp_edge::http::router(edge);
    let (bearer, _session, _csrf, _body_csrf) = login(&app, &users.admin.email).await;

    // Bearer POST logout with no CSRF header and no cookies → 200.
    let res = req(
        &app,
        Method::POST,
        "/pos/auth/logout",
        &[("authorization", &format!("Bearer {bearer}"))],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "Bearer is CSRF-exempt");
}

/// Guard that restores `RP_COOKIE_SECURE` on drop, so a panic
/// mid-test cannot leak the toggle into other tests in this
/// binary (env vars are process-global).
struct SecureEnvGuard {
    previous: Option<String>,
}

impl SecureEnvGuard {
    fn set(value: &str) -> Self {
        let previous = std::env::var("RP_COOKIE_SECURE").ok();
        // SAFETY: tests in this binary run in threads of one
        // process; this test is the only one touching this var,
        // and the guard restores it on drop.
        unsafe { std::env::set_var("RP_COOKIE_SECURE", value) };
        Self { previous }
    }
}

impl Drop for SecureEnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var("RP_COOKIE_SECURE", value),
                None => std::env::remove_var("RP_COOKIE_SECURE"),
            }
        }
    }
}

#[tokio::test]
async fn secure_toggle_adds_secure_to_both_cookies() {
    let _guard = SecureEnvGuard::set("true");
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = rp_edge::http::router(edge);

    let res = req(
        &app,
        Method::POST,
        "/pos/auth/login",
        &[],
        Some(json!({"email": users.admin.email, "password": TEST_PASSWORD})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cookies = set_cookies(&res);
    for cookie in &cookies {
        assert!(
            cookie.contains("; Secure"),
            "RP_COOKIE_SECURE=true must add Secure: {cookie}"
        );
    }
    assert_eq!(cookies.len(), 2, "session + CSRF: {cookies:?}");
}

/// The toggle is read from the request's environment, so the
/// header-map builders themselves stay pure — covered by the
/// `rp-auth-http` unit tests (`session_cookie_secure_flag…`,
/// `csrf_cookie_is_readable…`). This test only pins the env-var
/// name the handlers read.
#[test]
fn secure_env_var_name_is_rp_cookie_secure() {
    assert_eq!(rp_auth_http::COOKIE_SECURE_ENV, "RP_COOKIE_SECURE");
    assert!(rp_auth_http::parse_cookie_secure("true"));
    assert!(!rp_auth_http::parse_cookie_secure(""));
}
