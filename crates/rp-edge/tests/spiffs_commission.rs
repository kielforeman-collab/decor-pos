//! Spiffs and commission end to end over the real `Edge::router()`.
//!
//! (a) Unauthenticated → 401; Cashier → 403 on rep/rule management
//!     (`PricingManage`), Manager/Admin → 200.
//! (b) A $2-per-unit spiff on one product accrues at checkout for
//!     the sale's rep only (2 gal → $4.00); a sale with no rep
//!     accrues nothing.
//! (c) The commission report nets sales less returns, applies the
//!     rep's rate, and shows accrued spiffs and the unpaid balance.
//! (d) Paying more than the unpaid balance → 400; paying the full
//!     balance → 200, the accrual flips to `paid`, unpaid → 0.
//! (e) A return halves the open accrual pro-rata and drops the
//!     returned goods from net sales; a void voids the accrual and
//!     excludes the sale from the report.
//! (f) With no rep on the sale, the signed-in cashier's linked rep
//!     row is the sale's rep.
//!
//! All periods are relative to today (never hardcoded month
//! boundaries — the Nov 30 → Dec 1 date rollover broke two
//! statement tests that hardcoded them).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use rp_auth_http::test_support::{SeededUsers, seed_test_users};
use rp_db::models::{Organization, Product, Store};
use rp_domain::Currency;
use rp_edge::{Edge, EdgeConfig};
use rust_decimal::Decimal;
use std::str::FromStr;
use tower::ServiceExt;
use uuid::Uuid;

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;
const PRODUCT2_ID: u128 = 0x3001;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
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
    for (id, sku, list, cost) in [
        (PRODUCT_ID, "BM-REGAL-1G", "100.0000", "50.0000"),
        (PRODUCT2_ID, "BM-BEN-1G", "40.0000", "30.0000"),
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
    }
    let users = seed_test_users(pool, Uuid::from_u128(ORG_ID)).await;
    (edge, users)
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

async fn post(
    edge: &Edge,
    uri: &str,
    body: serde_json::Value,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    call(edge, Method::POST, uri, body, token).await
}

async fn get(edge: &Edge, uri: &str, token: Option<&str>) -> (StatusCode, serde_json::Value) {
    call(edge, Method::GET, uri, serde_json::json!({}), token).await
}

fn cash_sale_body(product_id: Uuid, qty: &str, salesperson_id: Option<Uuid>) -> serde_json::Value {
    cash_sale_multi_body(&[(product_id, qty)], salesperson_id)
}

fn cash_sale_multi_body(lines: &[(Uuid, &str)], salesperson_id: Option<Uuid>) -> serde_json::Value {
    // The pricing engine falls back to the line's entered price, so
    // the test sends the real list/cost per product.
    let price = |product_id: Uuid| -> (&'static str, &'static str) {
        if product_id == Uuid::from_u128(PRODUCT_ID) {
            ("100.0000", "50.0000")
        } else {
            ("40.0000", "30.0000")
        }
    };
    serde_json::json!({
        "customer_id": null,
        "job_id": null,
        "lines": lines.iter().map(|(product_id, qty)| {
            let (unit_price, unit_cost) = price(*product_id);
            serde_json::json!({
                "product_id": product_id.to_string(),
                "sku": "SKU",
                "description": "item",
                "qty": qty,
                "uom": "gal",
                "unit_price": {"amount": unit_price, "currency": "Usd"},
                "unit_cost": {"amount": unit_cost, "currency": "Usd"},
            })
        }).collect::<Vec<_>>(),
        "tenders": [{"kind": "Cash", "amount": null}],
        "po_number": null,
        "salesperson_id": salesperson_id.map(|id| id.to_string()),
    })
}

#[tokio::test]
async fn spiffs_and_commission_end_to_end() {
    let (edge, users) = seeded_edge().await;
    let admin = users.admin.token.as_str();
    let manager = users.manager.token.as_str();
    let cashier = users.cashier.token.as_str();
    let today = Utc::now().date_naive();
    let start = today - Duration::days(30);
    let end = today + Duration::days(30);
    let period = format!("start={start}&end={end}");

    // (a) RBAC: unauthenticated 401, cashier 403 on management.
    let (status, _) = get(&edge, "/pos/spiffs/salespeople", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = post(
        &edge,
        "/pos/spiffs/salespeople",
        serde_json::json!({"display_name": "Ada", "commission_rate_pct": "5"}),
        Some(cashier),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Validation: a rate over 100 is refused; a bad spiff type too.
    let (status, _) = post(
        &edge,
        "/pos/spiffs/salespeople",
        serde_json::json!({"display_name": "Greedy", "commission_rate_pct": "101"}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post(
        &edge,
        "/pos/spiffs/rules",
        serde_json::json!({
            "description": "Nope", "spiff_type": "per_case",
            "amount": "1", "start_date": start.to_string(), "end_date": end.to_string(),
        }),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Two reps: Ada earns 5% commission, Bo earns none.
    let (status, ada) = post(
        &edge,
        "/pos/spiffs/salespeople",
        serde_json::json!({"display_name": "Ada", "commission_rate_pct": "5"}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ada_id = Uuid::parse_str(ada["id"].as_str().unwrap()).unwrap();
    let (status, bo) = post(
        &edge,
        "/pos/spiffs/salespeople",
        serde_json::json!({"display_name": "Bo", "commission_rate_pct": "0"}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let bo_id = Uuid::parse_str(bo["id"].as_str().unwrap()).unwrap();

    // A $2-per-unit spiff on the Regal gallon, Ada only, covering today.
    let (status, rule) = post(
        &edge,
        "/pos/spiffs/rules",
        serde_json::json!({
            "description": "Regal $2/gal", "spiff_type": "per_unit", "amount": "2",
            "product_id": Uuid::from_u128(PRODUCT_ID).to_string(),
            "start_date": start.to_string(), "end_date": end.to_string(),
            "participant_ids": [ada_id.to_string()],
        }),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        rule["participant_ids"][0].as_str().unwrap(),
        ada_id.to_string()
    );

    // (b) Ada sells 2 Regal + 1 Ben: $4.00 spiff accrues, rep stamped.
    let (status, sale) = post(
        &edge,
        "/pos/transactions",
        cash_sale_multi_body(
            &[
                (Uuid::from_u128(PRODUCT_ID), "2"),
                (Uuid::from_u128(PRODUCT2_ID), "1"),
            ],
            Some(ada_id),
        ),
        Some(cashier),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    let tx_id = Uuid::parse_str(sale["transaction_id"].as_str().unwrap()).unwrap();
    let tx = rp_db::get_transaction(edge.pool(), tx_id).await.unwrap();
    assert_eq!(tx.salesperson_id, Some(ada_id));
    let (status, accruals) = get(
        &edge,
        &format!("/pos/spiffs/accruals?salesperson_id={ada_id}"),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accruals.as_array().unwrap().len(), 1);
    assert_eq!(accruals[0]["amount"].as_str().unwrap(), "4.00");
    assert_eq!(accruals[0]["status"].as_str().unwrap(), "accrued");

    // A sale with no rep accrues nothing.
    let (status, _) = post(
        &edge,
        "/pos/transactions",
        cash_sale_body(Uuid::from_u128(PRODUCT_ID), "1", None),
        Some(cashier),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, accruals) = get(&edge, "/pos/spiffs/accruals", Some(manager)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accruals.as_array().unwrap().len(), 1);

    // (c) Report: Ada net 240.00, commission 12.00, spiffs 4.00, unpaid 16.00.
    let (status, report) = get(
        &edge,
        &format!("/pos/commission/report?{period}"),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let ada_row = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["salesperson_id"].as_str().unwrap() == ada_id.to_string())
        .unwrap();
    assert_eq!(ada_row["net_sales"].as_str().unwrap(), "240.00");
    assert_eq!(ada_row["commission_due"].as_str().unwrap(), "12.00");
    assert_eq!(ada_row["spiffs_accrued"].as_str().unwrap(), "4.00");
    assert_eq!(ada_row["unpaid"].as_str().unwrap(), "16.00");
    assert_eq!(
        ada_row["by_customer"][0]["customer_name"].as_str().unwrap(),
        "Walk-in"
    );
    let bo_row = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["salesperson_id"].as_str().unwrap() == bo_id.to_string())
        .unwrap();
    assert_eq!(bo_row["unpaid"].as_str().unwrap(), "0.00");

    // (e) Return 1 Regal: the open accrual halves to $2.00 and net
    // sales drop by the $100 line.
    let (status, _) = post(
        &edge,
        &format!("/pos/transactions/{tx_id}/return"),
        serde_json::json!([{"product_id": Uuid::from_u128(PRODUCT_ID).to_string(), "qty": "1"}]),
        Some(cashier),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, accruals) = get(
        &edge,
        &format!("/pos/spiffs/accruals?salesperson_id={ada_id}"),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accruals[0]["amount"].as_str().unwrap(), "2.00");
    let (status, report) = get(
        &edge,
        &format!("/pos/commission/report?{period}"),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ada_row = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["salesperson_id"].as_str().unwrap() == ada_id.to_string())
        .unwrap();
    assert_eq!(ada_row["net_sales"].as_str().unwrap(), "140.00");
    assert_eq!(ada_row["commission_due"].as_str().unwrap(), "7.00");
    assert_eq!(ada_row["unpaid"].as_str().unwrap(), "9.00");

    // (d) Overpaying is refused; paying the balance flips the
    // accrual to paid and clears the balance.
    let (status, _) = post(
        &edge,
        "/pos/commission/pay",
        serde_json::json!({
            "salesperson_id": ada_id.to_string(),
            "period_start": start.to_string(), "period_end": end.to_string(),
            "amount": "9.01",
        }),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, paid) = post(
        &edge,
        "/pos/commission/pay",
        serde_json::json!({
            "salesperson_id": ada_id.to_string(),
            "period_start": start.to_string(), "period_end": end.to_string(),
            "amount": "9.00", "note": "November payout",
        }),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paid}");
    assert_eq!(paid["row"]["unpaid"].as_str().unwrap(), "0.00");
    assert_eq!(paid["row"]["paid_total"].as_str().unwrap(), "9.00");
    let (status, accruals) = get(
        &edge,
        &format!("/pos/spiffs/accruals?salesperson_id={ada_id}&status=paid"),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accruals.as_array().unwrap().len(), 1);

    // (e) Void: a fresh Ada sale accrues, then the void voids the
    // accrual and excludes the sale from the report.
    let (status, sale) = post(
        &edge,
        "/pos/transactions",
        cash_sale_body(Uuid::from_u128(PRODUCT_ID), "1", Some(ada_id)),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    let void_tx = Uuid::parse_str(sale["transaction_id"].as_str().unwrap()).unwrap();
    let (status, accruals) = get(
        &edge,
        &format!("/pos/spiffs/accruals?salesperson_id={ada_id}&status=accrued"),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accruals.as_array().unwrap().len(), 1);
    let (status, _) = post(
        &edge,
        &format!("/pos/transactions/{void_tx}/void"),
        serde_json::json!({}),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, accruals) = get(
        &edge,
        &format!("/pos/spiffs/accruals?salesperson_id={ada_id}&status=voided"),
        Some(manager),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accruals.as_array().unwrap().len(), 1);

    // (f) The cashier's linked rep is the sale's rep when no rep
    // is picked at the till.
    let (status, _) = post(
        &edge,
        &format!("/pos/spiffs/salespeople/{bo_id}"),
        serde_json::json!({"user_id": users.cashier.id().to_string()}),
        Some(admin),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, sale) = post(
        &edge,
        "/pos/transactions",
        cash_sale_body(Uuid::from_u128(PRODUCT2_ID), "1", None),
        Some(cashier),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    let tx_id = Uuid::parse_str(sale["transaction_id"].as_str().unwrap()).unwrap();
    let tx = rp_db::get_transaction(edge.pool(), tx_id).await.unwrap();
    assert_eq!(tx.salesperson_id, Some(bo_id));
}
