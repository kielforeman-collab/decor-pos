//! SQLite tests for invoice history search + technical notes
//! (Wave 4 #7, migration `0031_invoice_notes`).
//!
//! Covers: the default filter (sales + returns, completed) and
//! its explicit overrides (including `any`), free-form `q` across
//! doc number / job / PO / customer fields / line description /
//! product SKU+name+UPC, customer + date + amount-range filters,
//! pagination totals, store scoping, and the note insert/list
//! round-trip. All dates are relative to now — never hardcoded.

use chrono::{DateTime, Duration, Utc};
use rp_db::models::{Customer, InvoiceNote, Product, Transaction, TransactionLine};
use rp_db::{Dialect, TransactionSearchFilter, connect, migrate};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

async fn test_pool() -> rp_db::AnyPool {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    pool
}

fn customer(org_id: Uuid, account: &str) -> Customer {
    Customer {
        id: Uuid::now_v7(),
        org_id,
        account_number: account.to_string(),
        customer_type: "contractor".to_string(),
        company_name: None,
        first_name: None,
        last_name: None,
        email: None,
        phone: None,
        price_level_id: None,
        salesperson_id: None,
        tax_exempt_cert: None,
        tax_exempt_expires: None,
        charge_enabled: true,
        credit_limit: dec("10000.0000"),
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
    }
}

fn product(org_id: Uuid, sku: &str, name: &str, upc: Option<&str>) -> Product {
    Product {
        id: Uuid::now_v7(),
        org_id,
        sku: sku.to_string(),
        manufacturer_code: None,
        name: name.to_string(),
        department_id: Uuid::now_v7(),
        class_id: None,
        product_line_id: None,
        primary_vendor_id: None,
        product_type: "paint_base".to_string(),
        base_uom: "gal".to_string(),
        list_price: dec("64.9900"),
        standard_cost: dec("38.5000"),
        avg_cost: dec("38.5000"),
        min_margin_pct: None,
        sheen: None,
        paint_base_code: None,
        container_volume_ml: Some(3785),
        eco_fee_category: None,
        tax_class_id: Uuid::now_v7(),
        prompt_template_id: None,
        upc: upc.map(str::to_string),
        category: None,
        line_code: None,
        color_name: None,
        size_code: None,
        source_metadata: None,
        is_active: true,
        map: None,
        msrp: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn transaction(
    org_id: Uuid,
    store_id: Uuid,
    doc_number: &str,
    doc_type: &str,
    status: &str,
    customer_id: Option<Uuid>,
    grand_total: &str,
    created_at: DateTime<Utc>,
) -> Transaction {
    Transaction {
        id: Uuid::now_v7(),
        org_id,
        store_id,
        till_session_id: None,
        doc_number: doc_number.to_string(),
        doc_type: doc_type.to_string(),
        status: status.to_string(),
        customer_id,
        job_id: None,
        po_number: None,
        job_name: None,
        salesperson_id: None,
        cashier_id: None,
        currency: "CAD".to_string(),
        subtotal: dec(grand_total),
        tax_total: dec("0"),
        eco_fee_total: dec("0"),
        pos_fee_total: dec("0"),
        grand_total: dec(grand_total),
        deposit_paid: dec("0"),
        fulfillment_mode: "counter".to_string(),
        scheduled_at: None,
        completed_at: Some(created_at),
        created_at,
    }
}

fn line(transaction_id: Uuid, product_id: Uuid, description: &str) -> TransactionLine {
    TransactionLine {
        id: Uuid::now_v7(),
        transaction_id,
        line_no: 1,
        product_id,
        description: description.to_string(),
        qty: dec("1"),
        uom_code: "gal".to_string(),
        unit_price: dec("64.9900"),
        base_unit_cost: dec("38.5000"),
        tint_unit_cost: dec("0"),
        discount_amount: dec("0"),
        tax_amount: dec("0"),
        eco_fee_amount: dec("0"),
        line_total: dec("64.9900"),
        tint_formula_id: None,
        prompts_json: serde_json::json!({}),
        vertical_spec_json: serde_json::json!({}),
        linked_po_line_id: None,
        fulfilled_qty: dec("1"),
    }
}

struct Seed {
    org_id: Uuid,
    store_id: Uuid,
    harbour_id: Uuid,
    jane_id: Uuid,
    /// INV-1001: the recent harbour sale with job/PO/notes.
    recent_sale_id: Uuid,
}

/// Seed two customers, two products and seven transactions (one at
/// another store). Default-filter history for the store is, newest
/// first: INV-1001 (1h ago), INV-1003 return (2d), INV-1002 (10d),
/// INV-1007 walk-in (40d). INV-1004 is a quote, INV-1005 voided.
async fn seed(pool: &rp_db::AnyPool) -> Seed {
    let org_id = Uuid::now_v7();
    let store_id = Uuid::now_v7();
    let other_store_id = Uuid::now_v7();
    let now = Utc::now();

    let mut harbour = customer(org_id, "C-100");
    harbour.company_name = Some("Harbour Painting Co".to_string());
    harbour.email = Some("paint@harbour.example".to_string());
    harbour.phone = Some("604-555-0100".to_string());
    rp_db::insert_customer(pool, &harbour).await.unwrap();

    let mut jane = customer(org_id, "C-200");
    jane.first_name = Some("Jane".to_string());
    jane.last_name = Some("Doe".to_string());
    rp_db::insert_customer(pool, &jane).await.unwrap();

    let regal = product(
        org_id,
        "BM-REGAL-1G",
        "Regal Select Interior Gallon",
        Some("012345678905"),
    );
    rp_db::insert_product(pool, &regal).await.unwrap();
    let sunwash = product(org_id, "SUN-EXT-QT", "Sunwash Exterior Quart", None);
    rp_db::insert_product(pool, &sunwash).await.unwrap();

    let mut recent = transaction(
        org_id,
        store_id,
        "INV-1001",
        "sale",
        "completed",
        Some(harbour.id),
        "250.0000",
        now - Duration::hours(1),
    );
    recent.job_name = Some("Marina condos".to_string());
    recent.po_number = Some("PO-77".to_string());
    rp_db::insert_transaction(pool, &recent).await.unwrap();
    rp_db::insert_transaction_line(
        pool,
        &line(recent.id, regal.id, "Regal Select tinted HC-172"),
    )
    .await
    .unwrap();

    let older = transaction(
        org_id,
        store_id,
        "INV-1002",
        "sale",
        "completed",
        Some(jane.id),
        "80.0000",
        now - Duration::days(10),
    );
    rp_db::insert_transaction(pool, &older).await.unwrap();
    rp_db::insert_transaction_line(pool, &line(older.id, sunwash.id, "Sunwash Exterior Quart"))
        .await
        .unwrap();

    let returned = transaction(
        org_id,
        store_id,
        "INV-1003",
        "return",
        "completed",
        Some(harbour.id),
        "40.0000",
        now - Duration::days(2),
    );
    rp_db::insert_transaction(pool, &returned).await.unwrap();
    rp_db::insert_transaction_line(pool, &line(returned.id, regal.id, "Regal Select return"))
        .await
        .unwrap();

    let quote = transaction(
        org_id,
        store_id,
        "INV-1004",
        "quote",
        "open",
        Some(harbour.id),
        "999.0000",
        now,
    );
    rp_db::insert_transaction(pool, &quote).await.unwrap();

    let voided = transaction(
        org_id,
        store_id,
        "INV-1005",
        "sale",
        "voided",
        Some(harbour.id),
        "250.0000",
        now,
    );
    rp_db::insert_transaction(pool, &voided).await.unwrap();

    let other_store = transaction(
        org_id,
        other_store_id,
        "INV-1006",
        "sale",
        "completed",
        Some(harbour.id),
        "250.0000",
        now,
    );
    rp_db::insert_transaction(pool, &other_store).await.unwrap();

    let walk_in = transaction(
        org_id,
        store_id,
        "INV-1007",
        "sale",
        "completed",
        None,
        "120.5000",
        now - Duration::days(40),
    );
    rp_db::insert_transaction(pool, &walk_in).await.unwrap();
    rp_db::insert_transaction_line(
        pool,
        &line(walk_in.id, regal.id, "Regal Select Interior Gallon"),
    )
    .await
    .unwrap();

    // Two technical notes on the recent sale, oldest first.
    for (offset, body) in [
        (30, "Tint matched to the 2024 batch."),
        (10, "Customer warned the sheen will flash."),
    ] {
        rp_db::insert_invoice_note(
            pool,
            &InvoiceNote {
                id: Uuid::now_v7(),
                org_id,
                store_id,
                transaction_id: recent.id,
                author_user_id: Uuid::now_v7(),
                body: body.to_string(),
                created_at: now - Duration::minutes(offset),
            },
        )
        .await
        .unwrap();
    }

    Seed {
        org_id,
        store_id,
        harbour_id: harbour.id,
        jane_id: jane.id,
        recent_sale_id: recent.id,
    }
}

async fn search(
    pool: &rp_db::AnyPool,
    store_id: Uuid,
    filter: TransactionSearchFilter,
) -> (Vec<String>, i64) {
    let (rows, total) = rp_db::search_transactions_page(pool, store_id, &filter, 1, 25)
        .await
        .unwrap();
    (rows.iter().map(|r| r.doc_number.clone()).collect(), total)
}

fn q_filter(q: &str) -> TransactionSearchFilter {
    TransactionSearchFilter {
        q: Some(q.to_string()),
        ..Default::default()
    }
}

#[tokio::test]
async fn defaults_show_completed_sales_and_returns_newest_first() {
    let pool = test_pool().await;
    let seed = seed(&pool).await;

    let (rows, total) = rp_db::search_transactions_page(
        &pool,
        seed.store_id,
        &TransactionSearchFilter::default(),
        1,
        25,
    )
    .await
    .unwrap();
    assert_eq!(total, 4);
    let docs: Vec<&str> = rows.iter().map(|r| r.doc_number.as_str()).collect();
    assert_eq!(docs, ["INV-1001", "INV-1003", "INV-1002", "INV-1007"]);

    let recent = &rows[0];
    assert_eq!(recent.id, seed.recent_sale_id);
    assert_eq!(recent.customer_id, Some(seed.harbour_id));
    assert_eq!(recent.customer_name.as_deref(), Some("Harbour Painting Co"));
    assert_eq!(recent.customer_account_number.as_deref(), Some("C-100"));
    assert_eq!(recent.grand_total, dec("250.0000"));
    assert_eq!(recent.line_count, 1);
    assert_eq!(recent.note_count, 2);

    // Walk-in: no customer fields, person name composes for Jane.
    assert_eq!(rows[2].customer_name.as_deref(), Some("Jane Doe"));
    assert_eq!(rows[3].customer_id, None);
    assert_eq!(rows[3].customer_name, None);
    assert_eq!(rows[3].note_count, 0);
}

#[tokio::test]
async fn q_matches_customer_doc_job_po_line_and_product() {
    let pool = test_pool().await;
    let seed = seed(&pool).await;

    for (q, expected) in [
        ("harbour", vec!["INV-1001", "INV-1003"]),       // company
        ("C-200", vec!["INV-1002"]),                     // account
        ("jane", vec!["INV-1002"]),                      // first name
        ("paint@harbour", vec!["INV-1001", "INV-1003"]), // email
        ("555-0100", vec!["INV-1001", "INV-1003"]),      // phone
        ("inv-1002", vec!["INV-1002"]),                  // doc number
        ("marina", vec!["INV-1001"]),                    // job name
        ("po-77", vec!["INV-1001"]),                     // PO number
        ("hc-172", vec!["INV-1001"]),                    // line description
        ("sun-ext", vec!["INV-1002"]),                   // product SKU
        ("sunwash", vec!["INV-1002"]),                   // product name
        ("012345678905", vec!["INV-1001", "INV-1003", "INV-1007"]), // UPC
        // LIKE wildcards in the query are literals, not patterns.
        ("INV_1001", vec![]),
        ("100%", vec![]),
        ("no-such-thing", vec![]),
    ] {
        let (docs, total) = search(&pool, seed.store_id, q_filter(q)).await;
        assert_eq!(docs, expected, "q={q:?}");
        assert_eq!(total, expected.len() as i64, "q={q:?}");
    }
}

#[tokio::test]
async fn customer_date_and_amount_filters() {
    let pool = test_pool().await;
    let seed = seed(&pool).await;
    let today = Utc::now().date_naive();
    // Handler-style bounds: from = day 00:00 UTC inclusive,
    // to = day-after 00:00 UTC exclusive.
    let day_start = |offset: i64| format!("{}T00:00:00+00:00", today + Duration::days(offset));

    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            customer_id: Some(seed.jane_id),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1002"]);

    // Last five days: the recent sale and the return.
    let (docs, total) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            date_from: Some(day_start(-5)),
            date_to: Some(day_start(1)),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1001", "INV-1003"]);
    assert_eq!(total, 2);

    // Everything before five days ago.
    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            date_to: Some(day_start(-5)),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1002", "INV-1007"]);

    // Amount range is inclusive at both ends.
    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            amount_min: Some(dec("120.50")),
            amount_max: Some(dec("250")),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1001", "INV-1007"]);

    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            amount_min: Some(dec("251")),
            ..Default::default()
        },
    )
    .await;
    assert!(docs.is_empty());

    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            amount_max: Some(dec("80")),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1003", "INV-1002"]);
}

#[tokio::test]
async fn pagination_reports_total_and_pages_do_not_overlap() {
    let pool = test_pool().await;
    let seed = seed(&pool).await;
    let filter = TransactionSearchFilter::default();

    let (page1, total1) = rp_db::search_transactions_page(&pool, seed.store_id, &filter, 1, 2)
        .await
        .unwrap();
    let (page2, total2) = rp_db::search_transactions_page(&pool, seed.store_id, &filter, 2, 2)
        .await
        .unwrap();
    let (page3, total3) = rp_db::search_transactions_page(&pool, seed.store_id, &filter, 3, 2)
        .await
        .unwrap();
    assert_eq!((total1, total2, total3), (4, 4, 4));
    let docs = |rows: &[rp_db::TransactionSearchRow]| {
        rows.iter()
            .map(|r| r.doc_number.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(docs(&page1), ["INV-1001", "INV-1003"]);
    assert_eq!(docs(&page2), ["INV-1002", "INV-1007"]);
    assert!(page3.is_empty());
}

#[tokio::test]
async fn doc_type_and_status_overrides_reach_quotes_and_voids() {
    let pool = test_pool().await;
    let seed = seed(&pool).await;

    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            doc_type: Some("quote".to_string()),
            status: Some("any".to_string()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1004"]);

    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            status: Some("voided".to_string()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1005"]);

    let (docs, _) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            doc_type: Some("return".to_string()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(docs, ["INV-1003"]);

    // `any`/`any` reaches everything at this store — and only
    // this store (INV-1006 lives elsewhere).
    let (docs, total) = search(
        &pool,
        seed.store_id,
        TransactionSearchFilter {
            doc_type: Some("any".to_string()),
            status: Some("any".to_string()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(total, 6);
    assert!(!docs.iter().any(|d| d == "INV-1006"));
}

#[tokio::test]
async fn notes_round_trip_oldest_first() {
    let pool = test_pool().await;
    let seed = seed(&pool).await;

    let notes = rp_db::list_invoice_notes(&pool, seed.recent_sale_id)
        .await
        .unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].body, "Tint matched to the 2024 batch.");
    assert_eq!(notes[1].body, "Customer warned the sheen will flash.");
    assert_eq!(notes[0].org_id, seed.org_id);
    assert_eq!(notes[0].store_id, seed.store_id);
    assert_eq!(notes[0].transaction_id, seed.recent_sale_id);

    // A transaction with no notes lists empty, not an error.
    let none = rp_db::list_invoice_notes(&pool, Uuid::now_v7())
        .await
        .unwrap();
    assert!(none.is_empty());
}
