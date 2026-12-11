//! Promotional pricing end to end (Wave 4 #5; migration `0030`).
//!
//! (a) RBAC over the real `Edge::router()`: unauthenticated → 401,
//!     Cashier → 403 (`PricingManage`), Manager → 200
//!     create/list/update/end; invalid shapes → 400.
//! (b) An active product promo prices preview + checkout at the
//!     promo price and is named on the preview line.
//! (c) A category promo matches the product's category; when a
//!     product promo and a category promo both match, the lowest
//!     candidate wins.
//! (d) Expired, future, and ended promotions do not apply.
//! (e) Promo vs Gold level price: a promo above the Gold price
//!     never raises it (Gold wins, no promotion named); a promo
//!     below it wins. Percent-off is taken off list, so it does
//!     not stack on the level discount either.
//! (f) Percent-off math.
//!
//! All dates are relative to today (UTC), never hardcoded.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, NaiveDate, Utc};
use rp_auth_http::test_support::{SeededUsers, seed_test_users};
use rp_db::models::{Organization, PricingRuleRow, Product, Store};
use rp_domain::{Currency, Money};
use rp_edge::{
    CreatePromotionRequest, Edge, EdgeConfig, MockTerminal, SaleInput, SaleLineInput, TenderInput,
    TenderKind,
};
use rust_decimal::Decimal;
use std::str::FromStr;
use tower::ServiceExt;
use uuid::Uuid;

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;
const PRODUCT2_ID: u128 = 0x3001;
const GOLD_LEVEL_ID: u128 = 0x4000;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn money(s: &str) -> Money {
    Money::from_str_amount(s, Currency::Usd).unwrap()
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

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
    for (id, sku, list, cost, category) in [
        (PRODUCT_ID, "BM-REGAL-1G", "100.0000", "50.0000", "INTERIOR"),
        (PRODUCT2_ID, "BM-EXT-1G", "40.0000", "30.0000", "EXTERIOR"),
    ] {
        rp_db::insert_product(
            pool,
            &Product {
                id: Uuid::from_u128(id),
                org_id: Uuid::from_u128(ORG_ID),
                sku: sku.to_string(),
                manufacturer_code: Some("BM".to_string()),
                name: sku.to_string(),
                department_id: Uuid::now_v7(),
                class_id: None,
                product_line_id: None,
                primary_vendor_id: None,
                product_type: "paint_base".to_string(),
                base_uom: "gal".to_string(),
                list_price: dec(list),
                standard_cost: dec(cost),
                avg_cost: dec(cost),
                min_margin_pct: None,
                sheen: None,
                paint_base_code: None,
                container_volume_ml: None,
                eco_fee_category: None,
                tax_class_id: Uuid::now_v7(),
                prompt_template_id: None,
                upc: None,
                category: Some(category.to_string()),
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
    }
    let users = seed_test_users(pool, Uuid::from_u128(ORG_ID)).await;
    (edge, users)
}

fn sale_input(qty: &str, price_level_id: Option<Uuid>) -> SaleInput {
    SaleInput {
        salesperson_id: None,
        customer_id: None,
        job_id: None,
        lines: vec![SaleLineInput {
            product_id: Uuid::from_u128(PRODUCT_ID),
            sku: "BM-REGAL-1G".to_string(),
            description: "Regal Select Interior Gallon".to_string(),
            qty: dec(qty),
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
        price_level_id,
    }
}

fn product_promo(name: &str, promo_price: &str, start: i64, end: i64) -> CreatePromotionRequest {
    CreatePromotionRequest {
        name: name.to_string(),
        product_id: Some(Uuid::from_u128(PRODUCT_ID)),
        category: None,
        promo_price: Some(dec(promo_price)),
        pct_off: None,
        start_date: today() + Duration::days(start),
        end_date: today() + Duration::days(end),
    }
}

async fn call(
    edge: &Edge,
    method: Method,
    uri: &str,
    body: serde_json::Value,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .uri(uri)
        .method(method)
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
    let value: serde_json::Value = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, value)
}

#[tokio::test]
async fn promotions_http_rbac_and_crud() {
    let (edge, users) = seeded_edge().await;
    let manager = users.manager.token.as_str();
    let cashier = users.cashier.token.as_str();
    let start = (today() - Duration::days(1)).to_string();
    let end = (today() + Duration::days(6)).to_string();
    let create_body = serde_json::json!({
        "name": "Regal sale",
        "product_id": Uuid::from_u128(PRODUCT_ID).to_string(),
        "promo_price": "75",
        "start_date": start,
        "end_date": end,
    });

    // (a) No token → 401; cashier → 403 on read and write.
    let (status, _) = call(
        &edge,
        Method::GET,
        "/pricing/promotions",
        serde_json::json!({}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        &edge,
        Method::GET,
        "/pricing/promotions",
        serde_json::json!({}),
        Some(cashier),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &edge,
        Method::POST,
        "/pricing/promotions",
        create_body.clone(),
        Some(cashier),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Manager creates, lists, updates, ends.
    let (status, created) = call(
        &edge,
        Method::POST,
        "/pricing/promotions",
        create_body,
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["name"], "Regal sale");
    assert_eq!(created["active"], true);
    let id = created["id"].as_str().unwrap().to_string();

    let (status, listed) = call(
        &edge,
        Method::GET,
        "/pricing/promotions",
        serde_json::json!({}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let (status, updated) = call(
        &edge,
        Method::POST,
        &format!("/pricing/promotions/{id}"),
        serde_json::json!({"promo_price": "70"}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["promo_price"], "70");

    let (status, ended) = call(
        &edge,
        Method::POST,
        &format!("/pricing/promotions/{id}/end"),
        serde_json::json!({}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ended}");
    assert_eq!(ended["active"], false);

    // Ended rows leave the default list, stay with include_inactive.
    let (_, listed) = call(
        &edge,
        Method::GET,
        "/pricing/promotions",
        serde_json::json!({}),
        Some(manager),
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 0);
    let (_, listed) = call(
        &edge,
        Method::GET,
        "/pricing/promotions?include_inactive=true",
        serde_json::json!({}),
        Some(manager),
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    // Invalid shapes → 400: both scopes, both values, pct range,
    // negative price, backwards dates.
    for body in [
        serde_json::json!({"name": "x", "product_id": Uuid::from_u128(PRODUCT_ID).to_string(), "category": "INTERIOR", "promo_price": "75", "start_date": start, "end_date": end}),
        serde_json::json!({"name": "x", "category": "INTERIOR", "promo_price": "75", "pct_off": "10", "start_date": start, "end_date": end}),
        serde_json::json!({"name": "x", "category": "INTERIOR", "pct_off": "0", "start_date": start, "end_date": end}),
        serde_json::json!({"name": "x", "category": "INTERIOR", "pct_off": "101", "start_date": start, "end_date": end}),
        serde_json::json!({"name": "x", "category": "INTERIOR", "promo_price": "-1", "start_date": start, "end_date": end}),
        serde_json::json!({"name": "x", "category": "INTERIOR", "promo_price": "75", "start_date": end, "end_date": start}),
    ] {
        let (status, value) = call(
            &edge,
            Method::POST,
            "/pricing/promotions",
            body,
            Some(manager),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    }
    // Unknown product → 404, like the spiff rule product check.
    let (status, _) = call(
        &edge,
        Method::POST,
        "/pricing/promotions",
        serde_json::json!({"name": "x", "product_id": Uuid::now_v7().to_string(), "promo_price": "75", "start_date": start, "end_date": end}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn active_product_promo_prices_preview_and_checkout() {
    let (edge, _users) = seeded_edge().await;
    let promo = edge
        .create_promotion(product_promo("Regal sale", "75", -1, 6))
        .await
        .unwrap();

    let preview = edge.price_preview(&sale_input("2", None)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("75.0000"));
    assert_eq!(preview.lines[0].promotion_id, Some(promo.id));
    assert_eq!(
        preview.lines[0].promotion_name.as_deref(),
        Some("Regal sale")
    );
    assert_eq!(preview.subtotal, money("150.0000"));

    let sale = edge
        .checkout(sale_input("2", None), &MockTerminal::new())
        .await
        .unwrap();
    assert_eq!(sale.subtotal, money("150.0000"));
    // Tax 7.25% on the promo subtotal (no eco fee seeded).
    assert_eq!(sale.tax_total, money("10.8750"));
    assert_eq!(sale.grand_total, money("160.8750"));
}

#[tokio::test]
async fn category_promo_applies_and_lowest_candidate_wins() {
    let (edge, _users) = seeded_edge().await;
    // Category promo: 10% off list = $90. Product promo: $85.
    let category_promo = edge
        .create_promotion(CreatePromotionRequest {
            name: "Interior week".to_string(),
            product_id: None,
            category: Some("interior".to_string()),
            promo_price: None,
            pct_off: Some(dec("10")),
            start_date: today() - Duration::days(1),
            end_date: today() + Duration::days(6),
        })
        .await
        .unwrap();

    // Category match is case-insensitive against INTERIOR.
    let preview = edge.price_preview(&sale_input("1", None)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("90.0000"));
    assert_eq!(preview.lines[0].promotion_id, Some(category_promo.id));

    // A cheaper product promo beats the category promo…
    let cheap_product_promo = edge
        .create_promotion(product_promo("Regal sale", "85", -1, 6))
        .await
        .unwrap();
    let preview = edge.price_preview(&sale_input("1", None)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("85.0000"));
    assert_eq!(preview.lines[0].promotion_id, Some(cheap_product_promo.id));

    // …and a dearer product promo does not displace it.
    edge.end_promotion(cheap_product_promo.id).await.unwrap();
    edge.create_promotion(product_promo("Regal small sale", "95", -1, 6))
        .await
        .unwrap();
    let preview = edge.price_preview(&sale_input("1", None)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("90.0000"));
    assert_eq!(preview.lines[0].promotion_id, Some(category_promo.id));
}

#[tokio::test]
async fn expired_future_and_ended_promos_do_not_apply() {
    let (edge, _users) = seeded_edge().await;
    edge.create_promotion(product_promo("expired", "75", -10, -1))
        .await
        .unwrap();
    edge.create_promotion(product_promo("future", "75", 1, 10))
        .await
        .unwrap();
    let ended = edge
        .create_promotion(product_promo("ended", "75", -1, 6))
        .await
        .unwrap();
    edge.end_promotion(ended.id).await.unwrap();

    let preview = edge.price_preview(&sale_input("1", None)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("100.0000"));
    assert_eq!(preview.lines[0].promotion_id, None);
    assert_eq!(preview.subtotal, money("100.0000"));
}

#[tokio::test]
async fn promo_never_raises_above_gold_level_price() {
    let (edge, _users) = seeded_edge().await;
    // Gold level: 20% off list via the matrix → $80.
    rp_db::insert_pricing_rule(
        edge.pool(),
        &PricingRuleRow {
            id: Uuid::now_v7(),
            org_id: Uuid::from_u128(ORG_ID),
            priority: 1,
            customer_id: None,
            job_id: None,
            price_level_id: Some(Uuid::from_u128(GOLD_LEVEL_ID)),
            product_id: None,
            product_line_id: None,
            class_id: None,
            department_id: None,
            vendor_id: None,
            min_qty: dec("1"),
            calc_method: "pct_off_list".to_string(),
            calc_value: dec("20"),
            min_margin_floor: None,
            effective_from: None,
            effective_to: None,
        },
    )
    .await
    .unwrap();
    let gold = Some(Uuid::from_u128(GOLD_LEVEL_ID));

    // Promo $90 is above the Gold $80: Gold wins, promo unnamed.
    let dear = edge
        .create_promotion(product_promo("small sale", "90", -1, 6))
        .await
        .unwrap();
    let preview = edge.price_preview(&sale_input("1", gold)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("80.0000"));
    assert_eq!(preview.lines[0].promotion_id, None);

    // 10% off list = $90 candidate: still above Gold, no stacking
    // (stacking would price $72).
    edge.end_promotion(dear.id).await.unwrap();
    let pct = edge
        .create_promotion(CreatePromotionRequest {
            name: "10% off".to_string(),
            product_id: Some(Uuid::from_u128(PRODUCT_ID)),
            category: None,
            promo_price: None,
            pct_off: Some(dec("10")),
            start_date: today() - Duration::days(1),
            end_date: today() + Duration::days(6),
        })
        .await
        .unwrap();
    let preview = edge.price_preview(&sale_input("1", gold)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("80.0000"));
    assert_eq!(preview.lines[0].promotion_id, None);

    // Promo $70 is below Gold: the promo wins.
    edge.end_promotion(pct.id).await.unwrap();
    let cheap = edge
        .create_promotion(product_promo("big sale", "70", -1, 6))
        .await
        .unwrap();
    let preview = edge.price_preview(&sale_input("1", gold)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("70.0000"));
    assert_eq!(preview.lines[0].promotion_id, Some(cheap.id));
}

#[tokio::test]
async fn pct_off_math() {
    let (edge, _users) = seeded_edge().await;
    edge.create_promotion(CreatePromotionRequest {
        name: "25% off Regal".to_string(),
        product_id: Some(Uuid::from_u128(PRODUCT_ID)),
        category: None,
        promo_price: None,
        pct_off: Some(dec("25")),
        start_date: today(),
        end_date: today(),
    })
    .await
    .unwrap();
    // Same-day window applies; 25% off $100 list = $75.
    let preview = edge.price_preview(&sale_input("3", None)).await.unwrap();
    assert_eq!(preview.lines[0].unit_price, money("75.0000"));
    assert_eq!(preview.subtotal, money("225.0000"));
}
