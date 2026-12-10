//! Single-product create / update / get (`POST /pos/inventory/products`,
//! `POST /pos/inventory/products/{id}`, `GET /pos/inventory/products/{id}`)
//! end to end over the real `Edge::router()`. The routes are wired in
//! `crates/rp-edge/src/http/mod.rs` behind the same `PricingManage`
//! gate as the import. The import `refresh_type_uom` test at the
//! bottom uses the already registered import route.
//!
//! (a) Unauthenticated → 401.
//! (b) RBAC: the endpoints sit behind the same `PricingManage`
//!     gate as the import (Manager / Admin only) — Cashier gets 403.
//! (c) Manager creates a product (defaults sundry / ea / active),
//!     updates it (prices, UPC, category, UOM, active flag; a blank
//!     MSRP clears it), and a duplicate-SKU create is a 400.
//! (d) Updating / getting an unknown id → 404.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use rp_auth_http::test_support::{SeededUsers, seed_test_users};
use rp_db::models::{Organization, Product, Store};
use rp_domain::Currency;
use rp_edge::{Edge, EdgeConfig};
use std::str::FromStr;
use tower::ServiceExt;
use uuid::Uuid;

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;

async fn post_json(
    edge: &Edge,
    uri: &str,
    body: serde_json::Value,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .uri(uri)
        .method("POST")
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = edge
        .router()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    // An unmatched route answers 404 with an empty body — parse
    // leniently so a missing route fails on the status assertion,
    // not inside this helper.
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, body)
}

async fn get_json(edge: &Edge, uri: &str, token: &str) -> (StatusCode, serde_json::Value) {
    let response = edge
        .router()
        .oneshot(
            Request::builder()
                .uri(uri)
                .method("GET")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    // As in `post_json`: an unmatched route answers 404 with an
    // empty body — parse leniently.
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, body)
}

/// Edge with org + store + one existing product (SKU `F40301-001`,
/// list $58.18 / cost $57.74) + the standard seeded users.
async fn seeded_edge() -> (Edge, SeededUsers) {
    let config = EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Test Paint Co".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    };
    let edge = Edge::open(config).await.unwrap();
    let pool = edge.pool();
    rp_db::insert_organization(
        pool,
        &Organization {
            id: Uuid::from_u128(ORG_ID),
            name: "Test Paint Co".to_string(),
            default_currency: "USD".to_string(),
            enabled_modules: serde_json::json!({}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    rp_db::insert_store(
        pool,
        &Store {
            id: Uuid::from_u128(STORE_ID),
            org_id: Uuid::from_u128(ORG_ID),
            code: "MAIN".to_string(),
            name: "Main Store".to_string(),
            country_code: "US".to_string(),
            region_code: "CA".to_string(),
            postal_code: "90210".to_string(),
            currency: "USD".to_string(),
            tax_zone_id: Uuid::now_v7(),
            timezone: "America/Los_Angeles".to_string(),
            is_warehouse: false,
        },
    )
    .await
    .unwrap();
    rp_db::insert_product(
        pool,
        &Product {
            id: Uuid::from_u128(PRODUCT_ID),
            org_id: Uuid::from_u128(ORG_ID),
            sku: "F40301-001".to_string(),
            manufacturer_code: Some("BMC".to_string()),
            name: "REGAL SELECT HB SG-WHITE".to_string(),
            department_id: Uuid::now_v7(),
            class_id: None,
            product_line_id: None,
            primary_vendor_id: None,
            product_type: "paint_base".to_string(),
            base_uom: "gal".to_string(),
            list_price: rust_decimal::Decimal::from_str("58.18").unwrap(),
            standard_cost: rust_decimal::Decimal::from_str("57.74").unwrap(),
            avg_cost: rust_decimal::Decimal::from_str("57.74").unwrap(),
            min_margin_pct: None,
            sheen: None,
            paint_base_code: None,
            container_volume_ml: Some(3785),
            eco_fee_category: None,
            tax_class_id: Uuid::now_v7(),
            prompt_template_id: None,
            upc: Some("023906119027".to_string()),
            category: Some("REGAL SELECT INTERIOR".to_string()),
            line_code: Some("0F403".to_string()),
            color_name: Some("01".to_string()),
            size_code: Some("001".to_string()),
            source_metadata: None,
            is_active: true,
            map: None,
            msrp: Some(rust_decimal::Decimal::from_str("108.99").unwrap()),
        },
    )
    .await
    .unwrap();
    let users = seed_test_users(pool, Uuid::from_u128(ORG_ID)).await;
    (edge, users)
}

fn create_body() -> serde_json::Value {
    serde_json::json!({
        "sku": "BR-200",
        "name": "Handy Brush 2in",
        "list_price": "12.99",
        "standard_cost": "5.40",
        "upc": "012345678905",
        "category": "BRUSHES",
    })
}

#[tokio::test]
async fn unauthenticated_create_is_401() {
    let (edge, _) = seeded_edge().await;
    let (status, _) = post_json(&edge, "/pos/inventory/products", create_body(), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn cashier_forbidden_manager_creates_and_updates() {
    let (edge, users) = seeded_edge().await;
    // Cashier holds no pricing permission.
    let (status, _) = post_json(
        &edge,
        "/pos/inventory/products",
        create_body(),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Manager creates: defaults sundry / ea / active.
    let (status, body) = post_json(
        &edge,
        "/pos/inventory/products",
        create_body(),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sku"], "BR-200");
    assert_eq!(body["product_type"], "sundry");
    assert_eq!(body["base_uom"], "ea");
    assert_eq!(body["is_active"], true);
    let product_id = body["id"].as_str().unwrap().to_string();

    // GET returns the full row (Edit form prefills from this).
    let (status, fetched) = get_json(
        &edge,
        &format!("/pos/inventory/products/{product_id}"),
        &users.manager.token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["sku"], "BR-200");
    assert_eq!(fetched["is_active"], true);

    // Manager updates: new prices, new UPC, cleared MSRP/category,
    // deactivated. SKU and product type are untouched.
    let (status, body) = post_json(
        &edge,
        &format!("/pos/inventory/products/{product_id}"),
        serde_json::json!({
            "name": "Handy Brush 2in — pro",
            "list_price": "13.99",
            "standard_cost": "5.80",
            "msrp": null,
            "map": "11.99",
            "upc": "098765432109",
            "category": "",
            "base_uom": "ea",
            "is_active": false,
        }),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Handy Brush 2in — pro");
    assert_eq!(body["list_price"], "13.99");
    assert_eq!(body["upc"], "098765432109");
    assert_eq!(body["msrp"], serde_json::Value::Null);
    assert_eq!(body["category"], serde_json::Value::Null);
    assert_eq!(body["is_active"], false);
    assert_eq!(body["sku"], "BR-200");
    assert_eq!(body["product_type"], "sundry");
}

#[tokio::test]
async fn create_duplicate_sku_is_400_and_update_unknown_is_404() {
    let (edge, users) = seeded_edge().await;
    // The seeded product's SKU already exists.
    let (status, body) = post_json(
        &edge,
        "/pos/inventory/products",
        serde_json::json!({
            "sku": "F40301-001",
            "name": "Duplicate",
            "list_price": "1.00",
            "standard_cost": "1.00",
        }),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Unknown id on update and on get.
    let missing = Uuid::now_v7();
    let (status, _) = post_json(
        &edge,
        &format!("/pos/inventory/products/{missing}"),
        serde_json::json!({
            "name": "Nope",
            "list_price": "1.00",
            "standard_cost": "1.00",
            "base_uom": "ea",
            "is_active": true,
        }),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = get_json(
        &edge,
        &format!("/pos/inventory/products/{missing}"),
        &users.manager.token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn import_refresh_type_uom_flag_reclassifies_on_reimport() {
    let (edge, users) = seeded_edge().await;
    // Seeded product is paint_base / gal (size 001, volume 3785).
    // Plain re-import with a blank size reprices but keeps the
    // classification; with refresh_type_uom it reclassifies.
    let rows = serde_json::json!([
        {"row": 2, "sku": "F40301-001", "name": "REGAL SELECT HB SG-WHITE",
         "net_price": "$59.00", "list_price": "$60.00", "brand_code": "BMC"},
    ]);
    let (status, body) = post_json(
        &edge,
        "/pos/inventory/import",
        serde_json::json!({
            "store_id": Uuid::from_u128(STORE_ID).to_string(),
            "rows": rows,
        }),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["updated"], 1);
    let product = rp_db::get_product_by_sku(edge.pool(), Uuid::from_u128(ORG_ID), "F40301-001")
        .await
        .unwrap();
    assert_eq!(product.product_type, "paint_base");
    assert_eq!(product.base_uom, "gal");
    assert_eq!(product.container_volume_ml, Some(3785));

    let (status, body) = post_json(
        &edge,
        "/pos/inventory/import",
        serde_json::json!({
            "store_id": Uuid::from_u128(STORE_ID).to_string(),
            "rows": rows,
            "refresh_type_uom": true,
        }),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["updated"], 1);
    let product = rp_db::get_product_by_sku(edge.pool(), Uuid::from_u128(ORG_ID), "F40301-001")
        .await
        .unwrap();
    assert_eq!(product.product_type, "sundry");
    assert_eq!(product.base_uom, "ea");
    assert_eq!(product.container_volume_ml, None);
}
