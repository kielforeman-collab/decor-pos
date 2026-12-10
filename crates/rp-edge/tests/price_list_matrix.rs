//! Price-list matrix (idea #17) + bulk cost/price updates
//! (idea #11) end to end over the real `Edge::router()`.
//!
//! (a) Auth: unauthenticated → 401; Cashier (no
//!     `InventoryView`) → 403 on the read; Warehouse
//!     (`InventoryView`, no `PricingManage`) reads but cannot
//!     write; Manager/Admin can do both.
//! (b) The matrix lists products × the four levels with engine
//!     prices (Retail = list, Gold = 20% off list) and margins,
//!     server-paged and filterable by text / category / line /
//!     brand.
//! (c) Inline edits recompute level prices and are rejected by
//!     the min-margin guardrail (product floor, then rule floor).
//! (d) Bulk preview reports the affected count + samples without
//!     writing; bulk apply updates the set and skips guardrail
//!     rows with reasons instead of failing the batch.
//! (e) A level price clamped up to a rule floor is shown flagged
//!     (`floor_applied`), at the clamped price.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use rp_auth_http::test_support::{SeededUsers, seed_test_users};
use rp_db::PRICE_LEVEL_GOLD_ID;
use rp_db::models::{Organization, PricingRuleRow, Product, Store};
use rp_domain::Currency;
use rp_edge::{Edge, EdgeConfig};
use rust_decimal::Decimal;
use std::str::FromStr;
use tower::ServiceExt;
use uuid::Uuid;

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;

const P1_ID: u128 = 0x3001;
const P2_ID: u128 = 0x3002;
const P3_ID: u128 = 0x3003;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

/// Parse a JSON decimal string numerically (scale-insensitive:
/// `"80"` and `"80.0000"` compare equal).
fn num(value: &serde_json::Value) -> Decimal {
    Decimal::from_str(value.as_str().unwrap()).unwrap()
}

async fn request_json(
    edge: &Edge,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().uri(uri).method(method);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = edge.router().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, value)
}

async fn get_json(edge: &Edge, uri: &str, token: Option<&str>) -> (StatusCode, serde_json::Value) {
    request_json(edge, "GET", uri, None, token).await
}

async fn post_json(
    edge: &Edge,
    uri: &str,
    body: serde_json::Value,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    request_json(edge, "POST", uri, Some(body), token).await
}

struct ProductSeed<'a> {
    id: u128,
    sku: &'a str,
    name: &'a str,
    list: &'a str,
    cost: &'a str,
    category: Option<&'a str>,
    line_code: Option<&'a str>,
    manufacturer_code: Option<&'a str>,
    min_margin_pct: Option<&'a str>,
}

fn product(spec: ProductSeed<'_>) -> Product {
    Product {
        id: Uuid::from_u128(spec.id),
        org_id: Uuid::from_u128(ORG_ID),
        sku: spec.sku.to_string(),
        manufacturer_code: spec.manufacturer_code.map(str::to_string),
        name: spec.name.to_string(),
        department_id: Uuid::now_v7(),
        class_id: None,
        product_line_id: None,
        primary_vendor_id: None,
        product_type: "paint_base".to_string(),
        base_uom: "gal".to_string(),
        list_price: dec(spec.list),
        standard_cost: dec(spec.cost),
        avg_cost: dec(spec.cost),
        min_margin_pct: spec.min_margin_pct.map(dec),
        sheen: None,
        paint_base_code: None,
        container_volume_ml: None,
        eco_fee_category: None,
        tax_class_id: Uuid::now_v7(),
        prompt_template_id: None,
        upc: None,
        category: spec.category.map(str::to_string),
        line_code: spec.line_code.map(str::to_string),
        color_name: None,
        size_code: None,
        source_metadata: None,
        is_active: true,
        map: None,
        msrp: None,
    }
}

/// Edge with org + store + three products + the standard seeded
/// users. P1: list 100 / cost 50 (INTERIOR, 00229, BM). P2: list
/// 200 / cost 120 (EXTERIOR, N547, BM, 10% product floor). P3:
/// list 50 / cost 45 (INTERIOR, 00229, Pintar).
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
    for p in [
        product(ProductSeed {
            id: P1_ID,
            sku: "A-001",
            name: "Regal Select Interior",
            list: "100",
            cost: "50",
            category: Some("INTERIOR"),
            line_code: Some("00229"),
            manufacturer_code: Some("BM"),
            min_margin_pct: None,
        }),
        product(ProductSeed {
            id: P2_ID,
            sku: "B-002",
            name: "Aura Exterior",
            list: "200",
            cost: "120",
            category: Some("EXTERIOR"),
            line_code: Some("N547"),
            manufacturer_code: Some("BM"),
            min_margin_pct: Some("10"),
        }),
        product(ProductSeed {
            id: P3_ID,
            sku: "C-003",
            name: "Pintar Brush",
            list: "50",
            cost: "45",
            category: Some("INTERIOR"),
            line_code: Some("00229"),
            manufacturer_code: Some("Pintar"),
            min_margin_pct: None,
        }),
    ] {
        rp_db::insert_product(pool, &p).await.unwrap();
    }
    let users = seed_test_users(pool, Uuid::from_u128(ORG_ID)).await;
    (edge, users)
}

fn level<'a>(row: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    row["levels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|level| level["name"] == name)
        .unwrap_or_else(|| panic!("level {name} missing in {row}"))
}

#[tokio::test]
async fn matrix_requires_auth_and_pricing_role() {
    let (edge, users) = seeded_edge().await;
    let (status, _) = get_json(&edge, "/pricing/matrix", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = get_json(&edge, "/pricing/matrix", Some(&users.cashier.token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = get_json(&edge, "/pricing/matrix", Some(&users.warehouse.token)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_json(
        &edge,
        "/pricing/matrix/bulk-update",
        serde_json::json!({"list_change": {"kind": "percent", "value": "5"}}),
        Some(&users.warehouse.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = get_json(&edge, "/pricing/matrix", Some(&users.manager.token)).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn matrix_lists_products_with_engine_level_prices() {
    let (edge, users) = seeded_edge().await;
    let (status, body) = get_json(&edge, "/pricing/matrix", Some(&users.manager.token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 3);
    assert_eq!(body["page"], 1);
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    // Ordered by SKU.
    assert_eq!(rows[0]["sku"], "A-001");
    assert_eq!(rows[1]["sku"], "B-002");
    assert_eq!(rows[2]["sku"], "C-003");
    // P1: list 100 / cost 50 — Retail is list, Gold 20% off.
    let retail = level(&rows[0], "Retail");
    assert_eq!(num(&retail["price"]), dec("100"));
    assert_eq!(retail["price_basis"], "List price");
    assert_eq!(retail["rule_id"], serde_json::Value::Null);
    assert_eq!(num(&retail["margin_pct"]), dec("50"));
    assert_eq!(retail["floor_applied"], false);
    let gold = level(&rows[0], "Gold");
    assert_eq!(num(&gold["price"]), dec("80"));
    assert_eq!(gold["price_basis"], "20% off list");
    assert!(gold["rule_id"].is_string());
    assert_eq!(num(&gold["margin_pct"]), dec("37.5"));
    assert_eq!(num(&level(&rows[0], "WS")["price"]), dec("75"));
    assert_eq!(num(&level(&rows[0], "Platinum")["price"]), dec("70"));
}

#[tokio::test]
async fn matrix_pagination_and_filters() {
    let (edge, users) = seeded_edge().await;
    let token = Some(users.manager.token.as_str());
    let (status, body) = get_json(&edge, "/pricing/matrix?page=1&page_size=2", token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 3);
    assert_eq!(body["rows"].as_array().unwrap().len(), 2);
    let (_, body) = get_json(&edge, "/pricing/matrix?page=2&page_size=2", token).await;
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sku"], "C-003");
    let (_, body) = get_json(&edge, "/pricing/matrix?q=B-002", token).await;
    assert_eq!(body["total"], 1);
    let (_, body) = get_json(&edge, "/pricing/matrix?category=INTERIOR", token).await;
    assert_eq!(body["total"], 2);
    let (_, body) = get_json(&edge, "/pricing/matrix?line_code=00229", token).await;
    assert_eq!(body["total"], 2);
    let (_, body) = get_json(&edge, "/pricing/matrix?manufacturer_code=Pintar", token).await;
    assert_eq!(body["total"], 1);
    let (_, body) = get_json(&edge, "/pricing/matrix?q=REGAL", token).await;
    assert_eq!(body["total"], 1);
    let (_, body) = get_json(&edge, "/pricing/matrix?q=zzz-no-match", token).await;
    assert_eq!(body["total"], 0);
}

#[tokio::test]
async fn matrix_inline_edit_recomputes_levels() {
    let (edge, users) = seeded_edge().await;
    let token = Some(users.manager.token.as_str());
    let (status, body) = post_json(
        &edge,
        &format!("/pricing/matrix/products/{}", Uuid::from_u128(P1_ID)),
        serde_json::json!({"list_price": "120"}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(num(&body["list_price"]), dec("120"));
    assert_eq!(num(&level(&body, "Retail")["price"]), dec("120"));
    assert_eq!(num(&level(&body, "Gold")["price"]), dec("96"));
    // Cost edit also recomputes margins.
    let (status, body) = post_json(
        &edge,
        &format!("/pricing/matrix/products/{}", Uuid::from_u128(P1_ID)),
        serde_json::json!({"standard_cost": "60"}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(num(&body["standard_cost"]), dec("60"));
    assert_eq!(num(&level(&body, "Gold")["margin_pct"]), dec("37.5"));
}

#[tokio::test]
async fn matrix_inline_edit_rejects_bad_input() {
    let (edge, users) = seeded_edge().await;
    let token = Some(users.manager.token.as_str());
    let uri = format!("/pricing/matrix/products/{}", Uuid::from_u128(P1_ID));
    let (status, _) = post_json(&edge, &uri, serde_json::json!({}), token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post_json(&edge, &uri, serde_json::json!({"list_price": "-5"}), token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post_json(
        &edge,
        "/pricing/matrix/products/00000000-0000-0000-0000-000000000000",
        serde_json::json!({"list_price": "120"}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn matrix_inline_edit_enforces_product_floor() {
    let (edge, users) = seeded_edge().await;
    let token = Some(users.manager.token.as_str());
    let uri = format!("/pricing/matrix/products/{}", Uuid::from_u128(P2_ID));
    // P2 carries a 10% product floor (list 200 / cost 120).
    // Cost 190 leaves Retail at 5% and Gold negative — rejected,
    // and the stored cost is unchanged.
    let (status, body) = post_json(
        &edge,
        &uri,
        serde_json::json!({"standard_cost": "190"}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("min-margin floor"));
    let (_, body) = get_json(&edge, "/pricing/matrix?q=B-002", token).await;
    assert_eq!(num(&body["rows"][0]["standard_cost"]), dec("120"));
    // Cost 125 keeps every level at or above the 10% floor
    // (Retail 37.5%, Gold 21.875%, WS 16.67%, Platinum 10.71%)
    // — accepted.
    let (status, body) = post_json(
        &edge,
        &uri,
        serde_json::json!({"standard_cost": "125"}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(num(&body["standard_cost"]), dec("125"));
    assert_eq!(num(&level(&body, "Gold")["margin_pct"]), dec("21.875"));
}

#[tokio::test]
async fn matrix_rule_floor_guards_edits_and_clamps_display() {
    let (edge, users) = seeded_edge().await;
    // A Gold rule with a 30% floor that outranks the seeded one
    // (priority 10 < 100, same specificity).
    rp_db::insert_pricing_rule(
        edge.pool(),
        &PricingRuleRow {
            id: Uuid::now_v7(),
            org_id: Uuid::from_u128(ORG_ID),
            priority: 10,
            customer_id: None,
            job_id: None,
            price_level_id: Some(PRICE_LEVEL_GOLD_ID),
            product_id: None,
            product_line_id: None,
            class_id: None,
            department_id: None,
            vendor_id: None,
            min_qty: dec("1"),
            calc_method: "pct_off_list".to_string(),
            calc_value: dec("20"),
            min_margin_floor: Some(dec("30")),
            effective_from: None,
            effective_to: None,
        },
    )
    .await
    .unwrap();
    let token = Some(users.manager.token.as_str());
    // P3 (list 50 / cost 45) already sits below the floor at Gold:
    // the till price is clamped to the 30% floor price (45 / 0.7)
    // and flagged, not the 20%-off $40.
    let (_, body) = get_json(&edge, "/pricing/matrix?q=C-003", token).await;
    let gold = level(&body["rows"][0], "Gold");
    assert_eq!(num(&gold["price"]), dec("64.2857"));
    assert_eq!(gold["floor_applied"], true);
    assert_eq!(num(&gold["min_margin_floor"]), dec("30"));
    // P1 (list 100 / cost 50, Gold margin 37.5%) is compliant, so
    // a cost rise that would push Gold to 6.25% is rejected...
    let uri = format!("/pricing/matrix/products/{}", Uuid::from_u128(P1_ID));
    let (status, _) = post_json(
        &edge,
        &uri,
        serde_json::json!({"standard_cost": "75"}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // ...while a list rise that keeps Gold above the floor passes.
    let (status, body) =
        post_json(&edge, &uri, serde_json::json!({"list_price": "120"}), token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(num(&level(&body, "Gold")["price"]), dec("96"));
}

#[tokio::test]
async fn matrix_bulk_preview_and_apply() {
    let (edge, users) = seeded_edge().await;
    let token = Some(users.manager.token.as_str());
    let request = serde_json::json!({
        "category": "INTERIOR",
        "list_change": {"kind": "percent", "value": "10"},
    });
    // Preview writes nothing.
    let (status, body) = post_json(
        &edge,
        "/pricing/matrix/bulk-preview",
        request.clone(),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["affected_count"], 2);
    let samples = body["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0]["sku"], "A-001");
    assert_eq!(num(&samples[0]["old_list"]), dec("100"));
    assert_eq!(num(&samples[0]["new_list"]), dec("110"));
    assert_eq!(samples[0]["skip_reason"], serde_json::Value::Null);
    let (_, before) = get_json(&edge, "/pricing/matrix?q=A-001", token).await;
    assert_eq!(num(&before["rows"][0]["list_price"]), dec("100"));
    // Apply reprices both INTERIOR rows.
    let (status, body) = post_json(&edge, "/pricing/matrix/bulk-update", request, token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["updated"], 2);
    assert_eq!(body["skipped"].as_array().unwrap().len(), 0);
    let (_, body) = get_json(&edge, "/pricing/matrix?category=INTERIOR", token).await;
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(num(&rows[0]["list_price"]), dec("110"));
    assert_eq!(num(&rows[1]["list_price"]), dec("55"));
}

#[tokio::test]
async fn matrix_bulk_apply_skips_guardrail_rows() {
    let (edge, users) = seeded_edge().await;
    let token = Some(users.manager.token.as_str());
    // Cost +50% on the whole catalog: P1 (no floor) and P3 (no
    // floor) apply; P2's 10% product floor blocks it — Gold would
    // fall below 10% (cost 180 vs Gold price 160).
    let request = serde_json::json!({
        "cost_change": {"kind": "percent", "value": "50"},
    });
    let (status, body) = post_json(
        &edge,
        "/pricing/matrix/bulk-preview",
        request.clone(),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["affected_count"], 3);
    let skipped_sample = body["samples"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sample| sample["sku"] == "B-002")
        .unwrap();
    assert!(skipped_sample["skip_reason"].is_string());
    let (status, body) = post_json(&edge, "/pricing/matrix/bulk-update", request, token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["updated"], 2);
    let skipped = body["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0]["sku"], "B-002");
    assert!(
        skipped[0]["reason"]
            .as_str()
            .unwrap()
            .contains("min-margin floor")
    );
    let (_, body) = get_json(&edge, "/pricing/matrix?q=B-002", token).await;
    assert_eq!(num(&body["rows"][0]["standard_cost"]), dec("120"));
    let (_, body) = get_json(&edge, "/pricing/matrix?q=A-001", token).await;
    assert_eq!(num(&body["rows"][0]["standard_cost"]), dec("75"));
}

#[tokio::test]
async fn matrix_bulk_rejects_bad_requests() {
    let (edge, users) = seeded_edge().await;
    let token = Some(users.manager.token.as_str());
    // No change at all.
    let (status, _) = post_json(
        &edge,
        "/pricing/matrix/bulk-preview",
        serde_json::json!({}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Unknown change kind.
    let (status, _) = post_json(
        &edge,
        "/pricing/matrix/bulk-preview",
        serde_json::json!({"list_change": {"kind": "double", "value": "5"}}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Percent <= -100 would zero (or negate) prices.
    let (status, _) = post_json(
        &edge,
        "/pricing/matrix/bulk-preview",
        serde_json::json!({"cost_change": {"kind": "percent", "value": "-100"}}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // An amount change that would drive a cost negative skips
    // those rows instead of failing the batch (P1 50-60 and P3
    // 45-60 go negative; only P2 applies).
    let (status, body) = post_json(
        &edge,
        "/pricing/matrix/bulk-update",
        serde_json::json!({"cost_change": {"kind": "amount", "value": "-60"}}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["updated"], 1);
    assert_eq!(body["skipped"].as_array().unwrap().len(), 2);
    assert_eq!(body["skipped"][0]["sku"], "A-001");
}
