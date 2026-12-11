use super::*;
use crate::edge::test_support::{CapturingPrinter, sale_input, seed_product, test_edge};
use crate::payments::{MockTerminal, TenderKind};
use axum::body::Body;
use axum::http::Request;
use chrono::TimeZone;
use rp_db::models::{Customer, Product};
use rp_domain::{Currency, Money};
use rp_sync::MemoryHq;
use tower::ServiceExt;

fn money_json(amount: &str) -> serde_json::Value {
    serde_json::json!({"amount": amount, "currency": "Usd"})
}

fn sale_body(product_id: Uuid, tender: &str) -> serde_json::Value {
    serde_json::json!({
        "customer_id": null,
        "job_id": null,
        "lines": [{
            "product_id": product_id.to_string(),
            "sku": "BM-REGAL-1G",
            "description": "Regal Select Interior Gallon",
            "qty": "2",
            "uom": "gal",
            "unit_price": money_json("100.0000"),
            "unit_cost": money_json("50.0000"),
        }],
        "tenders": [{"kind": tender, "amount": null}],
        "po_number": null,
    })
}

/// Seed one user per role + two portal contractors and return
/// their live tokens (see `rp_auth_http::test_support`).
async fn seeded_users(edge: &Edge) -> rp_auth_http::test_support::SeededUsers {
    rp_auth_http::test_support::seed_test_users(edge.pool(), edge.config().org_id).await
}

/// Parse a response body as JSON; an empty body (axum default
/// 404/405) becomes `Null` instead of panicking.
async fn body_json(response: axum::response::Response) -> (StatusCode, serde_json::Value) {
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

async fn post_json(
    router: Router,
    uri: &str,
    body: serde_json::Value,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    request_json(router, uri, "POST", body, token).await
}

async fn put_json(
    router: Router,
    uri: &str,
    body: serde_json::Value,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    request_json(router, uri, "PUT", body, token).await
}

async fn request_json(
    router: Router,
    uri: &str,
    method: &str,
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
    let response = router
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    body_json(response).await
}

async fn get_json(
    router: Router,
    uri: &str,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = router
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    body_json(response).await
}

#[tokio::test]
async fn health_and_price_preview_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let (status, body) = get_json(router.clone(), "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["version"], "1.5.0");

    let (status, body) = post_json(
        router,
        "/pos/carts/price-preview",
        sale_body(product_id, "Cash"),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // 2 x $100 = $200 subtotal; eco 2 x $0.75 = $1.50; tax 7.25%
    // on $201.50 = $14.6088; no surcharge on cash.
    assert_eq!(body["subtotal"]["amount"], "200.0000");
    assert_eq!(body["eco_fee_total"]["amount"], "1.5000");
    assert_eq!(body["tax_total"]["amount"], "14.6088");
    assert_eq!(body["grand_total"]["amount"], "216.1088");
}

#[tokio::test]
async fn checkout_void_and_sync_state_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    edge.set_hq(Arc::new(MemoryHq::new()));
    let printer = Arc::new(CapturingPrinter::default());
    edge.set_printer(printer.clone());
    let users = seeded_users(&edge).await;
    let router = edge.router();

    let (status, body) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Card"),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Card: surcharge 3% of the $216.1088 pre-surcharge total.
    assert_eq!(body["grand_total"]["amount"], "222.5921");
    assert_eq!(body["pos_fee_total"]["amount"], "6.4833");
    assert_eq!(body["receipt_printed"], true);
    assert_eq!(printer.prints.lock().unwrap().len(), 1);
    let tx_id = body["transaction_id"].as_str().unwrap().to_string();

    let (status, body) = get_json(
        router.clone(),
        "/pos/sync/state",
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pending_count"], 2); // transaction + inventory

    let (status, body) = post_json(
        router.clone(),
        "/pos/sync/run",
        serde_json::json!({}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["applied"], 2);
    assert_eq!(body["duplicates"], 0);

    let (status, body) = get_json(
        router.clone(),
        "/pos/sync/state",
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pending_count"], 0);
    assert!(body["last_batch_id"].is_string());

    // Void is manager-only: the cashier gets 403, the manager voids.
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/void"),
        serde_json::json!({}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/void"),
        serde_json::json!({}),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "voided");
}

#[tokio::test]
async fn vendors_and_dashboard_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let manager = Some(users.manager.token.as_str());
    let store_id = edge.config().store_id;
    let today = chrono::Utc::now().date_naive();

    // No vendors on a fresh edge.
    let (status, body) = get_json(router.clone(), "/vendors", manager).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, serde_json::json!([]));

    // Creating a PO auto-creates its vendor row (the same
    // backfill rule the migration applies to older POs).
    let (status, body) = post_json(
        router.clone(),
        "/purchasing/orders",
        serde_json::json!({
            "vendor_id": "Benjamin Moore",
            "store_id": store_id.to_string(),
            "lines": [{"product_id": product_id.to_string(), "qty": "2"}],
        }),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["vendor_id"], "Benjamin Moore");

    let (status, body) = get_json(router.clone(), "/vendors", manager).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["name"], "Benjamin Moore");
    assert_eq!(body[0]["display_name"], "Benjamin Moore");
    assert_eq!(body[0]["po_count"], 1);
    assert_eq!(body[0]["open_po_count"], 1);
    assert!(body[0]["last_po_at"].is_string());
    assert_eq!(body[0]["contact_name"], serde_json::Value::Null);
    let vendor_id = body[0]["id"].as_str().unwrap().to_string();

    let (status, body) = get_json(router.clone(), &format!("/vendors/{vendor_id}"), manager).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["purchase_orders"].as_array().unwrap().len(), 1);
    assert_eq!(body["purchase_orders"][0]["vendor_id"], "Benjamin Moore");

    // Create + update through the vendor endpoints.
    let (status, body) = post_json(
        router.clone(),
        "/vendors",
        serde_json::json!({"name": "Coast Distributors"}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["po_count"], 0);
    assert_eq!(body["last_po_at"], serde_json::Value::Null);
    let coast_id = body["id"].as_str().unwrap().to_string();
    let (status, _) = post_json(
        router.clone(),
        "/vendors",
        serde_json::json!({"name": "Coast Distributors"}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = post_json(
        router.clone(),
        &format!("/vendors/{coast_id}"),
        serde_json::json!({"display_name": "Coast", "edi_enabled": true}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Coast Distributors");
    assert_eq!(body["display_name"], "Coast");
    assert_eq!(body["edi_enabled"], true);

    // Dashboard on an empty day: zeros + one daily row, and the
    // KPI endpoint still answers on the same range.
    let (status, body) = get_json(
        router.clone(),
        &format!("/bi/dashboard?store_id={store_id}&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sales"]["sale_count"], 0);
    assert_eq!(body["sales"]["avg_ticket"], serde_json::Value::Null);
    assert_eq!(body["daily"].as_array().unwrap().len(), 1);
    assert_eq!(body["daily"][0]["date"], today.to_string());
    assert_eq!(body["by_category"], serde_json::json!([]));
    assert_eq!(body["tenders"], serde_json::json!([]));
    assert_eq!(body["top_products"], serde_json::json!([]));
    assert_eq!(body["low_stock"], serde_json::json!([]));
    let (status, body) = get_json(
        router.clone(),
        &format!("/bi/kpi?store_id={store_id}&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sales"]["sale_count"], 0);
}

#[tokio::test]
async fn holds_quotes_and_layaway_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());

    // Park a hold, list it, resume it.
    let (status, body) = post_json(
        router.clone(),
        "/pos/holds",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let hold_id = body["hold_id"].as_str().unwrap().to_string();
    let (status, body) = get_json(router.clone(), "/pos/holds", cashier).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hold_ids"], serde_json::json!([hold_id]));
    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/holds/{hold_id}/resume"),
        serde_json::json!({}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lines"][0]["sku"], "BM-REGAL-1G");
    // Resuming twice is a 404.
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/holds/{hold_id}/resume"),
        serde_json::json!({}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A quote persists as an open transaction with no outbox.
    let (status, body) = post_json(
        router.clone(),
        "/pos/quotes",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["transaction_id"].is_string());
    let (status, body) = get_json(router.clone(), "/pos/sync/state", cashier).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pending_count"], 0);

    // A layaway with a $50 cash deposit on a $216.1088 sale.
    let mut layaway = sale_body(product_id, "Cash");
    layaway["tenders"] = serde_json::json!([]);
    let (status, body) = post_json(
        router.clone(),
        "/pos/layaways",
        serde_json::json!({
            "sale": layaway,
            "deposit": {"kind": "Cash", "amount": money_json("50.0000")},
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["transaction_id"].is_string());
    let tx_id = body["transaction_id"].as_str().unwrap().to_string();
    let tx = rp_db::get_transaction(edge.pool(), tx_id.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(tx.doc_type, "layaway");
    assert_eq!(tx.status, "open");
    assert_eq!(tx.deposit_paid.to_string(), "50.0000");
    assert_eq!(tx.grand_total.to_string(), "216.1088");
}

#[tokio::test]
async fn sync_run_without_hq_is_503() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let (status, body) = post_json(
        router,
        "/pos/sync/run",
        serde_json::json!({}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["error"].as_str().unwrap().contains("no HQ sink"));
}

#[tokio::test]
async fn ws_connect_receives_hello_and_sale_event() {
    use futures_util::StreamExt as _;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = edge.router();
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let store_id = edge.config().store_id;
    let token = users.cashier.token.clone();
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws/v1/store/{store_id}?token={token}"))
        .await
        .unwrap();
    // Hello event.
    let hello = ws.next().await.unwrap().unwrap();
    let hello: serde_json::Value = match hello {
        WsMessage::Text(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("unexpected ws message: {other:?}"),
    };
    assert_eq!(hello["type"], "connected");

    // A checkout broadcasts a sale event.
    let input = sale_input(product_id, "1", TenderKind::Cash);
    edge.checkout(input, &MockTerminal::new()).await.unwrap();
    let event = ws.next().await.unwrap().unwrap();
    let event: serde_json::Value = match event {
        WsMessage::Text(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("unexpected ws message: {other:?}"),
    };
    assert_eq!(event["type"], "sale_completed");
    assert_eq!(event["doc_type"], "sale");
    server.abort();
}

#[tokio::test]
async fn till_open_close_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());
    // The body's cashier_id is ignored: the till belongs to the
    // session user. Send a different id on purpose.
    let stranger = Uuid::now_v7();
    let (status, body) = post_json(
        router.clone(),
        "/pos/tills/open",
        serde_json::json!({"cashier_id": stranger.to_string(), "opening_float": money_json("150.0000")}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cashier_id"], users.cashier.id().to_string());
    let till_id = body["id"].as_str().unwrap().to_string();

    // A second open till is a conflict.
    let (status, _) = post_json(
        router.clone(),
        "/pos/tills/open",
        serde_json::json!({"cashier_id": stranger.to_string(), "opening_float": money_json("0.0000")}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/close"),
        serde_json::json!({"counted_cash": money_json("370.0000")}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Expected cash: $150 float + $216.1088 cash sale.
    assert_eq!(body["expected_cash"]["amount"], "366.1088");
    assert_eq!(body["over_short"]["amount"], "3.8912");
    assert_eq!(body["sale_count"], 1);
    assert_eq!(body["gross_sales"]["amount"], "216.1088");
}

#[tokio::test]
async fn till_closeout_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());
    let manager = Some(users.manager.token.as_str());

    let (status, body) = post_json(
        router.clone(),
        "/pos/tills/open",
        serde_json::json!({"cashier_id": Uuid::now_v7().to_string(), "opening_float": money_json("150.0000")}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let till_id = body["id"].as_str().unwrap().to_string();

    let (status, _) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The payout-code list seeds the six standard codes.
    let (status, body) = get_json(router.clone(), "/pos/tills/payout-codes", cashier).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 6);
    let postage_id = body
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["code"] == "POSTAGE")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Payout + petty cash: expected cash is 150 + 216.1088
    // - 25 + 50 - 10 = 381.1088.
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/payouts"),
        serde_json::json!({
            "payout_code_id": postage_id,
            "amount": money_json("25.0000"),
            "payee": "Canada Post",
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/petty-cash"),
        serde_json::json!({
            "kind": "in",
            "amount": money_json("50.0000"),
            "description": "Float top-up from safe",
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/petty-cash"),
        serde_json::json!({
            "kind": "out",
            "amount": money_json("10.0000"),
            "description": "Coffee filters",
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // A payout over the cash on hand is a 400.
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/payouts"),
        serde_json::json!({
            "payout_code_id": postage_id,
            "amount": money_json("9999.0000"),
            "payee": "Too much",
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Close with a denomination count: 3x$100 + $50 + $20 +
    // $10 + $1 + 2x$0.05 = $381.10; retained float $150.
    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/close"),
        serde_json::json!({
            "counted_cash": money_json("381.1000"),
            "denominations": [
                {"denomination": "100", "count": 3},
                {"denomination": "50", "count": 1},
                {"denomination": "20", "count": 1},
                {"denomination": "10", "count": 1},
                {"denomination": "1", "count": 1},
                {"denomination": "0.05", "count": 2},
            ],
            "retained_float": money_json("150.0000"),
            "notes": "End of day",
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["expected_cash"]["amount"], "381.1088");
    assert_eq!(body["counted_cash"]["amount"], "381.1000");
    assert_eq!(body["over_short"]["amount"], "-0.0088");
    assert_eq!(body["total_payouts"]["amount"], "25.0000");
    assert_eq!(body["total_petty_cash_in"]["amount"], "50.0000");
    assert_eq!(body["total_petty_cash_out"]["amount"], "10.0000");
    assert_eq!(body["retained_float"]["amount"], "150.0000");
    assert_eq!(body["bank_deposit"]["amount"], "231.1000");
    assert_eq!(body["sale_count"], 1);

    // Close-out + deposit report read back (ReportView).
    let (status, body) = get_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/closeout"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["bank_deposit"]["amount"], "231.1000");
    assert_eq!(body["payouts"].as_array().unwrap().len(), 1);
    let (status, body) = get_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/deposit-report"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["bank_deposit"]["amount"], "231.1000");
    assert_eq!(body["payouts_by_code"][0]["code"], "POSTAGE");
    assert_eq!(body["payouts_by_code"][0]["total"]["amount"], "25.0000");
    // A payout on the closed till is a conflict.
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/tills/{till_id}/payouts"),
        serde_json::json!({
            "payout_code_id": postage_id,
            "amount": money_json("1.0000"),
            "payee": "Late",
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // No token at all is a 401.
    let (status, _) = get_json(router.clone(), "/pos/tills/closeouts", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bi_kpi_eco_inquiry_and_outbox_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());
    let manager = Some(users.manager.token.as_str());
    // One cash sale today: 2 x $100 = $200 subtotal, eco
    // $1.50, tax $14.6088, grand $216.1088.
    let (status, _) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let today = chrono::Utc::now().date_naive().to_string();
    let (status, body) = get_json(
        router.clone(),
        &format!("/bi/kpi?start={today}&end={today}&as_of={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sales"]["sale_count"], 1);
    assert_eq!(body["sales"]["gross_sales"]["amount"], "200.0000");
    assert_eq!(body["sales"]["net_sales"]["amount"], "200.0000");
    assert_eq!(body["sales"]["grand_total"]["amount"], "216.1088");
    // Margin: revenue 200, COGS 2 x 50 = 100, profit 100, 50%.
    assert_eq!(body["margin"]["revenue"]["amount"], "200.0000");
    assert_eq!(body["margin"]["cogs"]["amount"], "100.0000");
    assert_eq!(body["margin"]["gross_profit"]["amount"], "100.0000");
    assert_eq!(body["margin"]["margin_pct"], "50");
    // No AR activity and no formulas on this edge.
    assert_eq!(body["total_open_ar"]["amount"], "0.0000");
    assert_eq!(body["formulas"]["formulas_created"], 0);

    // Eco remittance as CSV: US-CA, architectural_paint, 1.50.
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/bi/eco?start={today}&end={today}&format=csv"))
                .header("authorization", format!("Bearer {}", users.manager.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let csv = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(csv.contains("US,CA,MAIN,architectural_paint,1,1,2,1.5000"));
    assert!(csv.contains("TOTAL,,,,,,,1.5000"));

    // Ad-hoc inquiry: the one sale, by product and by type.
    let (status, body) = get_json(
        router.clone(),
        &format!("/bi/inquiry?start={today}&end={today}&product_id={product_id}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["grand_total"]["amount"], "216.1088");
    let (status, body) = get_json(
        router.clone(),
        &format!("/bi/inquiry?start={today}&end={today}&doc_type=return"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.as_array().unwrap().is_empty());

    // No outbox directory configured on this edge: 404, not
    // an empty list.
    let (status, body) = get_json(router.clone(), "/bi/email-outbox", manager).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().unwrap().contains("no email outbox"));
}

// --- Decompile idea #13: slow-moving stock + inventory turns ----------

/// Seed a stocked product with one old receipt (no sales) so it
/// reads as dead stock as of today.
async fn seed_dead_stock_product(edge: &Edge, product_id: Uuid, sku: &str) {
    use rp_db::models::{InventoryLedgerEntry, Product};
    use rust_decimal::Decimal;
    use std::str::FromStr;
    let product = Product {
        id: product_id,
        org_id: edge.config().org_id,
        sku: sku.to_string(),
        manufacturer_code: None,
        name: sku.to_string(),
        department_id: Uuid::now_v7(),
        class_id: None,
        product_line_id: None,
        primary_vendor_id: None,
        product_type: "stock".to_string(),
        base_uom: "ea".to_string(),
        list_price: Decimal::from_str("100.0000").unwrap(),
        standard_cost: Decimal::from_str("50.0000").unwrap(),
        avg_cost: Decimal::from_str("50.0000").unwrap(),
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
    };
    rp_db::insert_product(edge.pool(), &product).await.unwrap();
    rp_db::insert_inventory_delta(
        edge.pool(),
        &InventoryLedgerEntry {
            id: Uuid::now_v7(),
            org_id: edge.config().org_id,
            store_id: edge.config().store_id,
            product_id,
            lot_number: None,
            delta_on_hand: Decimal::from_str("10").unwrap(),
            delta_committed: Decimal::ZERO,
            delta_on_order: Decimal::ZERO,
            delta_in_transit: Decimal::ZERO,
            unit_cost: Decimal::from_str("50.0000").unwrap(),
            reason_type: "receipt".to_string(),
            reference_id: Uuid::now_v7(),
            // Stocked 400 days ago, never sold: dead at the
            // default 12-month threshold.
            created_at: chrono::Utc::now() - chrono::Duration::days(400),
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn bi_slow_stock_over_http() {
    use rust_decimal::Decimal;
    use std::str::FromStr;
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());
    let manager = Some(users.manager.token.as_str());
    // The seeded product: 10 on hand today, then one cash sale of
    // 2 — current stock, last sale today.
    rp_db::insert_inventory_delta(
        edge.pool(),
        &rp_db::models::InventoryLedgerEntry {
            id: Uuid::now_v7(),
            org_id: edge.config().org_id,
            store_id: edge.config().store_id,
            product_id,
            lot_number: None,
            delta_on_hand: Decimal::from_str("10").unwrap(),
            delta_committed: Decimal::ZERO,
            delta_on_order: Decimal::ZERO,
            delta_in_transit: Decimal::ZERO,
            unit_cost: Decimal::from_str("50.0000").unwrap(),
            reason_type: "receipt".to_string(),
            reference_id: Uuid::now_v7(),
            created_at: chrono::Utc::now(),
        },
    )
    .await
    .unwrap();
    let (status, _) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // A second product stocked 400 days ago and never sold: dead.
    let dead_id = Uuid::from_u128(0x3001);
    seed_dead_stock_product(&edge, dead_id, "DEAD-HTTP-1").await;

    let today = chrono::Utc::now().date_naive().to_string();
    let (status, body) = get_json(
        router.clone(),
        &format!("/bi/slow-stock?as_of={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["as_of"], today);
    assert_eq!(body["slow_months"], 6);
    assert_eq!(body["dead_months"], 12);
    // One dead line (the 400-day-old stock), none slow.
    assert_eq!(body["slow_stock"].as_array().unwrap().len(), 1);
    assert_eq!(body["slow_stock"][0]["sku"], "DEAD-HTTP-1");
    assert_eq!(body["slow_stock"][0]["status"], "dead");
    assert_eq!(
        body["slow_stock"][0]["last_sale_date"],
        serde_json::Value::Null
    );
    assert_eq!(body["slow_stock"][0]["on_hand"], "10");
    assert_eq!(body["slow_stock"][0]["on_hand_value"]["amount"], "500.0000");
    assert_eq!(body["slow_stock"][0]["turns_12m"], "0");
    assert_eq!(body["summary"]["dead_count"], 1);
    assert_eq!(body["summary"]["slow_count"], 0);
    assert_eq!(body["summary"]["dead_value"]["amount"], "500.0000");
    assert_eq!(body["summary"]["total_on_hand_value"]["amount"], "900.0000");
    // Turns: both stocked lines, slowest (dead, 0x) first.
    assert_eq!(body["turns"].as_array().unwrap().len(), 2);
    assert_eq!(body["turns"][0]["sku"], "DEAD-HTTP-1");
    assert_eq!(body["turns"][1]["sku"], "BM-REGAL-1G");
    assert_eq!(body["turns"][1]["status"], "current");
    // Sold 2 @ cost 50 = COGS 100; avg value (0 + 400) / 2 = 200.
    assert_eq!(body["turns"][1]["turns_12m"], "0.5");

    // CSV download: the dead line, not the current one.
    let (status, _, csv) = get_raw(
        router.clone(),
        &format!("/bi/slow-stock?as_of={today}&format=csv"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(csv.starts_with("sku,name,on_hand,"));
    assert!(csv.contains("DEAD-HTTP-1"));
    assert!(!csv.contains("BM-REGAL-1G"));

    // Bad thresholds and bad months are 400s, not 500s.
    for query in [
        "/bi/slow-stock?slow_months=12&dead_months=6",
        "/bi/slow-stock?slow_months=0&dead_months=12",
        "/bi/slow-stock?slow_months=abc&dead_months=12",
        "/bi/slow-stock?as_of=not-a-date",
    ] {
        let (status, body) = get_json(router.clone(), query, manager).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "for {query}");
        assert!(!body["error"].as_str().unwrap().is_empty());
    }

    // Unauthenticated: the reports gate refuses without a token.
    let (status, _) = get_json(router.clone(), "/bi/slow-stock", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bi_credit_hold_over_http() {
    use rust_decimal::Decimal;
    use std::str::FromStr;
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let manager = Some(users.manager.token.as_str());
    // One held customer with a charge 90 days past due, plus the
    // seeded (non-held) portal customers, who must not appear.
    let customer_id = Uuid::from_u128(0x4000);
    rp_db::insert_customer(
        edge.pool(),
        &Customer {
            id: customer_id,
            org_id: edge.config().org_id,
            account_number: "HELD-HTTP-1".to_string(),
            customer_type: "contractor".to_string(),
            company_name: Some("Held Http Painting".to_string()),
            first_name: None,
            last_name: None,
            email: Some("held@example.com".to_string()),
            phone: Some("604-555-0100".to_string()),
            price_level_id: None,
            salesperson_id: None,
            tax_exempt_cert: None,
            tax_exempt_expires: None,
            charge_enabled: true,
            credit_limit: Decimal::from_str("5000.0000").unwrap(),
            payment_terms: "NET30".to_string(),
            terms_days: Some(30),
            finance_rate_pct_monthly: None,
            credit_hold: true,
            require_po_number: false,
            require_job_name: false,
            portal_enabled: false,
            address_line1: None,
            address_line2: None,
            city: None,
            province: None,
            postal_code: None,
            notes: None,
        },
    )
    .await
    .unwrap();
    let now = chrono::Utc::now();
    rp_db::insert_ar_entry(
        edge.pool(),
        &rp_db::models::ArLedgerEntry {
            id: Uuid::now_v7(),
            org_id: edge.config().org_id,
            store_id: edge.config().store_id,
            customer_id,
            job_id: None,
            entry_type: "charge".to_string(),
            reference_type: "transaction".to_string(),
            reference_id: Uuid::now_v7(),
            amount: Decimal::from_str("750.0000").unwrap(),
            due_date: Some((now - chrono::Duration::days(90)).date_naive()),
            statement_id: None,
            created_at: now - chrono::Duration::days(120),
        },
    )
    .await
    .unwrap();

    let today = now.date_naive().to_string();
    let (status, body) = get_json(
        router.clone(),
        &format!("/bi/credit-hold?as_of={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["as_of"], today);
    assert_eq!(body["customers"].as_array().unwrap().len(), 1);
    assert_eq!(body["customers"][0]["account_number"], "HELD-HTTP-1");
    assert_eq!(body["customers"][0]["balance"]["amount"], "750.0000");
    assert_eq!(body["customers"][0]["overdue"]["amount"], "750.0000");
    assert_eq!(
        body["customers"][0]["oldest_due_date"],
        (now - chrono::Duration::days(90)).date_naive().to_string()
    );
    assert_eq!(
        body["customers"][0]["available_credit"]["amount"],
        "4250.0000"
    );
    assert_eq!(body["summary"]["count"], 1);
    assert_eq!(body["summary"]["total_balance"]["amount"], "750.0000");
    assert_eq!(body["summary"]["total_overdue"]["amount"], "750.0000");

    // CSV download: header + the held row.
    let (status, disposition, csv) = get_raw(
        router.clone(),
        &format!("/bi/credit-hold?as_of={today}&format=csv"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        disposition
            .as_deref()
            .unwrap_or_default()
            .contains(&format!("credit-hold-{today}.csv")),
        "{disposition:?}"
    );
    assert!(csv.starts_with("account_number,company_name,"));
    assert!(csv.contains("HELD-HTTP-1"));
    assert!(csv.contains("held@example.com"));

    // Bad as_of is a 400, not a 500 or a silent default.
    let (status, body) =
        get_json(router.clone(), "/bi/credit-hold?as_of=not-a-date", manager).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body["error"].as_str().unwrap().is_empty());

    // ReportView gate: cashier and sales are refused, no token 401.
    for token in [users.cashier.token.as_str(), users.sales.token.as_str()] {
        let (status, _) = get_json(router.clone(), "/bi/credit-hold", Some(token)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _) = get_json(router.clone(), "/bi/credit-hold", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// --- Post-v1.4.4 roadmap item 2: accounting export + queued mail ---------

/// GET a route and return (status, content-disposition, body text).
async fn get_raw(
    router: Router,
    uri: &str,
    token: Option<&str>,
) -> (StatusCode, Option<String>, String) {
    let mut builder = Request::builder().uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = router
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        disposition,
        String::from_utf8(bytes.to_vec()).unwrap(),
    )
}

/// A minimal loopback SMTP server (same shape as rp-mail's own
/// test server): answers the EHLO / MAIL / RCPT / DATA conversation
/// and captures each delivered message.
async fn fake_smtp_server() -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let received_clone = received.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let received = received_clone.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = socket.into_split();
                let mut lines = BufReader::new(reader).lines();
                writer.write_all(b"220 fake-smtp ESMTP\r\n").await.unwrap();
                let mut in_data = false;
                let mut message = String::new();
                while let Ok(Some(line)) = lines.next_line().await {
                    if in_data {
                        if line == "." {
                            received.lock().unwrap().push(message.clone());
                            message.clear();
                            in_data = false;
                            writer.write_all(b"250 OK queued\r\n").await.unwrap();
                        } else {
                            message.push_str(&line);
                            message.push('\n');
                        }
                        continue;
                    }
                    let upper = line.to_ascii_uppercase();
                    if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                        writer
                            .write_all(b"250-fake-smtp\r\n250 8BITMIME\r\n")
                            .await
                            .unwrap();
                    } else if upper == "DATA" {
                        in_data = true;
                        writer
                            .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                            .await
                            .unwrap();
                    } else if upper == "QUIT" {
                        writer.write_all(b"221 Bye\r\n").await.unwrap();
                        break;
                    } else {
                        writer.write_all(b"250 OK\r\n").await.unwrap();
                    }
                }
            });
        }
    });
    (addr, received)
}

#[tokio::test]
async fn accounting_export_and_send_queued_mail_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());
    let manager = Some(users.manager.token.as_str());
    // One cash sale today: 2 x $100 = $200 subtotal, eco $1.50,
    // tax $14.6088, grand $216.1088; COGS 2 x $50 = $100.
    let (status, _) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let today = chrono::Utc::now().date_naive().to_string();

    // Daily-sales CSV: the real journal lines, as a download.
    let (status, disposition, csv) = get_raw(
        router.clone(),
        &format!("/bi/accounting-export?journal=daily-sales&format=csv&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        disposition.as_deref(),
        Some(&*format!(
            "attachment; filename=\"daily-sales-{today}-to-{today}.csv\""
        ))
    );
    assert!(csv.contains("Undeposited Funds,MAIN,216.1088"), "{csv}");
    assert!(csv.contains("Sales Income,MAIN,-200.0000"), "{csv}");
    assert!(csv.contains("Tax Payable,MAIN,-14.6088"), "{csv}");

    // Tax IIF: a balanced GENERAL JOURNAL that parses.
    let (status, _, iif) = get_raw(
        router.clone(),
        &format!("/bi/accounting-export?journal=tax&format=iif&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(iif.contains("GENERAL JOURNAL"), "{iif}");
    assert!(iif.contains("Tax Payable"), "{iif}");
    assert_eq!(
        rp_accounting::parse_iif_transactions(&iif).unwrap().len(),
        1
    );

    // COGS CSV: the sale consumed 2 units at $50.
    let (status, _, csv) = get_raw(
        router.clone(),
        &format!("/bi/accounting-export?journal=cogs&format=csv&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(csv.contains("Cost of Goods Sold,MAIN,100.0000"), "{csv}");

    // AR payments: no payments yet — header only, still 200.
    let (status, _, csv) = get_raw(
        router.clone(),
        &format!("/bi/accounting-export?journal=ar-payments&format=csv&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(csv.starts_with("id,org_id,store_id,customer_id"), "{csv}");

    // Unknown journal / format are 400s, not empty exports.
    let (status, _, _) = get_raw(
        router.clone(),
        &format!("/bi/accounting-export?journal=bogus&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = get_raw(
        router.clone(),
        &format!("/bi/accounting-export?journal=tax&format=xlsx&start={today}&end={today}"),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Reports routes need a ReportView role: no token is 401.
    let (status, _, _) = get_raw(
        router.clone(),
        &format!("/bi/accounting-export?journal=tax&start={today}&end={today}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Send queued mail with no outbox configured: 404, like the
    // GET endpoint.
    let (status, _) = post_json(
        router.clone(),
        "/bi/email-outbox/send",
        serde_json::json!({}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Queue one delivery, then send with SMTP unconfigured: 200,
    // smtp_configured false, entry stays queued.
    let dir = std::env::temp_dir().join(format!("rp-edge-mail-{}", Uuid::now_v7()));
    edge.set_email_outbox_dir(dir.clone());
    rp_reports::deliver_to_outbox(
        &dir,
        "kpi-dashboard",
        "manager@example.com",
        "KPI dashboard",
        chrono::Utc::now(),
        "kpi.pdf",
        b"%PDF-1.4 fake pdf",
    )
    .unwrap();
    let (status, body) = post_json(
        router.clone(),
        "/bi/email-outbox/send",
        serde_json::json!({}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["smtp_configured"], false);
    assert_eq!(body["sent"], 0);
    assert_eq!(
        rp_reports::read_outbox_manifest(&dir).unwrap()[0].status,
        "queued"
    );

    // Point the edge at a loopback SMTP server and send again:
    // the entry flips to sent and the server saw the message.
    let (addr, received) = fake_smtp_server().await;
    edge.set_smtp_config(Some(rp_mail::SmtpConfig {
        host: "127.0.0.1".to_string(),
        port: addr.port(),
        username: None,
        password: None,
        tls: rp_mail::SmtpTls::Off,
        from: "pos@example.com".to_string(),
    }));
    let (status, body) = post_json(
        router.clone(),
        "/bi/email-outbox/send",
        serde_json::json!({}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["smtp_configured"], true);
    assert_eq!(body["sent"], 1);
    assert!(body["failed"].as_array().unwrap().is_empty());
    let manifest = rp_reports::read_outbox_manifest(&dir).unwrap();
    assert_eq!(manifest[0].status, "sent");
    assert!(manifest[0].sent_at.is_some());
    let received = received.lock().unwrap();
    assert_eq!(received.len(), 1);
    assert!(
        received[0].contains("manager@example.com"),
        "{}",
        received[0]
    );
    assert!(received[0].contains("kpi.pdf"), "{}", received[0]);
    drop(received);
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Phase 7 exit tests (a)–(d) -------------------------------------

#[tokio::test]
async fn unauthenticated_protected_routes_are_401() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let router = edge.router();
    // No token at all, and a garbage token: both 401, never 403.
    for token in [None, Some("rsp_not-a-real-token")] {
        let (status, body) = get_json(router.clone(), "/pos/sync/state", token).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body["error"].as_str().unwrap().contains("session"));
        let (status, _) = post_json(
            router.clone(),
            "/pos/transactions",
            sale_body(product_id, "Cash"),
            token,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = post_json(
            router.clone(),
            "/pos/tills/open",
            serde_json::json!({"cashier_id": Uuid::now_v7().to_string(), "opening_float": money_json("0.0000")}),
            token,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    // Health stays public.
    let (status, _) = get_json(router, "/health", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn edge_login_logout_flow() {
    use rp_auth_http::test_support::{TEST_PASSWORD, seed_test_users};

    let edge = test_edge().await;
    let _ = seed_test_users(edge.pool(), edge.config().org_id).await;
    let router = edge.router();

    // Wrong password: generic 401, no hint about the account.
    let (status, body) = post_json(
        router.clone(),
        "/pos/auth/login",
        serde_json::json!({"email": "cashier@example.invalid", "password": "wrong password"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "invalid credentials");

    // Right password: a rsp_ token, role + expiry in the body.
    let (status, body) = post_json(
        router.clone(),
        "/pos/auth/login",
        serde_json::json!({"email": "cashier@example.invalid", "password": TEST_PASSWORD}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = body["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("rsp_"));
    assert_eq!(body["role"], "Cashier");
    assert!(body["expires_at"].is_string());
    assert!(body["customer_id"].is_null());

    // The token works on a protected route…
    let product_id = seed_product(&edge).await;
    let (status, _) = post_json(
        router.clone(),
        "/pos/carts/price-preview",
        sale_body(product_id, "Cash"),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // …logout revokes it…
    let (status, body) = post_json(
        router.clone(),
        "/pos/auth/logout",
        serde_json::json!({}),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["revoked"], true);

    // …and the revoked token is a 401 from then on.
    let (status, _) = post_json(
        router.clone(),
        "/pos/carts/price-preview",
        sale_body(product_id, "Cash"),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn account_theme_round_trip() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let router = edge.router();

    // No session: the preference is authenticated-only.
    let (status, _) = get_json(router.clone(), "/pos/auth/me/theme", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Fresh account: no pick yet.
    let (status, body) = get_json(
        router.clone(),
        "/pos/auth/me/theme",
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["theme"].is_null());

    // Save LCARS as the cashier; a second read (as if from another
    // till after sign-in) returns it.
    let (status, body) = put_json(
        router.clone(),
        "/pos/auth/me/theme",
        serde_json::json!({"theme": "lcars"}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["theme"], "lcars");
    let (status, body) = get_json(
        router.clone(),
        "/pos/auth/me/theme",
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["theme"], "lcars");

    // One account cannot see another's pick.
    let (status, body) = get_json(
        router.clone(),
        "/pos/auth/me/theme",
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["theme"].is_null());

    // Unknown ids are rejected, never stored.
    let (status, _) = put_json(
        router.clone(),
        "/pos/auth/me/theme",
        serde_json::json!({"theme": "not-a-theme"}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = get_json(
        router.clone(),
        "/pos/auth/me/theme",
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["theme"], "lcars");

    // Clearing the pick (null) falls back to the local choice.
    let (status, body) = put_json(
        router.clone(),
        "/pos/auth/me/theme",
        serde_json::json!({"theme": null}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["theme"].is_null());
}

#[tokio::test]
async fn edge_counter_switch_and_override_verify() {
    use rp_auth_http::test_support::{TEST_PIN, seed_test_users};

    let edge = test_edge().await;
    let users = seed_test_users(edge.pool(), edge.config().org_id).await;
    let router = edge.router();

    // PIN switch for the cashier: a live session, same role.
    let (status, body) = post_json(
        router.clone(),
        "/pos/auth/counter-switch",
        serde_json::json!({"email": "cashier@example.invalid", "pin": TEST_PIN}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["token"].as_str().unwrap().starts_with("rsp_"));
    assert_eq!(body["role"], "Cashier");

    // Wrong PIN: 401. No PIN at all: 400.
    let (status, _) = post_json(
        router.clone(),
        "/pos/auth/counter-switch",
        serde_json::json!({"email": "cashier@example.invalid", "pin": "9999"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = post_json(
        router.clone(),
        "/pos/auth/counter-switch",
        serde_json::json!({"email": "cashier@example.invalid"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Manager override with the manager's PIN: approved.
    let (status, body) = post_json(
        router.clone(),
        "/pos/auth/override-verify",
        serde_json::json!({"user_id": users.manager.id().to_string(), "pin": TEST_PIN, "reason_code": "price_below_floor"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["approved"], true);
    assert_eq!(body["approver_role"], "Manager");
    assert_eq!(body["method"], "pin");

    // A cashier cannot approve, even with a correct PIN.
    let (status, _) = post_json(
        router.clone(),
        "/pos/auth/override-verify",
        serde_json::json!({"user_id": users.cashier.id().to_string(), "pin": TEST_PIN, "reason_code": "price_below_floor"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Manager with a wrong PIN: generic 401.
    let (status, _) = post_json(
        router.clone(),
        "/pos/auth/override-verify",
        serde_json::json!({"user_id": users.manager.id().to_string(), "pin": "9999", "reason_code": "price_below_floor"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_token_is_401() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let product_id = seed_product(&edge).await;
    // Mint a session that expired a second ago.
    let (token, _) = rp_db::create_session(
        edge.pool(),
        &users.cashier.user,
        chrono::Duration::seconds(-1),
        None,
    )
    .await
    .unwrap();
    let (status, _) = post_json(
        edge.router(),
        "/pos/carts/price-preview",
        sale_body(product_id, "Cash"),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn portal_scope_is_enforced() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let a = users.customer_a;
    let b = users.customer_b;

    // Contractor A sees their own portal…
    let (status, body) = get_json(
        router.clone(),
        &format!("/portal/customers/{a}"),
        Some(&users.contractor_a.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["customer"]["id"], a.to_string());

    // …but not contractor B's (403, not 404)…
    let (status, _) = get_json(
        router.clone(),
        &format!("/portal/customers/{b}"),
        Some(&users.contractor_a.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = get_json(
        router.clone(),
        &format!("/portal/customers/{b}/statements"),
        Some(&users.contractor_a.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // …and staff may not use portal routes at all.
    let (status, _) = get_json(
        router.clone(),
        &format!("/portal/customers/{a}"),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // No token: 401, never 403.
    let (status, _) = get_json(router, &format!("/portal/customers/{a}"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// --- counter-UI wiring (spec §6.1) ---------------------------------

async fn seed_counter_customer(
    edge: &Edge,
    id: u128,
    account: &str,
    company: &str,
    price_level_id: Option<Uuid>,
) -> Uuid {
    let customer_id = Uuid::from_u128(id);
    rp_db::insert_customer(
        edge.pool(),
        &Customer {
            id: customer_id,
            org_id: Uuid::from_u128(0x2000),
            account_number: account.to_string(),
            customer_type: "contractor".to_string(),
            company_name: Some(company.to_string()),
            first_name: None,
            last_name: None,
            email: Some("shop@acme.example".to_string()),
            phone: Some("604-555-0100".to_string()),
            price_level_id,
            salesperson_id: None,
            tax_exempt_cert: None,
            tax_exempt_expires: None,
            charge_enabled: false,
            credit_limit: rust_decimal::Decimal::from(1000),
            payment_terms: "NET30".to_string(),
            terms_days: None,
            finance_rate_pct_monthly: None,
            credit_hold: false,
            require_po_number: false,
            require_job_name: false,
            portal_enabled: false,
            address_line1: None,
            address_line2: None,
            city: None,
            province: None,
            postal_code: None,
            notes: None,
        },
    )
    .await
    .unwrap();
    customer_id
}

/// Import the real Gennex black colorant SKU from the Benjamin
/// Moore price book (10005510, July 17 2026): quart, NET $39.34.
async fn import_gennex_black(edge: &Edge) {
    rp_db::import_products(
        edge.pool(),
        Uuid::from_u128(0x2000),
        None,
        &[rp_db::ImportProductRow {
            row: 2,
            sku: "0229S1-004".to_string(),
            name: "GENNEX WB CLRNT -BLACK".to_string(),
            category: "COLORANT".to_string(),
            line: "00229".to_string(),
            color: "".to_string(),
            size: "004".to_string(),
            upc: "".to_string(),
            msrp: "$45.00".to_string(),
            map: "$41.00".to_string(),
            net_price: "$39.34".to_string(),
            list_price: "$39.64".to_string(),
            brand_code: "BMC".to_string(),
            source_metadata: None,
        }],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn counter_product_search_returns_imported_real_sku() {
    let edge = test_edge().await;
    import_gennex_black(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());

    let (status, body) = get_json(router.clone(), "/pos/products/search?q=0229S1", cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1);
    let row = &body[0];
    assert_eq!(row["sku"], "0229S1-004");
    assert_eq!(row["name"], "GENNEX WB CLRNT -BLACK");
    assert_eq!(row["list_price"], "39.64");
    assert_eq!(row["standard_cost"], "39.34");
    assert_eq!(row["msrp"], "45.00");
    assert_eq!(row["map"], "41.00");
    assert_eq!(row["container_volume_ml"], 946);
    assert_eq!(row["on_hand"], "0");

    // Exact sku and exact barcode (a barcode is a SKU) agree.
    for query in ["sku=0229S1-004", "barcode=0229S1-004"] {
        let (status, body) = get_json(
            router.clone(),
            &format!("/pos/products/search?{query}"),
            cashier,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body.as_array().unwrap().len(), 1);
        assert_eq!(body[0]["sku"], "0229S1-004");
    }

    // Case-insensitive substring over the name.
    let (status, body) = get_json(router.clone(), "/pos/products/search?q=gennex", cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1);

    // No match is an empty array, not a 404.
    let (status, body) = get_json(
        router.clone(),
        "/pos/products/search?q=does-not-exist",
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn counter_price_levels_preview_applies_gold() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());
    let gold = rp_db::PRICE_LEVEL_GOLD_ID.to_string();

    // The four seeded levels, with the fixed UUIDs.
    let (status, body) = get_json(router.clone(), "/pricing/levels", cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 4);
    let by_code = |code: &str| {
        body.as_array()
            .unwrap()
            .iter()
            .find(|level| level["code"] == code)
            .unwrap()
            .clone()
    };
    assert_eq!(
        by_code("retail")["id"],
        rp_db::PRICE_LEVEL_RETAIL_ID.to_string()
    );
    assert_eq!(by_code("retail")["discount_pct"], "0");
    assert_eq!(by_code("gold")["id"], gold);
    assert_eq!(by_code("gold")["discount_pct"], "0.20");
    assert_eq!(by_code("ws")["discount_pct"], "0.25");
    assert_eq!(by_code("platinum")["discount_pct"], "0.30");

    // Explicit Gold on the preview: 2 x $100 x 0.8 = $160
    // subtotal; eco $1.50; tax 7.25% on $161.50 = $11.7088.
    let mut preview = sale_body(product_id, "Cash");
    preview["price_level_id"] = serde_json::json!(gold);
    let (status, body) =
        post_json(router.clone(), "/pos/carts/price-preview", preview, cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["subtotal"]["amount"], "160.0000");
    assert_eq!(body["eco_fee_total"]["amount"], "1.5000");
    assert_eq!(body["tax_total"]["amount"], "11.7088");
    assert_eq!(body["grand_total"]["amount"], "173.2088");

    // The customer's stored level applies when the sale names
    // no level of its own.
    let customer_id = seed_counter_customer(
        &edge,
        0x4000,
        "ACME-001",
        "Acme Painting",
        Some(rp_db::PRICE_LEVEL_GOLD_ID),
    )
    .await;
    let mut preview = sale_body(product_id, "Cash");
    preview["customer_id"] = serde_json::json!(customer_id.to_string());
    let (status, body) =
        post_json(router.clone(), "/pos/carts/price-preview", preview, cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["subtotal"]["amount"], "160.0000");
    assert_eq!(body["grand_total"]["amount"], "173.2088");
}

#[tokio::test]
async fn counter_visa_tender_records_brand_and_etransfer_has_no_surcharge() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());

    // Visa authorizes as a card (same 3% surcharge) but the
    // recorded tender stays Visa, never generic Card.
    let (status, body) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Visa"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["grand_total"]["amount"], "222.5921");
    assert_eq!(body["pos_fee_total"]["amount"], "6.4833");
    assert_eq!(body["payments"][0]["tender"], "Visa");
    let tx_id = body["transaction_id"].as_str().unwrap().to_string();

    let (status, body) = get_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["payments"][0]["tender"], "visa");
    assert_eq!(body["payments"][0]["amount"], "222.5921");
    assert!(body["payments"][0]["reference"].as_str().is_some());
    assert_eq!(
        body["lines"][0]["description"],
        "Regal Select Interior Gallon"
    );

    // E-Transfer: no provider call, no surcharge, the supplied
    // reference is recorded.
    let mut etransfer = sale_body(product_id, "ETransfer");
    etransfer["tenders"] = serde_json::json!([{
        "kind": "ETransfer",
        "amount": null,
        "reference": "REF-2026-001",
    }]);
    let (status, body) = post_json(router.clone(), "/pos/transactions", etransfer, cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["grand_total"]["amount"], "216.1088");
    assert_eq!(body["pos_fee_total"]["amount"], "0.0000");
    assert_eq!(body["payments"][0]["tender"], "ETransfer");
    assert_eq!(body["payments"][0]["reference"], "REF-2026-001");
    let tx_id = body["transaction_id"].as_str().unwrap().to_string();
    let (status, body) = get_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["payments"][0]["tender"], "etransfer");
    assert_eq!(body["payments"][0]["reference"], "REF-2026-001");

    // Unknown transaction: 404.
    let (status, _) = get_json(
        router.clone(),
        &format!("/pos/transactions/{}", Uuid::now_v7()),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn counter_invoice_returns_header_lines_and_totals() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());

    let mut sale = sale_body(product_id, "Visa");
    sale["job_name"] = serde_json::json!("Kitchen repaint");
    sale["po_number"] = serde_json::json!("PO-77");
    let (status, body) = post_json(router.clone(), "/pos/transactions", sale, cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tx_id = body["transaction_id"].as_str().unwrap().to_string();
    let doc_number = body["doc_number"].as_str().unwrap().to_string();

    let (status, body) = get_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/invoice"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["store_name"], "Test Paint Co");
    assert_eq!(body["doc_number"], doc_number);
    assert_eq!(body["invoice_number"], doc_number);
    assert_eq!(body["job_name"], "Kitchen repaint");
    assert_eq!(body["po_number"], "PO-77");
    assert_eq!(body["fulfilment_mode"], "counter");
    assert_eq!(body["lines"].as_array().unwrap().len(), 1);
    assert_eq!(body["lines"][0]["sku"], "BM-REGAL-1G");
    assert_eq!(body["lines"][0]["size_label"], "Gallon");
    assert_eq!(body["lines"][0]["line_total"], "200.0000");
    assert_eq!(body["tenders"][0]["label"], "Visa");
    assert_eq!(body["tenders"][0]["amount"], "222.5921");
    // US/CA store: no GST/PST split; the stored tax stands alone.
    assert_eq!(body["totals"]["subtotal"], "200.0000");
    assert_eq!(body["totals"]["eco_fee_total"], "1.5000");
    assert_eq!(body["totals"]["tax_total"], "14.6088");
    assert_eq!(body["totals"]["gst"], "0");
    assert_eq!(body["totals"]["pst"], "0");
    assert_eq!(body["totals"]["grand_total"], "222.5921");
    assert_eq!(body["totals"]["change_due"], "0");
    assert!(body["totals"]["charge"].is_null());
}

#[tokio::test]
async fn counter_customer_search_price_level_and_transactions() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    edge.set_payment_provider(Arc::new(MockTerminal::new()));
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());
    let customer_id = seed_counter_customer(&edge, 0x4000, "ACME-001", "Acme Painting", None).await;

    // Substring search over account, company and email.
    for query in ["acme", "ACME-001", "shop@acme"] {
        let (status, body) = get_json(
            router.clone(),
            &format!("/pos/customers/search?q={query}"),
            cashier,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body.as_array().unwrap().len(), 1);
        assert_eq!(body[0]["account_number"], "ACME-001");
        assert_eq!(body[0]["company_name"], "Acme Painting");
        assert!(body[0]["price_level_id"].is_null());
    }

    // Set the price level, then clear it again.
    let gold = rp_db::PRICE_LEVEL_GOLD_ID.to_string();
    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/customers/{customer_id}/price-level"),
        serde_json::json!({"price_level_id": gold}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["price_level_id"], gold);
    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/customers/{customer_id}/price-level"),
        serde_json::json!({"price_level_id": null}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["price_level_id"].is_null());

    // An unknown level is a 404, and so is an unknown customer.
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/customers/{customer_id}/price-level"),
        serde_json::json!({"price_level_id": Uuid::now_v7().to_string()}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = get_json(
        router.clone(),
        &format!("/pos/customers/{}", Uuid::now_v7()),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A sale for this customer shows up in their history, newest
    // first, with lines and payments embedded.
    let mut sale = sale_body(product_id, "Cash");
    sale["customer_id"] = serde_json::json!(customer_id.to_string());
    sale["job_name"] = serde_json::json!("Kitchen repaint");
    let (status, _) = post_json(router.clone(), "/pos/transactions", sale, cashier).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = get_json(
        router.clone(),
        &format!("/pos/customers/{customer_id}/transactions"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["job_name"], "Kitchen repaint");
    assert_eq!(body[0]["lines"].as_array().unwrap().len(), 1);
    assert_eq!(
        body[0]["lines"][0]["description"],
        "Regal Select Interior Gallon"
    );
    assert_eq!(body[0]["payments"].as_array().unwrap().len(), 1);
    assert_eq!(body[0]["payments"][0]["tender"], "cash");
}

#[tokio::test]
async fn counter_tint_formula_create_validates_colorants() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    import_gennex_black(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());

    let formula_body = |code: &str| {
        serde_json::json!({
            "customer_id": null,
            "job_id": null,
            "color_code": "CC-100",
            "color_name": "Test Blue",
            "base_product_id": product_id.to_string(),
            "container_volume_ml": 3785,
            "sheen": "Eggshell",
            "colorants": [{"code": code, "oz": "0.5", "shots": 0}],
        })
    };
    let (status, body) = post_json(
        router.clone(),
        "/pos/tinting/formulas",
        formula_body("S1"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["color_code_snapshot"], "CC-100");
    assert_eq!(body["color_name_snapshot"], "Test Blue");
    // 0.5 oz x $1.229375/fl oz, rounded to 4dp.
    assert_eq!(body["total_tint_cost"], "0.6147");

    // An unknown colorant code is a 400 naming the code.
    let (status, body) = post_json(
        router.clone(),
        "/pos/tinting/formulas",
        formula_body("ZZ"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap().contains("ZZ"), "{body}");
}

#[tokio::test]
async fn hardware_settings_endpoints_are_rbac_gated_and_round_trip() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let admin = Some(users.admin.token.as_str());
    let manager = Some(users.manager.token.as_str());
    let cashier = Some(users.cashier.token.as_str());

    // Read is Manager / Admin (`SyncIngest`): a cashier gets 403.
    let (status, _) = get_json(router.clone(), "/admin/hardware", cashier).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Fresh store: no saved row — everything blank, effective
    // provider is the mock default from env/defaults.
    let (status, body) = get_json(router.clone(), "/admin/hardware", manager).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["settings"]["receipt_printer_host"],
        serde_json::Value::Null
    );
    assert_eq!(
        body["settings"]["terminal_provider"],
        serde_json::Value::Null
    );
    assert_eq!(body["effective_terminal_provider"], "mock");
    assert_eq!(body["terminal_provider_source"], "default");
    assert_eq!(body["stripe_secret_configured"], false);
    assert_eq!(body["applied"], serde_json::Value::Null);

    // Write is Admin only (`SystemAdmin`): a manager gets 403.
    let save = serde_json::json!({
        "receipt_printer_host": "192.168.1.50",
        "receipt_printer_port": 9100,
        "zpl_printer_host": "192.168.1.51",
        "zpl_printer_port": 9100,
        "terminal_provider": "stripe_terminal",
        "terminal_reader_id": "tmr_FakeReader",
        "terminal_location_id": "tml_FakeLocation",
    });
    let (status, _) = post_json(router.clone(), "/admin/hardware", save.clone(), manager).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The Admin save persists, resolves saved-over-env, and
    // re-applies immediately: the outcome names the saved provider
    // and the installed printer targets. (No Stripe secret key is
    // set in this test env, so the stripe_terminal selection falls
    // back to Mock — loudly, in the note — and never attempts a
    // live call.)
    let (status, body) = post_json(router.clone(), "/admin/hardware", save, admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["settings"]["receipt_printer_host"], "192.168.1.50");
    assert_eq!(body["settings"]["receipt_printer_port"], 9100);
    assert_eq!(body["settings"]["zpl_printer_host"], "192.168.1.51");
    assert_eq!(body["settings"]["terminal_reader_id"], "tmr_FakeReader");
    // The *selection* is the saved stripe_terminal (source saved);
    // the *installed* provider is mock, because no Stripe secret
    // key is set — the fallback lives in `applied`, not in the
    // selection.
    assert_eq!(body["effective_terminal_provider"], "stripe_terminal");
    assert_eq!(body["terminal_provider_source"], "saved");
    assert_eq!(body["applied"]["terminal_provider"], "mock");
    assert_eq!(body["effective_terminal_reader_id"], "tmr_FakeReader");
    assert_eq!(body["terminal_reader_source"], "saved");
    assert_eq!(body["applied"]["fell_back_to_mock"], true);
    assert_eq!(body["applied"]["receipt_printer"], "192.168.1.50:9100");
    assert_eq!(body["applied"]["zpl_printer"], "192.168.1.51:9100");
    assert!(
        body["applied"]["note"].as_str().unwrap().contains("mock"),
        "{body}"
    );

    // A re-read shows the saved row.
    let (status, body) = get_json(router.clone(), "/admin/hardware", admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["settings"]["zpl_printer_host"], "192.168.1.51");
    assert_eq!(body["terminal_provider_source"], "saved");
}

#[tokio::test]
async fn hardware_settings_save_rejects_bad_values() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let admin = Some(users.admin.token.as_str());

    // Port outside 1-65535.
    let (status, body) = post_json(
        router.clone(),
        "/admin/hardware",
        serde_json::json!({"receipt_printer_host": "192.168.1.50", "receipt_printer_port": 70000}),
        admin,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap().contains("70000"), "{body}");

    // Host without its port: a half-configured target never installs.
    let (status, body) = post_json(
        router.clone(),
        "/admin/hardware",
        serde_json::json!({"receipt_printer_host": "192.168.1.50"}),
        admin,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // A scheme in the host: the port travels in its own field.
    let (status, body) = post_json(
        router.clone(),
        "/admin/hardware",
        serde_json::json!({"receipt_printer_host": "tcp://192.168.1.50", "receipt_printer_port": 9100}),
        admin,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // An unknown provider name.
    let (status, body) = post_json(
        router.clone(),
        "/admin/hardware",
        serde_json::json!({"terminal_provider": "square"}),
        admin,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap().contains("square"), "{body}");

    // None of the rejected saves persisted anything.
    let (status, body) = get_json(router.clone(), "/admin/hardware", admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["settings"]["receipt_printer_host"],
        serde_json::Value::Null
    );
    assert_eq!(
        body["settings"]["terminal_provider"],
        serde_json::Value::Null
    );
}

/// A second seeded product with a real UPC: list $45.99, so the
/// label barcode is the UPC (not the SKU fallback).
async fn seed_upc_product(edge: &Edge) -> Uuid {
    let product_id = Uuid::from_u128(0x3001);
    let product = Product {
        id: product_id,
        org_id: Uuid::from_u128(0x2000),
        sku: "BM-AURA-1G".to_string(),
        manufacturer_code: Some("BM".to_string()),
        name: "Aura Interior Gallon".to_string(),
        department_id: Uuid::now_v7(),
        class_id: None,
        product_line_id: None,
        primary_vendor_id: None,
        product_type: "paint_base".to_string(),
        base_uom: "gal".to_string(),
        list_price: Money::from_str_amount("45.9900", Currency::Usd)
            .unwrap()
            .amount(),
        standard_cost: Money::from_units(25, Currency::Usd).amount(),
        avg_cost: Money::from_units(25, Currency::Usd).amount(),
        min_margin_pct: None,
        sheen: Some("Matte".to_string()),
        paint_base_code: Some("1X".to_string()),
        container_volume_ml: Some(3785),
        eco_fee_category: Some("architectural_paint".to_string()),
        tax_class_id: Uuid::now_v7(),
        prompt_template_id: None,
        upc: Some("012345678905".to_string()),
        category: None,
        line_code: None,
        color_name: None,
        size_code: None,
        source_metadata: None,
        is_active: true,
        map: None,
        msrp: None,
    };
    rp_db::insert_product(edge.pool(), &product).await.unwrap();
    product_id
}

fn labels_body(product_id: Uuid, copies: u32) -> serde_json::Value {
    serde_json::json!({
        "items": [{"product_id": product_id.to_string(), "copies": copies}],
        "start_row": 1,
        "start_column": 1,
    })
}

#[tokio::test]
async fn barcode_labels_preview_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let upc_id = seed_upc_product(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();

    // No token → 401; Cashier holds neither InventoryView nor
    // InventoryAdjust → 403 on the preview.
    let (status, _) = post_json(
        router.clone(),
        "/inventory/labels/preview",
        labels_body(product_id, 1),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = post_json(
        router.clone(),
        "/inventory/labels/preview",
        labels_body(product_id, 1),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Manager: 2 copies of the no-UPC product + 1 of the UPC
    // product expands to 3 labels, in request order.
    let (status, body) = post_json(
        router.clone(),
        "/inventory/labels/preview",
        serde_json::json!({
            "items": [
                {"product_id": product_id.to_string(), "copies": 2},
                {"product_id": upc_id.to_string(), "copies": 1},
            ],
            "start_row": 1,
            "start_column": 1,
        }),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total_labels"], 3);
    assert_eq!(body["start_offset"], 0);
    let labels = body["labels"].as_array().unwrap();
    assert_eq!(labels.len(), 3);
    // No UPC → the barcode is the SKU; price is the list price.
    assert_eq!(labels[0]["sku"], "BM-REGAL-1G");
    assert_eq!(labels[0]["barcode"], "BM-REGAL-1G");
    assert_eq!(labels[0]["price"]["amount"], "100.0000");
    assert_eq!(labels[1]["sku"], "BM-REGAL-1G");
    // UPC product → the barcode is the UPC, ZPL is real rp-hw output.
    assert_eq!(labels[2]["sku"], "BM-AURA-1G");
    assert_eq!(labels[2]["barcode"], "012345678905");
    assert_eq!(labels[2]["price"]["amount"], "45.9900");
    let zpl = labels[2]["zpl"].as_str().unwrap();
    assert!(zpl.starts_with("^XA"), "{zpl}");
    assert!(zpl.contains("Aura Interior Gallon"), "{zpl}");
    assert!(zpl.contains("BM-AURA-1G"), "{zpl}");
    assert!(zpl.contains("$45.99"), "{zpl}");
    assert!(zpl.contains("^BCN,60,Y,N,N^FD012345678905^FS"), "{zpl}");

    // First-label position: row 2, column 2 skips 4 cells
    // ((2-1)*3 + (2-1)) on the first Avery sheet.
    let (status, body) = post_json(
        router.clone(),
        "/inventory/labels/preview",
        serde_json::json!({
            "items": [{"product_id": product_id.to_string(), "copies": 1}],
            "start_row": 2,
            "start_column": 2,
        }),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["start_offset"], 4);
    assert_eq!(body["total_labels"], 1);
}

#[tokio::test]
async fn barcode_labels_preview_rejects_bad_runs() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let token = Some(users.manager.token.as_str());

    // Unknown product → 404, nothing expanded.
    let (status, body) = post_json(
        router.clone(),
        "/inventory/labels/preview",
        labels_body(Uuid::now_v7(), 1),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Empty run, zero copies, 100 copies, out-of-range start cell.
    for bad in [
        serde_json::json!({"items": [], "start_row": 1, "start_column": 1}),
        labels_body(product_id, 0),
        labels_body(product_id, 100),
        serde_json::json!({
            "items": [{"product_id": product_id.to_string(), "copies": 1}],
            "start_row": 11, "start_column": 1,
        }),
        serde_json::json!({
            "items": [{"product_id": product_id.to_string(), "copies": 1}],
            "start_row": 1, "start_column": 4,
        }),
    ] {
        let (status, _) = post_json(router.clone(), "/inventory/labels/preview", bad, token).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // 301 labels (4 x 99 copies would be 396; use 4 items x 76)
    // exceeds the 300-label run cap.
    let many: Vec<serde_json::Value> = (0..4)
        .map(|_| serde_json::json!({"product_id": product_id.to_string(), "copies": 76}))
        .collect();
    let (status, body) = post_json(
        router.clone(),
        "/inventory/labels/preview",
        serde_json::json!({"items": many, "start_row": 1, "start_column": 1}),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap().contains("300"), "{body}");
}

#[tokio::test]
async fn barcode_labels_print_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let upc_id = seed_upc_product(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();

    // No label printer configured → 503 with a clear message,
    // never a pretend success.
    let (status, body) = post_json(
        router.clone(),
        "/inventory/labels/print",
        labels_body(product_id, 1),
        Some(&users.warehouse.token),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("no ZPL label printer configured"),
        "{body}"
    );

    // Cashier holds no InventoryAdjust → 403 on the print.
    let (status, _) = post_json(
        router.clone(),
        "/inventory/labels/print",
        labels_body(product_id, 1),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // With a capturing printer: the concatenated ZPL for both
    // labels lands on the printer, byte-real.
    let printer = Arc::new(CapturingPrinter::default());
    edge.set_zpl_printer(printer.clone());
    let (status, body) = post_json(
        router.clone(),
        "/inventory/labels/print",
        serde_json::json!({
            "items": [
                {"product_id": product_id.to_string(), "copies": 1},
                {"product_id": upc_id.to_string(), "copies": 1},
            ],
            "start_row": 1,
            "start_column": 1,
        }),
        Some(&users.warehouse.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["labels_printed"], 2);
    assert_eq!(body["printer"], "capturing-test-printer");
    let prints = printer.prints.lock().unwrap();
    assert_eq!(prints.len(), 1);
    let sent = String::from_utf8_lossy(&prints[0]);
    assert_eq!(sent.matches("^XA").count(), 2, "{sent}");
    assert!(sent.contains("BM-REGAL-1G"), "{sent}");
    assert!(sent.contains("$100.00"), "{sent}");
    assert!(sent.contains("012345678905"), "{sent}");
    assert!(sent.contains("$45.99"), "{sent}");
}

#[tokio::test]
async fn finance_charges_endpoints_run_preview_journal_and_settings() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let admin = Some(users.admin.token.as_str());
    let manager = Some(users.manager.token.as_str());
    let cashier = Some(users.cashier.token.as_str());

    // One charge account with a $500 charge 47 days past due as of
    // 2026-10-31, at its own 1.5%/month.
    let customer_id = Uuid::from_u128(0x4001);
    rp_db::insert_customer(
        edge.pool(),
        &Customer {
            id: customer_id,
            org_id: edge.config().org_id,
            account_number: "C-A".to_string(),
            customer_type: "contractor".to_string(),
            company_name: Some("C-A Painting".to_string()),
            first_name: None,
            last_name: None,
            email: None,
            phone: None,
            price_level_id: None,
            salesperson_id: None,
            tax_exempt_cert: None,
            tax_exempt_expires: None,
            charge_enabled: true,
            credit_limit: rust_decimal::Decimal::from(5000),
            payment_terms: "NET30".to_string(),
            terms_days: None,
            finance_rate_pct_monthly: Some(rust_decimal::Decimal::from_str_exact("1.5").unwrap()),
            credit_hold: false,
            require_po_number: false,
            require_job_name: false,
            portal_enabled: false,
            address_line1: None,
            address_line2: None,
            city: None,
            province: None,
            postal_code: None,
            notes: None,
        },
    )
    .await
    .unwrap();
    rp_db::insert_ar_entry(
        edge.pool(),
        &rp_db::models::ArLedgerEntry {
            id: Uuid::now_v7(),
            org_id: edge.config().org_id,
            store_id: edge.config().store_id,
            customer_id,
            job_id: None,
            entry_type: "charge".to_string(),
            reference_type: "transaction".to_string(),
            reference_id: Uuid::now_v7(),
            amount: rust_decimal::Decimal::from_str_exact("500.0000").unwrap(),
            due_date: Some(chrono::NaiveDate::from_ymd_opt(2026, 9, 14).unwrap()),
            statement_id: None,
            created_at: chrono::Utc.with_ymd_and_hms(2026, 8, 15, 0, 0, 0).unwrap(),
        },
    )
    .await
    .unwrap();

    // No token: 401, never 403.
    let (status, _) = get_json(
        router.clone(),
        "/ar/finance-charges/preview?as_of=2026-10-31",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A cashier holds no AR permissions at all.
    let (status, _) = get_json(
        router.clone(),
        "/ar/finance-charges/preview?as_of=2026-10-31",
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = post_json(
        router.clone(),
        "/ar/finance-charges/run",
        serde_json::json!({"as_of": "2026-10-31"}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Preview (Manager): $500 overdue at 1.5% = $7.50, would post.
    let (status, body) = get_json(
        router.clone(),
        "/ar/finance-charges/preview?as_of=2026-10-31",
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The test edge seeds other charge accounts too; find ours.
    let preview_len = body.as_array().unwrap().len();
    let ours = body
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account_number"] == "C-A")
        .expect("preview row for C-A");
    assert_eq!(ours["amount"]["amount"], "7.5000");
    assert!(ours["skipped_reason"].is_null());

    // A bad as-of date is a 400.
    let (status, _) = get_json(
        router.clone(),
        "/ar/finance-charges/preview?as_of=Oct",
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Run (Manager): posts the one charge; re-running the month posts nothing.
    let (status, body) = post_json(
        router.clone(),
        "/ar/finance-charges/run",
        serde_json::json!({"as_of": "2026-10-31"}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["posted"].as_array().unwrap().len(), 1);
    assert_eq!(body["posted"][0]["customer_id"], customer_id.to_string());
    assert_eq!(body["posted"][0]["amount"]["amount"], "7.5000");
    assert_eq!(body["skipped"], preview_len - 1);
    let (status, body) = post_json(
        router.clone(),
        "/ar/finance-charges/run",
        serde_json::json!({"as_of": "2026-10-31"}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["posted"].as_array().unwrap().len(), 0);
    assert_eq!(body["skipped"], preview_len);

    // Journal for October lists the posted charge.
    let (status, body) = get_json(
        router.clone(),
        "/ar/finance-charges?period=2026-10",
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ours = body
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account_number"] == "C-A")
        .expect("journal row for C-A");
    assert_eq!(ours["amount"]["amount"], "7.5000");

    // Settings: Manager reads the blank defaults; only Admin writes.
    let (status, body) = get_json(router.clone(), "/admin/finance-charge-settings", manager).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["default_rate_pct_monthly"].is_null());
    let (status, _) = post_json(
        router.clone(),
        "/admin/finance-charge-settings",
        serde_json::json!({"default_rate_pct_monthly": "2.0", "grace_days": 10}),
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = post_json(
        router.clone(),
        "/admin/finance-charge-settings",
        serde_json::json!({"default_rate_pct_monthly": "2.0", "grace_days": 10}),
        admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["default_rate_pct_monthly"], "2.0");
    assert_eq!(body["grace_days"], 10);

    // Validation: a 101% rate is a 400, and the saved value is unchanged.
    let (status, _) = post_json(
        router.clone(),
        "/admin/finance-charge-settings",
        serde_json::json!({"default_rate_pct_monthly": "101"}),
        admin,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = get_json(router.clone(), "/admin/finance-charge-settings", admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["default_rate_pct_monthly"], "2.0");
}
#[tokio::test]
async fn order_deposits_over_http() {
    let edge = test_edge().await;
    let users = seeded_users(&edge).await;
    let cashier = Some(users.cashier.token.as_str());
    let manager = Some(users.manager.token.as_str());
    let router = edge.router();

    // Seed one open special order ($500) straight into the DB.
    let order_id = Uuid::from_u128(0x3001);
    rp_db::insert_transaction(
        edge.pool(),
        &rp_db::models::Transaction {
            id: order_id,
            org_id: edge.config().org_id,
            store_id: edge.config().store_id,
            till_session_id: None,
            doc_number: "TX-000001".to_string(),
            doc_type: "order".to_string(),
            status: "open".to_string(),
            customer_id: None,
            job_id: None,
            po_number: None,
            job_name: None,
            salesperson_id: None,
            cashier_id: None,
            currency: "USD".to_string(),
            subtotal: rust_decimal::Decimal::from_str("500").unwrap(),
            tax_total: rust_decimal::Decimal::ZERO,
            eco_fee_total: rust_decimal::Decimal::ZERO,
            pos_fee_total: rust_decimal::Decimal::ZERO,
            grand_total: rust_decimal::Decimal::from_str("500").unwrap(),
            deposit_paid: rust_decimal::Decimal::ZERO,
            fulfillment_mode: "pickup".to_string(),
            scheduled_at: None,
            completed_at: None,
            created_at: chrono::Utc::now(),
        },
    )
    .await
    .unwrap();

    // No session: the deposit routes are authenticated.
    let (status, _) = get_json(
        router.clone(),
        &format!("/pos/orders/{order_id}/deposits"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Take a $100 cash deposit.
    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/orders/{order_id}/deposits"),
        serde_json::json!({"amount": "100", "tender": "cash"}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "held");
    assert_eq!(body["amount"], "100");
    assert_eq!(body["tender"], "cash");
    let deposit_id = body["id"].as_str().unwrap().to_string();

    // Over the balance due is a 400.
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/orders/{order_id}/deposits"),
        serde_json::json!({"amount": "400.0001", "tender": "cash"}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The open-orders list shows the reduced balance due.
    let (status, body) = get_json(router.clone(), "/pos/order-deposits/orders", cashier).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["balance_due"]["amount"], "400.0000");
    assert_eq!(body[0]["doc_number"], "TX-000001");

    // The ledger for the order shows the one deposit.
    let (status, body) = get_json(
        router.clone(),
        &format!("/pos/orders/{order_id}/deposits"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["deposits"].as_array().unwrap().len(), 1);

    // Refund it, then the balance due is whole again.
    let (status, body) = post_json(
        router.clone(),
        &format!("/pos/orders/{order_id}/deposits/{deposit_id}/refund"),
        serde_json::json!({}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "refunded");

    // The reconciliation (ReportView: manager) totals the order
    // with no money held against it any more.
    let (status, body) = get_json(
        router.clone(),
        "/reports/order-deposit-reconciliation",
        manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["order_count"], 1);
    assert_eq!(body["total_held"], "0");
    assert_eq!(body["total_balance_due"], "500");
    let (status, body) = get_json(router.clone(), "/reports/order-deposits", manager).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
}

// --- invoice history search + technical notes (Wave 4 #7) ----------

#[tokio::test]
async fn invoice_search_and_notes_over_http() {
    let edge = test_edge().await;
    let product_id = seed_product(&edge).await;
    let users = seeded_users(&edge).await;
    let router = edge.router();
    let cashier = Some(users.cashier.token.as_str());

    // One completed cash sale to search and annotate.
    let (status, body) = post_json(
        router.clone(),
        "/pos/transactions",
        sale_body(product_id, "Cash"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tx_id = body["transaction_id"].as_str().unwrap().to_string();

    // No token is a 401; warehouse/driver hold no PosCheckout.
    let (status, _) = get_json(router.clone(), "/pos/transactions/search", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for token in [&users.warehouse.token, &users.driver.token] {
        let (status, _) = get_json(
            router.clone(),
            "/pos/transactions/search",
            Some(token.as_str()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = post_json(
            router.clone(),
            &format!("/pos/transactions/{tx_id}/notes"),
            serde_json::json!({"body": "should not land"}),
            Some(token.as_str()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    // Cashier search: defaults find the completed sale by line
    // text, with summary fields and a zero note count.
    let (status, body) =
        get_json(router.clone(), "/pos/transactions/search?q=regal", cashier).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["page"], 1);
    assert_eq!(body["page_size"], 25);
    let row = &body["rows"][0];
    assert_eq!(row["id"], tx_id);
    assert_eq!(row["doc_type"], "sale");
    assert_eq!(row["status"], "completed");
    assert_eq!(row["grand_total"], "216.1088");
    assert_eq!(row["line_count"], 1);
    assert_eq!(row["note_count"], 0);
    let doc_number = row["doc_number"].as_str().unwrap().to_string();

    // Doc-number, amount-range and relative date filters.
    let today = chrono::Utc::now().date_naive();
    let day = |offset: i64| (today + chrono::Duration::days(offset)).format("%Y-%m-%d");
    for (uri, expected_total) in [
        (format!("/pos/transactions/search?q={doc_number}"), 1),
        (
            "/pos/transactions/search?amount_min=200&amount_max=300".to_string(),
            1,
        ),
        ("/pos/transactions/search?amount_min=300".to_string(), 0),
        (
            format!(
                "/pos/transactions/search?date_from={}&date_to={}",
                day(-1),
                day(1)
            ),
            1,
        ),
        (format!("/pos/transactions/search?date_from={}", day(2)), 0),
        ("/pos/transactions/search?doc_type=quote".to_string(), 0),
        (
            "/pos/transactions/search?doc_type=any&status=any".to_string(),
            1,
        ),
    ] {
        let (status, body) = get_json(router.clone(), &uri, cashier).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body["total"], expected_total, "{uri}");
    }

    // Malformed dates/amounts are a 400, not a silent default.
    for uri in [
        "/pos/transactions/search?date_from=not-a-date",
        "/pos/transactions/search?date_to=2026-13-40",
        "/pos/transactions/search?amount_min=lots",
        "/pos/transactions/search?amount_max=1.2.3",
    ] {
        let (status, _) = get_json(router.clone(), uri, cashier).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }

    // Invoice payload before the note: id present, no notes.
    let (status, before) = get_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/invoice"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["id"], tx_id);
    assert_eq!(before["notes"].as_array().unwrap().len(), 0);

    // Blank note 400; unknown transaction 404 (add and list).
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/notes"),
        serde_json::json!({"body": "   "}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let unknown = Uuid::now_v7();
    let (status, _) = post_json(
        router.clone(),
        &format!("/pos/transactions/{unknown}/notes"),
        serde_json::json!({"body": "orphan"}),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = get_json(
        router.clone(),
        &format!("/pos/transactions/{unknown}/notes"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Add a note: trimmed, authored by the session user even when
    // the body tries to name someone else.
    let (status, note) = post_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/notes"),
        serde_json::json!({
            "body": "  Tint matched to the 2024 batch.  ",
            "author_user_id": unknown.to_string(),
        }),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{note}");
    assert_eq!(note["body"], "Tint matched to the 2024 batch.");
    assert_eq!(note["transaction_id"], tx_id);
    assert_eq!(note["author_user_id"], users.cashier.id().to_string());
    assert!(note["author_name"].is_string(), "{note}");

    // List round-trips it; search now counts it.
    let (status, notes) = get_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/notes"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(notes.as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["id"], note["id"]);
    let (status, body) = get_json(router.clone(), "/pos/transactions/search", cashier).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["rows"][0]["note_count"], 1);

    // The note is embedded in the reprint payload and the totals
    // are byte-for-byte what they were before it.
    let (status, after) = get_json(
        router.clone(),
        &format!("/pos/transactions/{tx_id}/invoice"),
        cashier,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["notes"].as_array().unwrap().len(), 1);
    assert_eq!(after["notes"][0]["body"], "Tint matched to the 2024 batch.");
    assert_eq!(after["totals"], before["totals"]);
    assert_eq!(after["lines"], before["lines"]);
}
