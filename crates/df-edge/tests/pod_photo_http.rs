//! Post-v1.3.0 roadmap item 5 — the new POD photo + idempotent
//! POD endpoints over real HTTP (router + auth gate, not just the
//! `Edge` methods): photo upload returns a stored ref, the photo
//! reads back byte-identical, a POD submitted twice with the same
//! idempotency key returns the same close-out, and a
//! cookie-authenticated upload without the CSRF header is 403.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
use df_auth_http::test_support::{TEST_PASSWORD, seed_test_users};
use df_auth_http::{CSRF_COOKIE_NAME, SESSION_COOKIE_NAME};
use df_db::models::Product;
use df_domain::{Currency, Money};
use df_edge::{
    AssignDeliveryRequest, CreateDeliveryRequest, Edge, EdgeConfig, MockTerminal, SaleInput,
    SaleLineInput, SetDeliveryStatusRequest, TenderInput, TenderKind,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::str::FromStr;
use tower::ServiceExt;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn money(s: &str) -> Money {
    Money::from_str_amount(s, Currency::Usd).unwrap()
}

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;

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

async fn body_json(res: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(res.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn body_bytes(res: axum::response::Response) -> Vec<u8> {
    axum::body::to_bytes(res.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec()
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
    let session = cookie_pair(
        cookies
            .iter()
            .find(|c| c.starts_with(&format!("{SESSION_COOKIE_NAME}=")))
            .unwrap(),
    );
    let csrf = cookie_pair(
        cookies
            .iter()
            .find(|c| c.starts_with(&format!("{CSRF_COOKIE_NAME}=")))
            .unwrap(),
    );
    let body = body_json(res).await;
    let tok = body["token"].as_str().unwrap().to_string();
    let body_csrf = body["csrf_token"].as_str().unwrap().to_string();
    (tok, session, csrf, body_csrf)
}

async fn setup() -> (Edge, axum::Router, String, std::path::PathBuf, String) {
    let config = EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Test Paint Co".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    };
    let edge = Edge::open(config).await.unwrap();
    let photo_dir = std::env::temp_dir().join(format!(
        "decor-pos-pod-photo-http-{}-{}",
        std::process::id(),
        Uuid::now_v7().as_simple()
    ));
    edge.set_pod_photo_dir(photo_dir.clone());
    edge.ensure_configured_store(None, None).await.unwrap();
    let pool = edge.pool();
    df_db::insert_product(
        pool,
        &Product {
            id: Uuid::from_u128(PRODUCT_ID),
            org_id: Uuid::from_u128(ORG_ID),
            sku: "BM-REGAL-1G".to_string(),
            manufacturer_code: Some("BM".to_string()),
            name: "Regal Select Interior Gallon".to_string(),
            department_id: Uuid::now_v7(),
            class_id: None,
            product_line_id: None,
            primary_vendor_id: None,
            product_type: "paint_base".to_string(),
            base_uom: "gal".to_string(),
            list_price: dec("100.0000"),
            standard_cost: dec("50.0000"),
            avg_cost: dec("50.0000"),
            min_margin_pct: None,
            sheen: Some("Eggshell".to_string()),
            paint_base_code: Some("1X".to_string()),
            container_volume_ml: Some(3785),
            eco_fee_category: Some("architectural_paint".to_string()),
            tax_class_id: Uuid::now_v7(),
            prompt_template_id: None,
            upc: None,
            category: None,
            line_code: None,
            color_name: None,
            size_code: None,
            source_metadata: None,
            is_active: true,
            map: None,
            msrp: None,
        },
    )
    .await
    .unwrap();
    let users = seed_test_users(pool, Uuid::from_u128(ORG_ID)).await;
    let app = df_edge::http::router(edge.clone());
    let (bearer, _, _, _) = login(&app, &users.admin.email).await;
    (edge, app, bearer, photo_dir, users.admin.email)
}

async fn out_for_delivery(edge: &Edge) -> Uuid {
    let terminal = MockTerminal::new();
    let cashier = Uuid::from_u128(0x6000);
    edge.open_till(cashier, money("150.0000")).await.unwrap();
    let sale = edge
        .checkout(
            SaleInput {
                salesperson_id: None,
                customer_id: None,
                job_id: None,
                lines: vec![SaleLineInput {
                    product_id: Uuid::from_u128(PRODUCT_ID),
                    sku: "BM-REGAL-1G".to_string(),
                    description: "Regal Select Interior Gallon".to_string(),
                    qty: dec("1"),
                    uom: "gal".to_string(),
                    unit_price: money("100.0000"),
                    unit_cost: money("50.0000"),
                }],
                tenders: vec![TenderInput {
                    kind: TenderKind::Cash,
                    amount: None,
                    reference: None,
                }],
                po_number: None,
                signature: None,
                job_name: None,
                price_level_id: None,
            },
            &terminal,
        )
        .await
        .unwrap();
    let delivery = edge
        .create_delivery(CreateDeliveryRequest {
            transaction_id: Some(sale.transaction_id),
            customer_id: None,
            address_json: serde_json::json!({"street": "1 Main St", "city": "Vancouver"}),
            scheduled_date: None,
            priority: None,
            vehicle: None,
        })
        .await
        .unwrap();
    edge.assign_delivery(
        delivery.id,
        AssignDeliveryRequest {
            driver_id: Uuid::now_v7(),
            vehicle: None,
            actor_user_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    edge.set_delivery_status(
        delivery.id,
        SetDeliveryStatusRequest {
            status: "out_for_delivery".to_string(),
            actor_user_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    delivery.id
}

#[tokio::test]
async fn pod_photo_upload_and_idempotent_pod_over_http() {
    let (edge, app, bearer, photo_dir, _admin_email) = setup().await;
    let delivery_id = out_for_delivery(&edge).await;
    let auth = format!("Bearer {bearer}");
    let bytes = b"\xff\xd8\xff\xe0http-jpeg-bytes";

    // Upload over HTTP with Bearer auth.
    let res = req(
        &app,
        Method::POST,
        &format!("/deliveries/{delivery_id}/pod/photo"),
        &[("authorization", auth.as_str())],
        Some(json!({
            "filename": "delivery.jpg",
            "content_type": "image/jpeg",
            "photo_b64": BASE64_STANDARD.encode(bytes),
        })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "photo upload succeeds");
    let uploaded = body_json(res).await;
    let photo_ref = uploaded["photo_ref"].as_str().unwrap().to_string();
    let photo_sha = uploaded["sha256_hex"].as_str().unwrap().to_string();
    assert!(photo_ref.starts_with("pod-photos/"));

    // Submit the POD twice over HTTP with the same idempotency
    // key: the same close-out, one pod row.
    let pod_body = || {
        json!({
            "signature_b64": BASE64_STANDARD.encode(b"sig-bytes"),
            "photo_ref": photo_ref,
            "photo_sha256": photo_sha,
            "received_by": "Dana Driver",
            "idempotency_key": "01K-test-key-pod-http",
        })
    };
    let res = req(
        &app,
        Method::POST,
        &format!("/deliveries/{delivery_id}/pod"),
        &[("authorization", auth.as_str())],
        Some(pod_body()),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "first POD succeeds");
    let first = body_json(res).await;
    assert_eq!(first["status"], "delivered");
    let res = req(
        &app,
        Method::POST,
        &format!("/deliveries/{delivery_id}/pod"),
        &[("authorization", auth.as_str())],
        Some(pod_body()),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "replay succeeds too");
    let replayed = body_json(res).await;
    assert_eq!(replayed, first, "replay returns the original close-out");

    // The stored photo reads back byte-identical over HTTP.
    let res = req(
        &app,
        Method::GET,
        &format!("/deliveries/{delivery_id}/pod/photo"),
        &[("authorization", auth.as_str())],
        None,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body_bytes(res).await, bytes);

    // Unauthenticated upload is refused.
    let res = req(
        &app,
        Method::POST,
        &format!("/deliveries/{delivery_id}/pod/photo"),
        &[],
        Some(json!({
            "filename": "x.jpg",
            "content_type": "image/jpeg",
            "photo_b64": BASE64_STANDARD.encode(b"x"),
        })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(&photo_dir);
}

#[tokio::test]
async fn cookie_photo_upload_without_csrf_is_403() {
    let (edge, app, _bearer, photo_dir, admin_email) = setup().await;
    // Login again to capture the cookies (the bearer from setup
    // is not used here — this request authenticates by cookie only).
    let (bearer, session, _csrf, _body_csrf) = login(&app, &admin_email).await;
    let _ = bearer;
    let delivery_id = out_for_delivery(&edge).await;

    // Cookie auth, no X-CSRF-Token: the mutation writes nothing.
    let res = req(
        &app,
        Method::POST,
        &format!("/deliveries/{delivery_id}/pod/photo"),
        &[("cookie", session.as_str())],
        Some(json!({
            "filename": "x.jpg",
            "content_type": "image/jpeg",
            "photo_b64": BASE64_STANDARD.encode(b"x"),
        })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let _ = std::fs::remove_dir_all(&photo_dir);
}
