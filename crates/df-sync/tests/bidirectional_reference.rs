//! Bidirectional reference sync tests (post-v1.2.9, roadmap item 5):
//! the sweep that enqueues local customer/product edits, the
//! newest-version-wins apply on both HQ backends, the conflict-safe
//! pull-apply on the edge, and the remote pull client against a
//! hand-rolled stub HQ (df-sync has no axum dev-dependency, so the
//! stub is a raw tokio TCP listener).

use std::str::FromStr;

use chrono::{TimeZone, Utc};
use df_db::models::{Customer, Organization, Product, Store};
use df_db::{Dialect, connect, migrate};
use df_sync::reference::{customer_snapshot, product_snapshot, with_version};
use df_sync::{
    ApplyReport, DbHq, DeltaBatch, HqSink, MemoryHq, Outbox, OutboxEntry, PullReport,
    ReferenceSnapshot, ReferenceSource, RemoteHq, apply_reference_pull, enqueue_reference_changes,
    list_reference_snapshots,
};
use rust_decimal::Decimal;
use sqlx::AnyPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

struct Seed {
    org_id: Uuid,
    store_id: Uuid,
    product_id: Uuid,
    customer_id: Uuid,
}

fn customer(seed: &Seed, company: &str) -> Customer {
    Customer {
        id: seed.customer_id,
        org_id: seed.org_id,
        account_number: "C-100".to_string(),
        customer_type: "contractor".to_string(),
        company_name: Some(company.to_string()),
        first_name: None,
        last_name: None,
        email: None,
        phone: None,
        price_level_id: None,
        salesperson_id: None,
        tax_exempt_cert: None,
        tax_exempt_expires: None,
        charge_enabled: true,
        credit_limit: dec("1000.0000"),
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

fn product(seed: &Seed, name: &str) -> Product {
    Product {
        id: seed.product_id,
        org_id: seed.org_id,
        sku: "BM-REGAL-1G".to_string(),
        manufacturer_code: Some("BM".to_string()),
        name: name.to_string(),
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
    }
}

async fn seed(pool: &AnyPool) -> Seed {
    let seed = Seed {
        org_id: Uuid::now_v7(),
        store_id: Uuid::now_v7(),
        product_id: Uuid::now_v7(),
        customer_id: Uuid::now_v7(),
    };
    df_db::insert_organization(
        pool,
        &Organization {
            id: seed.org_id,
            name: "Test Paint Co".to_string(),
            default_currency: "USD".to_string(),
            enabled_modules: serde_json::json!({}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    df_db::insert_store(
        pool,
        &Store {
            id: seed.store_id,
            org_id: seed.org_id,
            code: format!("MAIN-{}", seed.store_id),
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
    df_db::insert_product(pool, &product(&seed, "Regal Select Interior Gallon"))
        .await
        .unwrap();
    df_db::insert_customer(pool, &customer(&seed, "Acme Painting"))
        .await
        .unwrap();
    seed
}

async fn sqlite_pool() -> (AnyPool, Seed) {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    let seed = seed(&pool).await;
    (pool, seed)
}

fn versioned_customer(seed: &Seed, company: &str, ts: &str) -> ReferenceSnapshot {
    let version = Utc.from_utc_datetime(
        &chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M:%S").unwrap(),
    );
    ReferenceSnapshot {
        aggregate_type: "customer".to_string(),
        aggregate_id: seed.customer_id,
        version: Some(version),
        payload: with_version(customer_snapshot(&customer(seed, company)), version),
    }
}

fn reference_entry(
    seed: &Seed,
    aggregate_type: &str,
    id: Uuid,
    payload: serde_json::Value,
) -> OutboxEntry {
    OutboxEntry::new(seed.store_id, aggregate_type, id, payload)
}

// --- sweep -----------------------------------------------------------------

#[tokio::test]
async fn sweep_enqueues_new_rows_once_then_is_idempotent() {
    let (pool, seed) = sqlite_pool().await;
    // Both seeded rows have never been enqueued.
    assert_eq!(
        enqueue_reference_changes(&pool, seed.org_id, seed.store_id)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        Outbox::pending_count(&pool, seed.store_id).await.unwrap(),
        2
    );
    // A second sweep with no edits enqueues nothing.
    assert_eq!(
        enqueue_reference_changes(&pool, seed.org_id, seed.store_id)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn sweep_picks_up_a_later_edit() {
    let (pool, seed) = sqlite_pool().await;
    enqueue_reference_changes(&pool, seed.org_id, seed.store_id)
        .await
        .unwrap();
    let mut edited = customer(&seed, "Acme Painting");
    edited.company_name = Some("Acme Painting Ltd".to_string());
    df_db::update_customer(&pool, &edited).await.unwrap();
    assert_eq!(
        enqueue_reference_changes(&pool, seed.org_id, seed.store_id)
            .await
            .unwrap(),
        1
    );
    // And the enqueued payload carries the new name (the latest
    // customer entry — the first sweep's entry still holds the old
    // snapshot).
    let pending = Outbox::pending(&pool, seed.store_id, 10).await.unwrap();
    let entry = pending
        .iter()
        .rfind(|e| e.aggregate_type == "customer")
        .expect("customer entry");
    assert_eq!(
        entry.payload["company_name"].as_str(),
        Some("Acme Painting Ltd")
    );
}

// --- MemoryHq reference apply ----------------------------------------------

#[tokio::test]
async fn memory_hq_reference_newest_wins_and_loser_is_audited() {
    let (_pool, seed) = sqlite_pool().await;
    let hq = MemoryHq::new();
    let older = versioned_customer(&seed, "Acme Old", "2026-01-01 00:00:00");
    let newer = versioned_customer(&seed, "Acme New", "2026-02-01 00:00:00");
    let batch = |snap: &ReferenceSnapshot| {
        DeltaBatch::new(
            seed.store_id,
            vec![reference_entry(
                &seed,
                "customer",
                snap.aggregate_id,
                snap.payload.clone(),
            )],
        )
    };
    let report: ApplyReport = hq.apply_batch(&batch(&newer)).await.unwrap();
    assert_eq!(report.applied, 1);
    assert_eq!(report.conflicts, 0);
    assert_eq!(
        hq.reference_customer(seed.customer_id).unwrap().1["company_name"].as_str(),
        Some("Acme New")
    );
    // The older snapshot loses, the row is untouched, and the loser
    // is kept for audit.
    let report: ApplyReport = hq.apply_batch(&batch(&older)).await.unwrap();
    assert_eq!(report.applied, 1);
    assert_eq!(report.conflicts, 0);
    assert_eq!(
        hq.reference_customer(seed.customer_id).unwrap().1["company_name"].as_str(),
        Some("Acme New")
    );
    assert_eq!(hq.reference_audit().len(), 1);
    assert!(hq.reference_audit()[0].contains("superseded by"));
    assert!(hq.reference_audit()[0].contains("customer"));
    // Pull listing sees the newest version.
    let listed = hq.list_reference("customer").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].payload["company_name"].as_str(), Some("Acme New"));
}

// --- DbHq reference apply ---------------------------------------------------

#[tokio::test]
async fn db_hq_reference_newest_wins_and_loser_is_audited_sqlite() {
    let (pool, seed) = sqlite_pool().await;
    let hq = DbHq::new(pool.clone());
    let newer = versioned_customer(&seed, "Acme New", "2026-02-01 00:00:00");
    let older = versioned_customer(&seed, "Acme Old", "2026-01-01 00:00:00");
    let batch = |snap: &ReferenceSnapshot| {
        DeltaBatch::new(
            seed.store_id,
            vec![reference_entry(
                &seed,
                "customer",
                snap.aggregate_id,
                snap.payload.clone(),
            )],
        )
    };
    let report = hq.apply_batch(&batch(&newer)).await.unwrap();
    assert_eq!(report.applied, 1);
    assert_eq!(report.conflicts, 0);
    assert_eq!(
        df_db::get_customer(&pool, seed.customer_id)
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Acme New")
    );
    let report = hq.apply_batch(&batch(&older)).await.unwrap();
    assert_eq!(report.applied, 1);
    assert_eq!(report.conflicts, 0);
    assert_eq!(
        df_db::get_customer(&pool, seed.customer_id)
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Acme New")
    );
    // The loser is recorded in sync_conflicts for triage (one row,
    // keyed by the losing entry's id).
    let conflicts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sync_conflicts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(conflicts, 1);
    let listed = list_reference_snapshots(&pool, seed.org_id, "customer")
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].payload["company_name"].as_str(), Some("Acme New"));
}

// --- pull-apply on the edge -------------------------------------------------

#[tokio::test]
async fn pull_apply_inserts_skips_dirty_and_reasserts_conflicts() {
    let (pool, seed) = sqlite_pool().await;
    // 1. Missing locally -> inserted.
    let missing_id = Uuid::now_v7();
    let mut missing = customer(&seed, "New From HQ");
    missing.id = missing_id;
    // account_number is unique per org — the seed already holds C-100.
    missing.account_number = "C-101".to_string();
    let missing_snap = ReferenceSnapshot {
        aggregate_type: "customer".to_string(),
        aggregate_id: missing_id,
        version: None,
        payload: customer_snapshot(&missing),
    };
    // 2. Identical to local -> skipped.
    let identical_snap = ReferenceSnapshot {
        aggregate_type: "customer".to_string(),
        aggregate_id: seed.customer_id,
        version: None,
        payload: customer_snapshot(&customer(&seed, "Acme Painting")),
    };
    // 3. HQ has a newer version of a clean row -> replaced. (The
    // sweep below stamps the local snapshot with "now", so the HQ
    // version must be later than the test run's date.)
    let mut prod = product(&seed, "Regal Select Interior Gallon");
    prod.name = "Regal Select Exterior Gallon".to_string();
    let prod_version: chrono::DateTime<Utc> = Utc.from_utc_datetime(
        &chrono::NaiveDateTime::parse_from_str("2027-03-01 00:00:00", "%Y-%m-%d %H:%M:%S").unwrap(),
    );
    let newer_prod_snap = ReferenceSnapshot {
        aggregate_type: "product".to_string(),
        aggregate_id: seed.product_id,
        version: Some(prod_version),
        payload: with_version(product_snapshot(&prod), prod_version),
    };
    // First sweep the seeded rows so the pull knows the local
    // product row is clean (an enqueued snapshot exists).
    enqueue_reference_changes(&pool, seed.org_id, seed.store_id)
        .await
        .unwrap();

    let report: PullReport = apply_reference_pull(
        &pool,
        seed.org_id,
        seed.store_id,
        &[missing_snap, identical_snap, newer_prod_snap],
    )
    .await
    .unwrap();
    assert_eq!(report.applied, 2);
    assert_eq!(report.identical, 1);
    assert_eq!(report.skipped_dirty, 0);
    assert_eq!(report.conflicts, 0);
    assert_eq!(
        df_db::get_customer(&pool, missing_id)
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("New From HQ")
    );
    assert_eq!(
        df_db::get_product(&pool, seed.product_id)
            .await
            .unwrap()
            .name,
        "Regal Select Exterior Gallon"
    );

    // 4. A dirty local row (edited after its last-enqueued
    // snapshot) is NEVER overwritten, even by a newer HQ version.
    let mut dirty = customer(&seed, "Acme Painting");
    dirty.company_name = Some("Acme Local Edit".to_string());
    df_db::update_customer(&pool, &dirty).await.unwrap();
    let hq_newer = versioned_customer(&seed, "Acme HQ Newer", "2026-04-01 00:00:00");
    let report: PullReport = apply_reference_pull(
        &pool,
        seed.org_id,
        seed.store_id,
        std::slice::from_ref(&hq_newer),
    )
    .await
    .unwrap();
    assert_eq!(report.applied, 0);
    assert_eq!(report.skipped_dirty, 1);
    assert_eq!(
        df_db::get_customer(&pool, seed.customer_id)
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Acme Local Edit")
    );

    // 5. A clean row with an HQ version older than the local
    // snapshot but different content is a genuine conflict: the
    // local row is kept and re-asserted for the next push.
    enqueue_reference_changes(&pool, seed.org_id, seed.store_id)
        .await
        .unwrap();
    let hq_older = versioned_customer(&seed, "Acme HQ Older", "2026-01-15 00:00:00");
    let report: PullReport = apply_reference_pull(
        &pool,
        seed.org_id,
        seed.store_id,
        std::slice::from_ref(&hq_older),
    )
    .await
    .unwrap();
    assert_eq!(report.conflicts, 1);
    assert_eq!(
        df_db::get_customer(&pool, seed.customer_id)
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Acme Local Edit")
    );
    // The re-assertion is enqueued directly by the pull (not left
    // for the next sweep), so a fresh sweep finds nothing new — but
    // the outbox now holds a customer entry carrying the local row.
    assert_eq!(
        enqueue_reference_changes(&pool, seed.org_id, seed.store_id)
            .await
            .unwrap(),
        0
    );
    let pending = Outbox::pending(&pool, seed.store_id, 20).await.unwrap();
    let reasserted = pending
        .iter()
        .rfind(|e| e.aggregate_type == "customer")
        .expect("re-asserted customer entry");
    assert_eq!(
        reasserted.payload["company_name"].as_str(),
        Some("Acme Local Edit")
    );
}

// --- RemoteHq pull against a stub server ------------------------------------

/// Minimal HTTP/1.1 stub: answers every GET with the same JSON body.
/// The handler reads one request, writes `Connection: close` + the
/// body, and closes — reqwest opens a fresh connection per request.
async fn run_stub_server(body: String) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let mut request = Vec::new();
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) => return,
                        Ok(n) => {
                            request.extend_from_slice(&buf[..n]);
                            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => return,
                    }
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.flush().await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn remote_hq_pull_reference_reads_stub_server() {
    let (pool, seed) = sqlite_pool().await;
    let _ = pool;
    let snap = versioned_customer(&seed, "Acme From HQ", "2026-02-01 00:00:00");
    let body = serde_json::to_string(&vec![snap]).unwrap();
    let addr = run_stub_server(body).await;
    let remote = RemoteHq::new(format!("http://{addr}"), "dfs_test-token".to_string());
    let snapshots = remote.pull_reference("customer").await.unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].aggregate_id, seed.customer_id);
    assert_eq!(
        snapshots[0].payload["company_name"].as_str(),
        Some("Acme From HQ")
    );
}
