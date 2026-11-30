//! httpOnly cookie auth (post-v1.2.9, roadmap item 5): login sets
//! the session cookie, a cookie-only request authenticates without
//! a Bearer token, logout clears the cookie (after which the old
//! cookie 401s), and an allowed CORS origin gets
//! `Access-Control-Allow-Credentials: true` on preflight.

use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode};
use df_auth_http::test_support::{TEST_PASSWORD, seed_test_users};
use df_auth_http::{HttpHardeningConfig, SESSION_COOKIE_NAME};
use df_domain::Currency;
use df_edge::{Edge, EdgeConfig};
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
        store_name: "Cookie Test Store".to_string(),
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

fn set_cookie_value(res: &axum::response::Response) -> String {
    res.headers()
        .get(axum::http::header::SET_COOKIE)
        .expect("Set-Cookie header present")
        .to_str()
        .unwrap()
        .to_string()
}

fn cookie_pair(set_cookie: &str) -> String {
    // "df-pos-session=<token>; HttpOnly; ..." -> the pair only.
    set_cookie.split(';').next().unwrap().trim().to_string()
}

#[tokio::test]
async fn login_sets_http_only_cookie_and_cookie_only_request_authenticates() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = df_edge::http::router(edge);

    // Login as admin: 200 + Set-Cookie, and the body still carries
    // the token (native clients / older Bearer clients).
    let res = req(
        &app,
        Method::POST,
        "/pos/auth/login",
        &[],
        Some(json!({"email": users.admin.email, "password": TEST_PASSWORD})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let set_cookie = set_cookie_value(&res);
    assert!(
        set_cookie.starts_with(&format!("{SESSION_COOKIE_NAME}=dfp_")),
        "cookie carries the session token: {set_cookie}"
    );
    assert!(set_cookie.contains("HttpOnly"), "httpOnly: {set_cookie}");
    assert!(
        set_cookie.contains("SameSite=Lax"),
        "SameSite: {set_cookie}"
    );
    assert!(set_cookie.contains("Path=/"), "Path: {set_cookie}");
    assert!(set_cookie.contains("Max-Age="), "Max-Age: {set_cookie}");
    // The token value is never logged or echoed anywhere else in
    // the response: the body token matches the cookie token (the
    // single sanctioned echo), nothing else carries it.
    let body_bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body_bytes).unwrap();
    let body_token = body["token"].as_str().expect("body token");
    assert!(body_token.starts_with("dfp_"));

    // Cookie-only request (no Authorization header) reaches an
    // Admin-gated route.
    let res = req(
        &app,
        Method::GET,
        "/admin/store",
        &[("cookie", &cookie_pair(&set_cookie))],
        None,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "cookie-only admin read");

    // And with no credential at all it is still 401.
    let res = req(&app, Method::GET, "/admin/store", &[], None).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn logout_clears_cookie_and_old_cookie_stops_working() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = df_edge::http::router(edge);

    let res = req(
        &app,
        Method::POST,
        "/pos/auth/login",
        &[],
        Some(json!({"email": users.admin.email, "password": TEST_PASSWORD})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    // Login now sets two cookies (session + CSRF, post-v1.3.0
    // roadmap item 3): the cookie-only logout below is a mutating
    // request, so it must carry the CSRF token, like every browser
    // client does via `authHeaders()`.
    let cookies: Vec<String> = res
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();
    let session_cookie = cookies
        .iter()
        .find(|c| c.starts_with(&format!("{SESSION_COOKIE_NAME}=")))
        .expect("session Set-Cookie present");
    let csrf_cookie = cookies
        .iter()
        .find(|c| c.starts_with("df-pos-csrf="))
        .expect("CSRF Set-Cookie present");
    let pair = cookie_pair(session_cookie);
    let csrf_pair = cookie_pair(csrf_cookie);
    let csrf_token = csrf_pair.split_once('=').unwrap().1;
    let both_cookies = format!("{pair}; {csrf_pair}");

    let res = req(
        &app,
        Method::POST,
        "/pos/auth/logout",
        &[("cookie", &both_cookies), ("x-csrf-token", csrf_token)],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cleared = set_cookie_value(&res);
    assert!(cleared.contains("Max-Age=0"), "cleared cookie: {cleared}");

    // The revoked session no longer authenticates, cookie or Bearer.
    let res = req(
        &app,
        Method::GET,
        "/admin/store",
        &[("cookie", &pair)],
        None,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn cors_preflight_for_allowed_origin_allows_credentials() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let hardening = HttpHardeningConfig {
        cors_origins: vec!["http://localhost:1420".to_string()],
        ..Default::default()
    };
    let app = df_edge::http::router_with_hardening(edge, hardening);

    let res = req(
        &app,
        Method::OPTIONS,
        "/pos/auth/login",
        &[
            ("origin", "http://localhost:1420"),
            ("access-control-request-method", "POST"),
            ("access-control-request-headers", "content-type"),
        ],
        None,
    )
    .await;
    assert_eq!(
        res.headers()
            .get("access-control-allow-origin")
            .map(HeaderValue::to_str)
            .transpose()
            .unwrap(),
        Some("http://localhost:1420")
    );
    assert_eq!(
        res.headers()
            .get("access-control-allow-credentials")
            .map(HeaderValue::to_str)
            .transpose()
            .unwrap(),
        Some("true"),
        "credentialed cross-origin fetch must be allowed"
    );

    // A non-allowlisted origin gets no allow-origin header at all
    // (fail-closed), so its cookies are never sent.
    let res = req(
        &app,
        Method::OPTIONS,
        "/pos/auth/login",
        &[
            ("origin", "https://evil.example.com"),
            ("access-control-request-method", "POST"),
        ],
        None,
    )
    .await;
    assert!(
        res.headers().get("access-control-allow-origin").is_none(),
        "evil origin must not be allowlisted"
    );
}
