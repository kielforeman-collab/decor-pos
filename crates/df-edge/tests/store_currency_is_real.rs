//! The store row's currency is the runtime currency (Kiel, Nov 28,
//! 2026): the desktop app ran USD (no `DF_CURRENCY`) while the till
//! sends CAD, so every sale failed `validate_lines` with "line
//! prices must use the store currency". The Admin screen's saved
//! currency must govern sales — no env var, and no restart after
//! changing it in Admin.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use df_auth_http::test_support::seed_test_users;
use df_db::models::Product;
use df_domain::{Currency, Money};
use df_edge::{Edge, EdgeConfig, SaleInput, SaleLineInput};
use rust_decimal::Decimal;
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

const STORE_ID: u128 = 0x5000;
const ORG_ID: u128 = 0x6000;
const PRODUCT_ID: u128 = 0x7000;

fn dec(s: &str) -> Decimal {
    Decimal::from_str_exact(s).unwrap()
}

fn cad(s: &str) -> Money {
    Money::from_str_amount(s, Currency::Cad).unwrap()
}

/// A USD-config edge — the shape the desktop app had when the bug
/// was reported (no `DF_CURRENCY` in the process env).
async fn usd_edge() -> Edge {
    let config = EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Currency Test Store".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    };
    Edge::open(config).await.unwrap()
}

async fn seed_product(edge: &Edge) {
    let _ = df_db::insert_product(
        edge.pool(),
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
            // No eco-fee category: this test is about currency, not fees.
            eco_fee_category: None,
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
    .await;
}

/// One CAD line, as the till sends it (`STORE_CURRENCY = 'Cad'`).
fn cad_sale() -> SaleInput {
    SaleInput {
        salesperson_id: None,
        customer_id: None,
        job_id: None,
        price_level_id: None,
        job_name: None,
        lines: vec![SaleLineInput {
            product_id: Uuid::from_u128(PRODUCT_ID),
            sku: "BM-REGAL-1G".to_string(),
            description: "Regal Select Interior Gallon".to_string(),
            qty: dec("1"),
            uom: "gal".to_string(),
            unit_price: cad("100.0000"),
            unit_cost: cad("50.0000"),
        }],
        tenders: vec![],
        po_number: None,
        signature: None,
    }
}

/// A CAD row on a USD-config edge: the sale fails first (the
/// reported bug), then succeeds once the row is re-applied — the
/// startup path (`PosApp::open` / `df-server edge` both ensure the
/// store at startup).
#[tokio::test]
async fn store_row_currency_governs_price_preview() {
    let edge = usd_edge().await;
    edge.ensure_configured_store(Some("US"), Some("CA"))
        .await
        .unwrap();
    seed_product(&edge).await;

    // The reported failure: the edge runs USD, the till sends CAD.
    let err = edge.price_preview(&cad_sale()).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("line prices must use the store currency"),
        "unexpected error: {err}"
    );

    // Fix the row the way the Admin screen does, then restart the
    // ensure (what the next app start does).
    let mut store = df_db::get_store(edge.pool(), Uuid::from_u128(STORE_ID))
        .await
        .unwrap();
    store.currency = "CAD".to_string();
    df_db::update_store(edge.pool(), &store).await.unwrap();
    edge.ensure_configured_store(Some("US"), Some("CA"))
        .await
        .unwrap();

    let preview = edge.price_preview(&cad_sale()).await.unwrap();
    assert_eq!(preview.subtotal, cad("100.0000"));
    assert_eq!(preview.grand_total.currency(), Currency::Cad);
}

/// The same fix through the Admin screen itself: saving CAD there
/// takes effect immediately, with no restart and no second ensure.
#[tokio::test]
async fn admin_saved_currency_takes_effect_without_restart() {
    let edge = usd_edge().await;
    edge.ensure_configured_store(Some("US"), Some("CA"))
        .await
        .unwrap();
    seed_product(&edge).await;

    let err = edge.price_preview(&cad_sale()).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("line prices must use the store currency"),
        "unexpected error: {err}"
    );

    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = edge.router();
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/admin/store")
                .header("authorization", format!("Bearer {}", users.admin.token))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "currency": "CAD" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let store = df_db::get_store(edge.pool(), Uuid::from_u128(STORE_ID))
        .await
        .unwrap();
    assert_eq!(store.currency, "CAD");

    // No restart, no second ensure: the sale prices in CAD now.
    let preview = edge.price_preview(&cad_sale()).await.unwrap();
    assert_eq!(preview.subtotal, cad("100.0000"));
    assert_eq!(preview.grand_total.currency(), Currency::Cad);
}

/// Non-checkout subsystems (AR summary & AR payments) also follow
/// the Admin-saved store currency immediately, without a restart.
#[tokio::test]
async fn admin_saved_currency_governs_ar_summary_and_payments() {
    let edge = usd_edge().await;
    edge.ensure_configured_store(Some("US"), Some("CA"))
        .await
        .unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = edge.router();

    // Switch store currency to CAD via Admin.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/admin/store")
                .header("authorization", format!("Bearer {}", users.admin.token))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "currency": "CAD" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Create a charge customer.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/pos/customers")
                .header("authorization", format!("Bearer {}", users.manager.token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "company_name": "Pacific Painters",
                        "customer_type": "contractor",
                        "charge_enabled": true,
                        "credit_limit": "5000.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let created: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let customer_id = created["id"].as_str().unwrap();

    // AR summary reports CAD (not the startup USD).
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/ar/customers/{customer_id}/summary"))
                .header("authorization", format!("Bearer {}", users.manager.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(summary["credit_limit"]["currency"], "Cad");
    assert_eq!(summary["balance"]["currency"], "Cad");

    // Recording a CAD payment on account succeeds (no USD mismatch).
    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/ar/payments")
                .header("authorization", format!("Bearer {}", users.manager.token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "customer_id": customer_id,
                        "amount": { "amount": "150.0000", "currency": "Cad" },
                        "method": "Cash"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&body)
    );
}
