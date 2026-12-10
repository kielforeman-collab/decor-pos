//! CSRF double-submit protection (post-v1.3.0 roadmap item 3),
//! HQ surface: the same gate as the edge — a cookie-authenticated
//! mutating request without a matching `X-CSRF-Token` header is
//! 403 and writes nothing, with the token it succeeds, and Bearer
//! requests are unaffected. The edge half lives in
//! `rp-edge/tests/csrf_protection.rs`.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use rp_api::{ApiState, create_router};
use rp_auth_http::test_support::{TEST_PASSWORD, seed_test_users};
use rp_auth_http::{CSRF_COOKIE_NAME, SESSION_COOKIE_NAME};
use rp_db::models::Organization;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const ORG_ID: u128 = 0x2000;

async fn seeded_router() -> (axum::Router, String) {
    let pool = rp_db::connect("sqlite::memory:").await.unwrap();
    rp_db::migrate(&pool, rp_db::Dialect::Sqlite).await.unwrap();
    let org_id = Uuid::from_u128(ORG_ID);
    rp_db::insert_organization(
        &pool,
        &Organization {
            id: org_id,
            name: "Test Paint Co".to_string(),
            default_currency: "USD".to_string(),
            enabled_modules: serde_json::json!({}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    let users = seed_test_users(&pool, org_id).await;
    let state = ApiState {
        version: "1.3.0",
        pool: Some(pool),
        org_id: Some(org_id),
        store_id: None,
    };
    (create_router(state), users.admin.email.clone())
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

async fn login(app: &axum::Router, email: &str) -> (String, String, String) {
    let res = req(
        app,
        Method::POST,
        "/api/v1/auth/login",
        &[],
        Some(json!({"email": email, "password": TEST_PASSWORD})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cookies = set_cookies(&res);
    let session = cookies
        .iter()
        .find(|c| c.starts_with(&format!("{SESSION_COOKIE_NAME}=")))
        .map(|c| cookie_pair(c))
        .unwrap();
    let csrf = cookies
        .iter()
        .find(|c| c.starts_with(&format!("{CSRF_COOKIE_NAME}=")))
        .map(|c| cookie_pair(c))
        .unwrap();
    let body_bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body_bytes).unwrap();
    let bearer = body["token"].as_str().unwrap().to_string();
    assert_eq!(
        body["csrf_token"].as_str().unwrap(),
        csrf.split_once('=').unwrap().1,
        "body CSRF token matches the cookie"
    );
    (bearer, session, csrf)
}

#[tokio::test]
async fn hq_cookie_mutation_without_csrf_is_403_and_bearer_is_exempt() {
    let (app, admin_email) = seeded_router().await;
    let (bearer, session, csrf) = login(&app, &admin_email).await;
    let cookie_header = format!("{session}; {csrf}");

    // Cookie-only POST logout, no CSRF header → 403.
    let res = req(
        &app,
        Method::POST,
        "/api/v1/auth/logout",
        &[("cookie", &cookie_header)],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // The rejected mutation wrote nothing: a cookie-only GET
    // (no CSRF needed for reads) still authenticates.
    let res = req(
        &app,
        Method::GET,
        "/api/v1/crm/activities",
        &[("cookie", &cookie_header)],
        None,
    )
    .await;
    // Admin holds no ArView… CRM activities is customer-gated;
    // any non-401 proves the session survived (403 = gate passed,
    // role refused; the exact code is the role matrix's business).
    assert_ne!(
        res.status(),
        StatusCode::UNAUTHORIZED,
        "session must survive the rejected mutation"
    );

    // Bearer POST logout with no CSRF header → 200.
    let res = req(
        &app,
        Method::POST,
        "/api/v1/auth/logout",
        &[("authorization", &format!("Bearer {bearer}"))],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "Bearer is CSRF-exempt");
}

#[tokio::test]
async fn hq_cookie_mutation_with_csrf_succeeds() {
    let (app, admin_email) = seeded_router().await;
    let (_bearer, session, csrf) = login(&app, &admin_email).await;
    let cookie_header = format!("{session}; {csrf}");
    let token = csrf.split_once('=').unwrap().1;

    let res = req(
        &app,
        Method::POST,
        "/api/v1/auth/logout",
        &[("cookie", &cookie_header), ("x-csrf-token", token)],
        Some(json!({})),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cleared = set_cookies(&res);
    assert!(
        cleared
            .iter()
            .any(|c| c.starts_with(CSRF_COOKIE_NAME) && c.contains("Max-Age=0")),
        "CSRF cookie cleared on logout: {cleared:?}"
    );

    let res = req(
        &app,
        Method::GET,
        "/api/v1/crm/activities",
        &[("cookie", &cookie_header)],
        None,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}
