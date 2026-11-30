//! Local multi-edge burn-in (post-v1.3.0, roadmap item 4): two
//! file-backed edges sharing one DB-backed HQ (`DbHq` over a
//! SQLite pool — the closest this VM gets to the PostgreSQL HQ;
//! the live multi-machine burn-in against Postgres + two edge
//! hosts is still outstanding, see plan.md item 4).
//!
//! Verifies: edge A → HQ → edge B customer/product replication,
//! edge B → HQ → edge A in the other direction, a genuine
//! two-sided edit conflict (newest version wins, the loser is
//! recorded in HQ `sync_conflicts`), operator resolution of that
//! conflict, and convergence of both edges + HQ on the winning
//! value.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::Utc;
use df_db::models::{Customer, Organization, Product, Store};
use df_db::{Dialect, connect, migrate};
use df_domain::Currency;
use df_edge::{Edge, EdgeConfig};
use df_sync::DbHq;
use rust_decimal::Decimal;
use uuid::Uuid;

const ORG_ID: u128 = 0x9100;
const STORE_A_ID: u128 = 0x9200;
const STORE_B_ID: u128 = 0x9300;
const CUSTOMER_ID: u128 = 0x9400;
const PRODUCT_ID: u128 = 0x9500;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("decor-pos-burnin-{tag}-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn edge_config(dir: &Path, store_id: Uuid) -> EdgeConfig {
    EdgeConfig {
        store_id,
        org_id: Uuid::from_u128(ORG_ID),
        db_url: format!("sqlite:{}", dir.join("edge.db").to_string_lossy()),
        store_name: format!("Burn-In Store {}", store_id.as_u128() & 0xff),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    }
}

fn customer(company: &str) -> Customer {
    Customer {
        id: Uuid::from_u128(CUSTOMER_ID),
        org_id: Uuid::from_u128(ORG_ID),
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

fn product(list_price: &str) -> Product {
    Product {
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
        list_price: dec(list_price),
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

/// Reprice a product in place (there is no `df_db::update_product`
/// — the sweep detects the change by comparing the row snapshot
/// against the last-enqueued one, so a direct UPDATE is a faithful
/// local edit).
async fn reprice_product(pool: &sqlx::AnyPool, id: Uuid, price: Decimal) {
    sqlx::query("UPDATE products SET list_price = $1 WHERE id = $2")
        .bind(price.to_string())
        .bind(id.to_string())
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn two_edges_bidirectional_sync_conflict_and_resolve() {
    // Shared HQ: one SQLite pool, org + both stores seeded (HQ
    // refuses batches from an unknown store). File-backed, not
    // `:memory:`: the memory pool is single-connection and a DbHq
    // apply stalls ~30s per call on it (pre-existing — the df-sync
    // `db_hq_reference_*_sqlite` test takes 30s the same way).
    let hq_dir = temp_dir("hq");
    let hq_pool = connect(&format!(
        "sqlite:{}",
        hq_dir.join("hq.db").to_string_lossy()
    ))
    .await
    .unwrap();
    migrate(&hq_pool, Dialect::Sqlite).await.unwrap();
    let org_id = Uuid::from_u128(ORG_ID);
    df_db::insert_organization(
        &hq_pool,
        &Organization {
            id: org_id,
            name: "Burn-In Paint Co".to_string(),
            default_currency: "USD".to_string(),
            enabled_modules: serde_json::json!({}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    for (store_id, code) in [
        (Uuid::from_u128(STORE_A_ID), "STORE-A"),
        (Uuid::from_u128(STORE_B_ID), "STORE-B"),
    ] {
        df_db::insert_store(
            &hq_pool,
            &Store {
                id: store_id,
                org_id,
                code: code.to_string(),
                name: code.to_string(),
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
    }
    let hq = DbHq::with_org(hq_pool.clone(), org_id);

    let dir_a = temp_dir("a");
    let dir_b = temp_dir("b");
    let edge_a = Edge::open(edge_config(&dir_a, Uuid::from_u128(STORE_A_ID)))
        .await
        .unwrap();
    edge_a.ensure_configured_store(None, None).await.unwrap();
    let edge_b = Edge::open(edge_config(&dir_b, Uuid::from_u128(STORE_B_ID)))
        .await
        .unwrap();
    edge_b.ensure_configured_store(None, None).await.unwrap();

    // --- A → HQ → B: A seeds a customer + product, B pulls both.
    df_db::insert_customer(edge_a.pool(), &customer("Acme Painting"))
        .await
        .unwrap();
    df_db::insert_product(edge_a.pool(), &product("100.0000"))
        .await
        .unwrap();
    let report = edge_a.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.reference_enqueued, 2);
    assert_eq!(report.push.applied, 2);
    assert_eq!(report.push.conflicts, 0);

    let report = edge_b.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.pull.applied, 2, "B should pull A's rows: {report:?}");
    assert_eq!(
        df_db::get_customer(edge_b.pool(), Uuid::from_u128(CUSTOMER_ID))
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Acme Painting")
    );
    assert_eq!(
        df_db::get_product(edge_b.pool(), Uuid::from_u128(PRODUCT_ID))
            .await
            .unwrap()
            .list_price,
        dec("100.0000")
    );

    // --- B → HQ → A: B reprices the product, A pulls the new price.
    // The sweep also enqueues the customer B pulled but never
    // enqueued locally (first sight), so two entries push.
    reprice_product(edge_b.pool(), Uuid::from_u128(PRODUCT_ID), dec("120.0000")).await;
    let report = edge_b.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.reference_enqueued, 2);
    assert_eq!(report.push.applied, 2);
    let report = edge_a.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(
        report.pull.applied, 1,
        "A should pull B's reprice: {report:?}"
    );
    assert_eq!(
        df_db::get_product(edge_a.pool(), Uuid::from_u128(PRODUCT_ID))
            .await
            .unwrap()
            .list_price,
        dec("120.0000")
    );

    // --- Conflict: both edges rename the same customer, A pushes
    // first, B pushes second. B's version is newer (its edit
    // happened after A's push completed), so B wins at HQ and A's
    // superseded version is recorded in sync_conflicts.
    let a_side = customer("Acme A-Side");
    df_db::update_customer(edge_a.pool(), &a_side)
        .await
        .unwrap();
    // The sweep also re-asserts the pulled product (local 120 vs
    // last-enqueued 100), so two entries push; HQ accepts both
    // (same content, no conflict).
    let report = edge_a.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.reference_enqueued, 2);
    assert_eq!(report.push.applied, 2);

    let b_side = customer("Acme B-Side");
    df_db::update_customer(edge_b.pool(), &b_side)
        .await
        .unwrap();
    let report = edge_b.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.push.applied, 1);

    let open = hq.list_conflicts(None, false).await.unwrap();
    // Three supersessions are audited, all genuine (newest-wins
    // records every loser, not just the rename): B's reprice
    // superseded A's v1 product (100 → 120), A's rename superseded
    // B's "Acme Painting" re-assert, and B's rename superseded A's
    // rename. The operator triages the rename loser — the row whose
    // payload still carries the A-side name.
    assert_eq!(open.len(), 3, "every superseded version is audited");
    let rename = open
        .iter()
        .find(|row| {
            row.aggregate_type == "customer"
                && row.payload["company_name"].as_str() == Some("Acme A-Side")
        })
        .expect("the A-side rename loser is recorded");
    assert!(
        rename.reason.contains("superseded"),
        "conflict reason should name the supersession: {}",
        rename.reason
    );
    assert!(rename.resolved_at.is_none());

    // --- Operator resolution through the same API the SyncScreen
    // conflict panel calls: resolve with a note, then the rename
    // row leaves the open list (the two earlier supersession
    // audits stay open — they are the audit trail, not live
    // disputes) and the resolved row is still listable.
    let resolved = hq
        .resolve_conflict(
            rename.entry_id,
            "Kept B-side rename; A-side reverted by the next pull.",
        )
        .await
        .unwrap();
    assert!(resolved);
    assert_eq!(hq.list_conflicts(None, false).await.unwrap().len(), 2);
    let all = hq.list_conflicts(None, true).await.unwrap();
    assert_eq!(all.len(), 3);
    let resolved_row = all
        .iter()
        .find(|row| row.entry_id == rename.entry_id)
        .expect("resolved row still listable");
    assert!(resolved_row.resolved_at.is_some());
    assert_eq!(
        resolved_row.resolution_note.as_deref(),
        Some("Kept B-side rename; A-side reverted by the next pull.")
    );
    // Resolving again is a no-op (already resolved).
    assert!(!hq.resolve_conflict(rename.entry_id, "again").await.unwrap());
    // A blank note is rejected.
    assert!(hq.resolve_conflict(rename.entry_id, "   ").await.is_err());

    // --- Convergence: A pulls the winning version; both edges and
    // HQ agree on the B-side name, and the price still agrees too.
    let report = edge_a.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(
        report.pull.applied, 1,
        "A should pull B's rename: {report:?}"
    );
    for pool in [edge_a.pool(), edge_b.pool(), &hq_pool] {
        assert_eq!(
            df_db::get_customer(pool, Uuid::from_u128(CUSTOMER_ID))
                .await
                .unwrap()
                .company_name
                .as_deref(),
            Some("Acme B-Side"),
            "all three copies should converge on the winning version"
        );
        assert_eq!(
            df_db::get_product(pool, Uuid::from_u128(PRODUCT_ID))
                .await
                .unwrap()
                .list_price,
            dec("120.0000")
        );
    }
}
