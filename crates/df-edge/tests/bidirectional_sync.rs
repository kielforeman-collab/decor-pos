//! Bidirectional sync through the edge (post-v1.2.9, roadmap item
//! 5): [`Edge::sync_bidirectional`] sweeps local customer/product
//! edits into the outbox, pushes them to HQ, then pulls HQ's
//! reference snapshots back — a full round-trip against an
//! in-process `MemoryHq` (which serves as both sink and source).

use std::str::FromStr;

use chrono::{TimeZone, Utc};
use df_db::models::{Customer, Product};
use df_domain::Currency;
use df_edge::{Edge, EdgeConfig};
use df_sync::{
    MemoryHq,
    reference::{customer_snapshot, with_version},
};
use rust_decimal::Decimal;
use uuid::Uuid;

const STORE_ID: u128 = 0x6100;
const ORG_ID: u128 = 0x6200;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn edge_config() -> EdgeConfig {
    EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Bidirectional Test Store".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    }
}

fn customer(org_id: Uuid, company: &str) -> Customer {
    Customer {
        id: Uuid::from_u128(0x6300),
        org_id,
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

fn product(org_id: Uuid) -> Product {
    Product {
        id: Uuid::from_u128(0x6400),
        org_id,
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

#[tokio::test]
async fn bidirectional_round_trip_pushes_local_edits_and_pulls_hq_edits() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let org_id = Uuid::from_u128(ORG_ID);
    df_db::insert_product(edge.pool(), &product(org_id))
        .await
        .unwrap();
    df_db::insert_customer(edge.pool(), &customer(org_id, "Acme Painting"))
        .await
        .unwrap();

    let hq = MemoryHq::new();

    // First cycle: both seeded rows are swept + pushed; the pull
    // then sees HQ holding the same snapshots (identical, no-op).
    let report = edge.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.reference_enqueued, 2);
    assert_eq!(report.push.applied, 2);
    assert_eq!(report.push.conflicts, 0);
    assert_eq!(report.pull.applied, 0);
    assert_eq!(report.pull.identical, 2);
    assert_eq!(report.pull.skipped_dirty, 0);
    assert_eq!(report.pull.conflicts, 0);

    // HQ-side edit: a newer version of the customer, applied
    // directly to the HQ (as another store / the back office
    // would). The next cycle pulls it down over the clean local row.
    let version: chrono::DateTime<Utc> = Utc.from_utc_datetime(
        &chrono::NaiveDateTime::parse_from_str("2027-01-01 00:00:00", "%Y-%m-%d %H:%M:%S").unwrap(),
    );
    let payload = with_version(
        customer_snapshot(&customer(org_id, "Acme Painting Ltd")),
        version,
    );
    let batch = df_sync::DeltaBatch::new(
        Uuid::from_u128(STORE_ID),
        vec![df_sync::OutboxEntry::new(
            Uuid::from_u128(STORE_ID),
            "customer",
            Uuid::from_u128(0x6300),
            payload,
        )],
    );
    let applied = df_sync::HqSink::apply_batch(&hq, &batch).await.unwrap();
    assert_eq!(applied.applied, 1);

    let report = edge.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.reference_enqueued, 0);
    assert_eq!(report.push.applied, 0);
    assert_eq!(report.pull.applied, 1);
    assert_eq!(
        df_db::get_customer(edge.pool(), Uuid::from_u128(0x6300))
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Acme Painting Ltd")
    );

    // Local edit after that: the sweep picks it up and the push
    // carries it to HQ — but the push LOSES there, because the HQ
    // edit's version (2027-01-01, set above) is newer than the
    // sweep's wall-clock version: newest-wins, rule 3. The push
    // still counts as applied (the entry is resolved, not
    // retried) and the loser is audited; the pull then re-applies
    // HQ's newer snapshot over the local edit, so the two converge
    // on the HQ value instead of diverging.
    let mut edited = customer(org_id, "Acme Painting Ltd");
    edited.company_name = Some("Acme Painting Inc".to_string());
    df_db::update_customer(edge.pool(), &edited).await.unwrap();
    let report = edge.sync_bidirectional(&hq, &hq).await.unwrap();
    assert_eq!(report.reference_enqueued, 1);
    assert_eq!(report.push.applied, 1);
    assert_eq!(report.pull.applied, 1);
    assert_eq!(report.pull.identical, 1);
    // Two supersessions are audited: the cycle-2 HQ win (the
    // cycle-1 snapshot it replaced) and the cycle-3 push loser.
    assert_eq!(hq.reference_audit().len(), 2);
    assert!(
        hq.reference_audit()
            .iter()
            .all(|a| a.contains("superseded by"))
    );
    assert_eq!(
        df_db::get_customer(edge.pool(), Uuid::from_u128(0x6300))
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Acme Painting Ltd")
    );
    assert_eq!(
        hq.reference_customer(Uuid::from_u128(0x6300)).unwrap().1["company_name"].as_str(),
        Some("Acme Painting Ltd")
    );

    // The live `/pos/sync/run` path with an in-process HQ stays
    // push-only (unchanged) — asserted by the Phase 1/6 HTTP tests
    // (`admin_sync_http`, `security_sync_hardening`), not repeated
    // here.
}
