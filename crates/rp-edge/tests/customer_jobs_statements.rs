//! Post-v1.2.9 roadmap item #3: contractor jobs CRUD + month-end
//! AR statement runs, at the Edge-method level and over the real
//! `Edge::router()` (jobs under `CustomerManage`, statement run
//! under `ArStatementRun`, statement reads under `ArView`).
//!
//! The statement PDF assertions need a real Typst binary
//! (resolved the same way as production: `RP_TYPST_BIN`, `typst`
//! on `PATH`, then `~/workspace/tools/typst/`).

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{NaiveDate, TimeZone, Utc};
use rp_auth_http::test_support::{SeededUsers, seed_test_users};
use rp_db::models::{ArLedgerEntry, Customer, Organization, Store};
use rp_domain::{Currency, Money};
use rp_edge::customers::{CustomerJobInput, CustomerJobUpdate};
use rp_edge::{Edge, EdgeConfig};
use rust_decimal::Decimal;
use serde_json::json;
use std::str::FromStr;
use tower::ServiceExt;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn money(s: &str) -> Money {
    Money::from_str_amount(s, Currency::Usd).unwrap()
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

const STORE_ID: u128 = 0x5100;
const ORG_ID: u128 = 0x5200;
const OTHER_ORG_ID: u128 = 0x5300;
const CUSTOMER_A: u128 = 0x5401;

fn charge_customer(id: Uuid, org_id: Uuid, number: &str) -> Customer {
    Customer {
        id,
        org_id,
        account_number: number.to_string(),
        customer_type: "contractor".to_string(),
        company_name: Some(format!("{number} Painting")),
        first_name: None,
        last_name: None,
        email: None,
        phone: None,
        price_level_id: None,
        salesperson_id: None,
        tax_exempt_cert: None,
        tax_exempt_expires: None,
        charge_enabled: true,
        credit_limit: dec("5000"),
        payment_terms: "NET30".to_string(),
        terms_days: None,
        finance_rate_pct_monthly: Some(dec("1.500")),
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

async fn test_edge() -> Edge {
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
    edge
}

async fn seed_customer_a(edge: &Edge) {
    rp_db::insert_customer(
        edge.pool(),
        &charge_customer(Uuid::from_u128(CUSTOMER_A), Uuid::from_u128(ORG_ID), "C-A"),
    )
    .await
    .unwrap();
}

fn job_input(code: &str, name: &str) -> CustomerJobInput {
    CustomerJobInput {
        job_code: code.to_string(),
        job_name: name.to_string(),
        ..Default::default()
    }
}

// --- HTTP helpers (same shape as customer_setup.rs) -------------------------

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
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn get_json(edge: &Edge, uri: &str, token: Option<&str>) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().uri(uri).method("GET");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = edge
        .router()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn get_bytes(
    edge: &Edge,
    uri: &str,
    token: Option<&str>,
) -> (StatusCode, Option<String>, Vec<u8>) {
    let mut builder = Request::builder().uri(uri).method("GET");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = edge
        .router()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, content_type, bytes)
}

async fn seeded_edge() -> (Edge, SeededUsers) {
    let edge = test_edge().await;
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    (edge, users)
}

// --- Edge-method tests: jobs ------------------------------------------------

#[tokio::test]
async fn jobs_crud_round_trip() {
    let edge = test_edge().await;
    seed_customer_a(&edge).await;
    let customer_id = Uuid::from_u128(CUSTOMER_A);

    // Blank code / name are rejected.
    assert!(
        edge.create_customer_job(customer_id, job_input("", "No Code"))
            .await
            .is_err()
    );
    assert!(
        edge.create_customer_job(customer_id, job_input("J-1", "  "))
            .await
            .is_err()
    );

    let job_b = edge
        .create_customer_job(customer_id, job_input("J-2", "Second job"))
        .await
        .unwrap();
    let job_a = edge
        .create_customer_job(
            customer_id,
            CustomerJobInput {
                site_address_json: Some(json!("12 Oak St")),
                ..job_input("J-1", "First job")
            },
        )
        .await
        .unwrap();
    assert!(job_a.is_active);
    assert_eq!(job_a.site_address_json, json!("12 Oak St"));

    // Duplicate code for the same customer is rejected.
    let err = edge
        .create_customer_job(customer_id, job_input("J-1", "Copy"))
        .await
        .expect_err("duplicate job code must be rejected");
    assert!(err.to_string().contains("already exists"), "{err}");

    // Listed by job code.
    let jobs = edge.list_customer_jobs(customer_id).await.unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].job_code, "J-1");
    assert_eq!(jobs[1].job_code, "J-2");

    // Partial update: rename + deactivate; a code change to a
    // sibling's code is rejected.
    let updated = edge
        .update_customer_job(
            job_a.id,
            CustomerJobUpdate {
                job_name: Some("First job — renamed".to_string()),
                is_active: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.job_name, "First job — renamed");
    assert!(!updated.is_active);
    assert_eq!(updated.job_code, "J-1");
    let err = edge
        .update_customer_job(
            job_a.id,
            CustomerJobUpdate {
                job_code: Some("J-2".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect_err("code clash on update must be rejected");
    assert!(err.to_string().contains("already exists"), "{err}");

    // Delete the unused job; the deleted row is gone.
    edge.delete_customer_job(job_b.id).await.unwrap();
    assert!(
        rp_db::get_customer_job(edge.pool(), job_b.id)
            .await
            .is_err()
    );
    assert_eq!(edge.list_customer_jobs(customer_id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn jobs_reject_unknown_and_foreign_customers() {
    let edge = test_edge().await;
    seed_customer_a(&edge).await;

    // Unknown customer: 404-style NotFound (surfaced as
    // `EdgeError::Db(NotFound)` — `err_response` maps both
    // variants to HTTP 404, same as the other Edge methods).
    let err = edge
        .list_customer_jobs(Uuid::now_v7())
        .await
        .expect_err("unknown customer must be rejected");
    assert!(
        matches!(
            err,
            rp_edge::EdgeError::NotFound(_) | rp_edge::EdgeError::Db(rp_db::DbError::NotFound(_))
        ),
        "{err}"
    );

    // Customer from another org: same 404 (no org leak).
    let foreign = Uuid::now_v7();
    rp_db::insert_customer(
        edge.pool(),
        &charge_customer(foreign, Uuid::from_u128(OTHER_ORG_ID), "C-X"),
    )
    .await
    .unwrap();
    let err = edge
        .create_customer_job(foreign, job_input("J-1", "Foreign"))
        .await
        .expect_err("foreign-org customer must be rejected");
    assert!(matches!(err, rp_edge::EdgeError::NotFound(_)), "{err}");
    // And its jobs are not listable through this edge either.
    let err = edge
        .list_customer_jobs(foreign)
        .await
        .expect_err("foreign-org list must be rejected");
    assert!(matches!(err, rp_edge::EdgeError::NotFound(_)), "{err}");
}

#[tokio::test]
async fn job_delete_blocked_when_ar_ledger_references_it() {
    let edge = test_edge().await;
    seed_customer_a(&edge).await;
    let customer_id = Uuid::from_u128(CUSTOMER_A);
    let job = edge
        .create_customer_job(customer_id, job_input("J-1", "Has ledger"))
        .await
        .unwrap();

    rp_db::insert_ar_entry(
        edge.pool(),
        &ArLedgerEntry {
            id: Uuid::now_v7(),
            org_id: Uuid::from_u128(ORG_ID),
            store_id: Uuid::from_u128(STORE_ID),
            customer_id,
            job_id: Some(job.id),
            entry_type: "charge".to_string(),
            reference_type: "transaction".to_string(),
            reference_id: Uuid::now_v7(),
            amount: dec("100.0000"),
            due_date: Some(date(2026, 11, 4)),
            statement_id: None,
            created_at: Utc.with_ymd_and_hms(2026, 10, 5, 0, 0, 0).unwrap(),
        },
    )
    .await
    .unwrap();

    let err = edge
        .delete_customer_job(job.id)
        .await
        .expect_err("referenced job must not delete");
    assert!(err.to_string().contains("AR ledger"), "{err}");
    // Deactivation is the supported path instead.
    let deactivated = edge
        .update_customer_job(
            job.id,
            CustomerJobUpdate {
                is_active: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!deactivated.is_active);
}

// --- Edge-method tests: statements -------------------------------------------

fn ar_entry(
    org_id: Uuid,
    customer_id: Uuid,
    kind: &str,
    amount: &str,
    due: Option<NaiveDate>,
    created: chrono::DateTime<Utc>,
) -> ArLedgerEntry {
    ArLedgerEntry {
        id: Uuid::now_v7(),
        org_id,
        store_id: Uuid::from_u128(STORE_ID),
        customer_id,
        job_id: None,
        entry_type: kind.to_string(),
        reference_type: "transaction".to_string(),
        reference_id: Uuid::now_v7(),
        amount: dec(amount),
        due_date: due,
        statement_id: None,
        created_at: created,
    }
}

async fn seed_october_ledger(edge: &Edge) {
    // Account A: $400 Aug charge, $150 Oct payment (allocated),
    // $300 Oct charge — the same figures as ar_statement_batch.
    let a = Uuid::from_u128(CUSTOMER_A);
    let org_id = Uuid::from_u128(ORG_ID);
    let old_charge = ar_entry(
        org_id,
        a,
        "charge",
        "400.0000",
        Some(date(2026, 9, 14)),
        Utc.with_ymd_and_hms(2026, 8, 15, 0, 0, 0).unwrap(),
    );
    rp_db::insert_ar_entry(edge.pool(), &old_charge)
        .await
        .unwrap();
    let payment = ar_entry(
        org_id,
        a,
        "payment",
        "-150.0000",
        None,
        Utc.with_ymd_and_hms(2026, 10, 20, 0, 0, 0).unwrap(),
    );
    rp_db::insert_ar_entry(edge.pool(), &payment).await.unwrap();
    rp_db::insert_ar_allocation(
        edge.pool(),
        &rp_db::models::ArAllocation {
            id: Uuid::now_v7(),
            payment_entry_id: payment.id,
            charge_entry_id: old_charge.id,
            allocated_amount: dec("150.0000"),
            created_at: Utc.with_ymd_and_hms(2026, 10, 20, 0, 0, 0).unwrap(),
        },
    )
    .await
    .unwrap();
    rp_db::insert_ar_entry(
        edge.pool(),
        &ar_entry(
            org_id,
            a,
            "charge",
            "300.0000",
            Some(date(2026, 11, 4)),
            Utc.with_ymd_and_hms(2026, 10, 5, 0, 0, 0).unwrap(),
        ),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn statement_run_renders_real_pdf_and_preview_round_trips() {
    let edge = test_edge().await;
    seed_customer_a(&edge).await;
    seed_october_ledger(&edge).await;
    let customer_id = Uuid::from_u128(CUSTOMER_A);

    // Preview before the batch ran: 404.
    let err = edge
        .statement_preview(customer_id, "2026-10")
        .await
        .expect_err("preview before the batch must be 404");
    assert!(matches!(err, rp_edge::EdgeError::NotFound(_)), "{err}");

    // Run the batch: one statement (only one charge account),
    // closing 553.75 (400 + 300 − 150 + 3.75 finance charge),
    // with a real PDF rendered.
    let summary = edge.run_statement_batch("2026-10").await.unwrap();
    assert_eq!(summary.period, "2026-10");
    assert_eq!(summary.period_start, date(2026, 10, 1));
    assert_eq!(summary.period_end, date(2026, 10, 31));
    assert_eq!(summary.statements.len(), 1);
    let entry = &summary.statements[0];
    assert_eq!(entry.customer_id, customer_id);
    assert_eq!(entry.account_number, "C-A");
    assert_eq!(entry.closing_balance, money("553.75"));
    assert!(entry.error.is_none(), "render failed: {:?}", entry.error);
    let pdf_len = entry.pdf_bytes.expect("PDF must render");
    assert!(pdf_len > 0);
    let sha = entry.pdf_sha256.clone().expect("PDF hash must record");
    assert_eq!(sha.len(), 64);

    // The frozen row carries the hash.
    let rows = edge
        .list_statements_for_customer(customer_id)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].pdf_sha256.as_deref(), Some(sha.as_str()));

    // Download renders the same statement again — a real PDF.
    // (Typst embeds a timestamp, so a re-render is not
    // byte-identical to the run's render and the hash differs;
    // what must hold is that each render is a real PDF and the
    // row records the latest render's hash.)
    let (pdf, pdf_sha, filename) = edge.statement_pdf(customer_id, "2026-10").await.unwrap();
    assert!(pdf.starts_with(b"%PDF"), "download must be a real PDF");
    assert!(!pdf.is_empty());
    assert_eq!(pdf_sha.len(), 64);
    assert_eq!(filename, "C-A-2026-10.pdf");
    let rows = edge
        .list_statements_for_customer(customer_id)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].pdf_sha256.as_deref(), Some(pdf_sha.as_str()));

    // Preview rebuilds the frozen statement from the row: the
    // identity holds and the lines are the three October entries.
    let preview = edge
        .statement_preview(customer_id, "2026-10")
        .await
        .unwrap();
    assert!(preview.check_identity().is_ok());
    assert_eq!(preview.closing_balance, money("553.75"));
    assert_eq!(preview.lines.len(), 3);

    // Re-run: same statement id, same figures, no second finance
    // charge.
    let rerun = edge.run_statement_batch("2026-10").await.unwrap();
    assert_eq!(rerun.statements.len(), 1);
    assert_eq!(rerun.statements[0].statement_id, entry.statement_id);
    assert_eq!(rerun.statements[0].closing_balance, money("553.75"));
    let finance = rp_db::list_ar_entries_for_customer(edge.pool(), customer_id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.entry_type == "finance_charge")
        .collect::<Vec<_>>();
    assert_eq!(finance.len(), 1, "no double-posted finance charge");
}

#[tokio::test]
async fn statement_period_validation() {
    let edge = test_edge().await;
    for bad in ["2026-13", "2026-00", "2026-1", "Oct 2026", "2026/10", ""] {
        let err = edge
            .run_statement_batch(bad)
            .await
            .expect_err("bad period must be rejected");
        assert!(
            matches!(err, rp_edge::EdgeError::InvalidInput(_)),
            "{bad}: {err}"
        );
    }
}

// --- HTTP tests: jobs --------------------------------------------------------

#[tokio::test]
async fn jobs_http_crud_and_rbac() {
    let (edge, users) = seeded_edge().await;
    seed_customer_a(&edge).await;
    let customer_id = Uuid::from_u128(CUSTOMER_A);
    let list_uri = format!("/pos/customers/{customer_id}/jobs");

    // 401 unauthenticated.
    let (status, _) = get_json(&edge, &list_uri, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 403 Warehouse (no CustomerManage).
    let (status, _) = post_json(
        &edge,
        &list_uri,
        json!({"job_code": "J-1", "job_name": "Nope"}),
        Some(&users.warehouse.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Cashier holds CustomerManage: create + list work.
    let (status, created) = post_json(
        &edge,
        &list_uri,
        json!({"job_code": "J-1", "job_name": "Kitchen reno", "site_address_json": "12 Oak St"}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["job_code"], "J-1");
    assert_eq!(created["site_address_json"], "12 Oak St");
    let job_id = created["id"].as_str().unwrap().to_string();

    let (status, jobs) = get_json(&edge, &list_uri, Some(&users.cashier.token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(jobs.as_array().unwrap().len(), 1);

    // Duplicate code over HTTP: 400.
    let (status, _) = post_json(
        &edge,
        &list_uri,
        json!({"job_code": "J-1", "job_name": "Copy"}),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Update (manager) then delete.
    let (status, updated) = post_json(
        &edge,
        &format!("/pos/customers/jobs/{job_id}/update"),
        json!({"job_name": "Kitchen reno — revised"}),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["job_name"], "Kitchen reno — revised");

    let (status, deleted) = post_json(
        &edge,
        &format!("/pos/customers/jobs/{job_id}/delete"),
        json!({}),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["deleted"], true);

    let (status, jobs) = get_json(&edge, &list_uri, Some(&users.manager.token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(jobs.as_array().unwrap().len(), 0);
}

// --- HTTP tests: statements --------------------------------------------------

#[tokio::test]
async fn statements_http_run_preview_and_pdf_download() {
    let (edge, users) = seeded_edge().await;
    seed_customer_a(&edge).await;
    seed_october_ledger(&edge).await;
    let customer_id = Uuid::from_u128(CUSTOMER_A);

    // 401 unauthenticated on the run.
    let (status, _) = post_json(
        &edge,
        "/ar/statements/run",
        json!({"period": "2026-10"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 403 Cashier (no ArStatementRun).
    let (status, _) = post_json(
        &edge,
        "/ar/statements/run",
        json!({"period": "2026-10"}),
        Some(&users.cashier.token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Manager runs the batch.
    let (status, summary) = post_json(
        &edge,
        "/ar/statements/run",
        json!({"period": "2026-10"}),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["period"], "2026-10");
    let mine = summary["statements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["customer_id"] == customer_id.to_string())
        .expect("batch must include C-A");
    assert_eq!(mine["closing_balance"]["amount"], "553.7500");
    assert!(mine["pdf_bytes"].as_u64().unwrap() > 0);

    // SalesAssociate holds ArView: preview + list + PDF download.
    let preview_uri = format!("/ar/statements/preview?customer_id={customer_id}&period=2026-10");
    let (status, preview) = get_json(&edge, &preview_uri, Some(&users.sales.token)).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["closing_balance"]["amount"], "553.7500");
    assert_eq!(preview["lines"].as_array().unwrap().len(), 3);

    let list_uri = format!("/ar/statements?customer_id={customer_id}");
    let (status, rows) = get_json(&edge, &list_uri, Some(&users.sales.token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows.as_array().unwrap().len(), 1);

    let pdf_uri = format!("/ar/statements/pdf?customer_id={customer_id}&period=2026-10");
    let (status, content_type, pdf) = get_bytes(&edge, &pdf_uri, Some(&users.sales.token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("application/pdf"));
    assert!(pdf.starts_with(b"%PDF"), "download must be a real PDF");

    // Cashier (no ArView) cannot preview.
    let (status, _) = get_json(&edge, &preview_uri, Some(&users.cashier.token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Bad period over HTTP: 400.
    let (status, _) = post_json(
        &edge,
        "/ar/statements/run",
        json!({"period": "2026-13"}),
        Some(&users.manager.token),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
