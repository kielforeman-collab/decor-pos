//! Physical inventory count — snapshot, scoped start, scan
//! (absolute + increment), variance report, and reconcile
//! (idea #8, `FrmInventoryPhysical`).
//!
//! The gap this covers over the Phase 3 count flow:
//! * a count starts with a scope (name + category / line /
//!   vendor filters) and snapshots on-hand per in-scope product
//!   at that moment;
//! * variance is reported against the snapshot, while the posted
//!   adjustment stays `counted - on-hand at reconcile time`, so
//!   a sale landing mid-count is not double-counted as
//!   shrinkage;
//! * scans support an `increment` mode for a scanner walk and
//!   carry an optional per-line reason into the adjustment;
//! * uncounted snapshot lines stay outstanding and post nothing.

use std::str::FromStr;

use chrono::Utc;
use rp_db::models::{InventoryLedgerEntry, Organization, Product, Store};
use rp_domain::Currency;
use rp_edge::{Edge, EdgeConfig, ReconcileCountRequest, ScanCountRequest, StartCountRequest};
use rust_decimal::Decimal;
use uuid::Uuid;

const ORG_ID: u128 = 0x2000;
const STORE_A: u128 = 0x1000;
const PRODUCT_A: u128 = 0x3000;
const PRODUCT_B: u128 = 0x3001;
const PRODUCT_C: u128 = 0x3002;
const VENDOR_V: u128 = 0x4000;
const VENDOR_W: u128 = 0x4001;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn test_config() -> EdgeConfig {
    EdgeConfig {
        store_id: Uuid::from_u128(STORE_A),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Test Paint Co".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    }
}

async fn test_edge() -> Edge {
    let edge = Edge::open(test_config()).await.unwrap();
    rp_db::insert_organization(
        edge.pool(),
        &Organization {
            id: Uuid::from_u128(ORG_ID),
            name: "Test Paint Co".to_string(),
            default_currency: "USD".to_string(),
            enabled_modules: serde_json::json!({"core_pos": true}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    rp_db::insert_store(
        edge.pool(),
        &Store {
            id: Uuid::from_u128(STORE_A),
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

/// Seed-product parameters, bundled so the helper stays under
/// clippy's argument limit.
struct SeedSpec<'a> {
    id: u128,
    sku: &'a str,
    name: &'a str,
    cost: &'a str,
    category: Option<&'a str>,
    line_code: Option<&'a str>,
    vendor_id: Option<Uuid>,
}

async fn seed_product(edge: &Edge, spec: SeedSpec<'_>) -> Uuid {
    let product_id = Uuid::from_u128(spec.id);
    rp_db::insert_product(
        edge.pool(),
        &Product {
            id: product_id,
            org_id: Uuid::from_u128(ORG_ID),
            sku: spec.sku.to_string(),
            manufacturer_code: None,
            name: spec.name.to_string(),
            department_id: Uuid::now_v7(),
            class_id: None,
            product_line_id: None,
            primary_vendor_id: spec.vendor_id,
            product_type: "stock".to_string(),
            base_uom: "ea".to_string(),
            list_price: dec(spec.cost) * dec("2"),
            standard_cost: dec(spec.cost),
            avg_cost: dec(spec.cost),
            min_margin_pct: None,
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
        },
    )
    .await
    .unwrap();
    product_id
}

async fn seed_on_hand(edge: &Edge, store_id: Uuid, product_id: Uuid, qty: &str) {
    rp_db::insert_inventory_delta(
        edge.pool(),
        &InventoryLedgerEntry {
            id: Uuid::now_v7(),
            org_id: Uuid::from_u128(ORG_ID),
            store_id,
            product_id,
            lot_number: None,
            delta_on_hand: dec(qty),
            delta_committed: Decimal::ZERO,
            delta_on_order: Decimal::ZERO,
            delta_in_transit: Decimal::ZERO,
            unit_cost: dec("50.0000"),
            reason_type: "po_receive".to_string(),
            reference_id: Uuid::now_v7(),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
}

/// A sale landing mid-count: on-hand drops without the count
/// knowing — the reconcile adjustment must be measured against
/// this live figure, not the snapshot.
async fn seed_sale(edge: &Edge, store_id: Uuid, product_id: Uuid, qty: &str) {
    rp_db::insert_inventory_delta(
        edge.pool(),
        &InventoryLedgerEntry {
            id: Uuid::now_v7(),
            org_id: Uuid::from_u128(ORG_ID),
            store_id,
            product_id,
            lot_number: None,
            delta_on_hand: -dec(qty),
            delta_committed: Decimal::ZERO,
            delta_on_order: Decimal::ZERO,
            delta_in_transit: Decimal::ZERO,
            unit_cost: dec("50.0000"),
            reason_type: "sale".to_string(),
            reference_id: Uuid::now_v7(),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
}

fn on_hand(balances: &[rp_db::InventoryBalance], product_id: Uuid) -> Decimal {
    balances
        .iter()
        .find(|b| b.product_id == product_id)
        .map(|b| b.on_hand)
        .unwrap_or(Decimal::ZERO)
}

fn start_request(store_id: Uuid) -> StartCountRequest {
    StartCountRequest {
        store_id: Some(store_id),
        name: None,
        category: None,
        line_code: None,
        vendor_id: None,
    }
}

fn scan_request(product_id: Uuid, counted_qty: &str) -> ScanCountRequest {
    ScanCountRequest {
        product_id,
        counted_qty: dec(counted_qty),
        idempotency_key: None,
        increment: false,
        reason: None,
    }
}

#[tokio::test]
async fn start_count_with_filters_snapshots_only_in_scope() {
    let edge = test_edge().await;
    let store_a = Uuid::from_u128(STORE_A);
    let vendor_v = Uuid::from_u128(VENDOR_V);
    let vendor_w = Uuid::from_u128(VENDOR_W);
    let product_a = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_A,
            sku: "BM-REGAL-1G",
            name: "Regal Select Interior Gallon",
            cost: "50.0000",
            category: Some("INTERIOR"),
            line_code: Some("00229"),
            vendor_id: Some(vendor_v),
        },
    )
    .await;
    let product_b = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_B,
            sku: "BRUSH-2IN",
            name: "2 in Angle Brush",
            cost: "6.0000",
            category: Some("INTERIOR"),
            line_code: Some("N547"),
            vendor_id: Some(vendor_v),
        },
    )
    .await;
    let product_c = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_C,
            sku: "BM-EXTERIOR-1G",
            name: "Exterior Gallon",
            cost: "55.0000",
            category: Some("EXTERIOR"),
            line_code: Some("00229"),
            vendor_id: Some(vendor_w),
        },
    )
    .await;
    seed_on_hand(&edge, store_a, product_a, "10").await;
    seed_on_hand(&edge, store_a, product_b, "4").await;
    seed_on_hand(&edge, store_a, product_c, "7").await;

    // Category filter: A + B only, snapshot = on-hand at start.
    let count = edge
        .start_count(StartCountRequest {
            name: Some("Paint wall".to_string()),
            category: Some("INTERIOR".to_string()),
            ..start_request(store_a)
        })
        .await
        .unwrap();
    assert_eq!(count.name.as_deref(), Some("Paint wall"));
    assert_eq!(count.filter_category.as_deref(), Some("INTERIOR"));
    assert_eq!(count.snapshot_lines.len(), 2);
    assert_eq!(count.snapshot_lines[0].product_id, product_a);
    assert_eq!(count.snapshot_lines[0].snapshot_qty, dec("10"));
    assert_eq!(count.snapshot_lines[0].counted_qty, None);
    assert_eq!(count.snapshot_lines[1].product_id, product_b);
    assert_eq!(count.snapshot_lines[1].snapshot_qty, dec("4"));
    assert_eq!(count.variance.counted_lines, 0);
    assert_eq!(count.variance.uncounted_lines, 2);

    // Line filter: only the 00229 line (A + C).
    let by_line = edge
        .start_count(StartCountRequest {
            line_code: Some("00229".to_string()),
            ..start_request(store_a)
        })
        .await
        .unwrap();
    assert_eq!(by_line.snapshot_lines.len(), 2);
    assert!(
        by_line
            .snapshot_lines
            .iter()
            .any(|l| l.product_id == product_a)
    );
    assert!(
        by_line
            .snapshot_lines
            .iter()
            .any(|l| l.product_id == product_c)
    );

    // Vendor filter: only W's product.
    let by_vendor = edge
        .start_count(StartCountRequest {
            vendor_id: Some(vendor_w),
            ..start_request(store_a)
        })
        .await
        .unwrap();
    assert_eq!(by_vendor.snapshot_lines.len(), 1);
    assert_eq!(by_vendor.snapshot_lines[0].product_id, product_c);
    assert_eq!(by_vendor.snapshot_lines[0].snapshot_qty, dec("7"));

    // No filters: whole store.
    let whole = edge.start_count(start_request(store_a)).await.unwrap();
    assert_eq!(whole.snapshot_lines.len(), 3);
    assert_eq!(whole.filter_category, None);
    assert_eq!(whole.filter_vendor_id, None);
}

#[tokio::test]
async fn scan_reports_snapshot_variance_but_reconcile_posts_live_adjustment() {
    let edge = test_edge().await;
    let store_a = Uuid::from_u128(STORE_A);
    let product = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_A,
            sku: "BM-REGAL-1G",
            name: "Regal Select Interior Gallon",
            cost: "50.0000",
            category: Some("INTERIOR"),
            line_code: Some("00229"),
            vendor_id: None,
        },
    )
    .await;
    seed_on_hand(&edge, store_a, product, "10").await;
    let count = edge.start_count(start_request(store_a)).await.unwrap();
    assert_eq!(count.snapshot_lines[0].snapshot_qty, dec("10"));

    // A sale of 2 lands mid-count: live on-hand is now 8, the
    // snapshot still says 10.
    seed_sale(&edge, store_a, product, "2").await;

    // Counted 9 with a reason: variance vs snapshot is -1 (one
    // short at count time), value at cost 50.
    let scanned = edge
        .scan_count(
            count.id,
            ScanCountRequest {
                reason: Some("damaged tin".to_string()),
                ..scan_request(product, "9")
            },
        )
        .await
        .unwrap();
    assert_eq!(scanned.lines[0].counted_qty, dec("9"));
    assert_eq!(scanned.lines[0].system_qty, dec("10"));
    assert_eq!(scanned.lines[0].variance_qty, dec("-1"));
    assert_eq!(scanned.lines[0].reason.as_deref(), Some("damaged tin"));
    assert_eq!(scanned.variance.under_qty, dec("1"));
    assert_eq!(scanned.variance.under_value, dec("50.0000"));
    assert_eq!(scanned.variance.lines_with_variance, 1);

    // Reconcile posts counted - live on-hand (9 - 8 = +1), so
    // on-hand ends at the counted 9 — the mid-count sale is not
    // double-counted as shrinkage. The adjustment carries the
    // snapshot (10) and the reason.
    let report = edge
        .reconcile_count(count.id, ReconcileCountRequest::default())
        .await
        .unwrap();
    assert_eq!(report.adjustments.len(), 1);
    assert_eq!(report.adjustments[0].on_hand_before, dec("8"));
    assert_eq!(report.adjustments[0].adjustment, dec("1"));
    assert_eq!(report.adjustments[0].snapshot_qty, dec("10"));
    assert_eq!(report.adjustments[0].reason.as_deref(), Some("damaged tin"));
    let balances = edge.inventory_balances(store_a).await.unwrap();
    assert_eq!(on_hand(&balances, product), dec("9"));
    let entries = rp_db::list_inventory_entries_for_store(edge.pool(), store_a)
        .await
        .unwrap();
    let adj = entries
        .iter()
        .find(|e| e.reason_type == "count_adj" && e.reference_id == count.id)
        .expect("count_adj entry in the ledger");
    assert_eq!(adj.delta_on_hand, dec("1"));

    // A posted count cannot be scanned or reconciled again.
    assert!(
        edge.scan_count(count.id, scan_request(product, "9"))
            .await
            .is_err()
    );
    assert!(
        edge.reconcile_count(count.id, ReconcileCountRequest::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn increment_scans_accumulate_and_absolute_scan_replaces() {
    let edge = test_edge().await;
    let store_a = Uuid::from_u128(STORE_A);
    let product = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_A,
            sku: "BM-REGAL-1G",
            name: "Regal Select Interior Gallon",
            cost: "50.0000",
            category: None,
            line_code: None,
            vendor_id: None,
        },
    )
    .await;
    seed_on_hand(&edge, store_a, product, "10").await;
    let count = edge.start_count(start_request(store_a)).await.unwrap();

    // Scanner walk: three scans of 1 each.
    for _ in 0..3 {
        let view = edge
            .scan_count(
                count.id,
                ScanCountRequest {
                    increment: true,
                    ..scan_request(product, "1")
                },
            )
            .await
            .unwrap();
        assert_eq!(view.lines.len(), 1);
    }
    let view = edge
        .scan_count(
            count.id,
            ScanCountRequest {
                increment: true,
                ..scan_request(product, "2")
            },
        )
        .await
        .unwrap();
    assert_eq!(view.lines[0].counted_qty, dec("5"));

    // Absolute scan replaces the running total.
    let view = edge
        .scan_count(count.id, scan_request(product, "7"))
        .await
        .unwrap();
    assert_eq!(view.lines[0].counted_qty, dec("7"));

    // A reason recorded with one scan survives a later scan that
    // carries no reason (an increment scan mid-walk must not erase
    // the note); a reason that is given replaces it.
    let view = edge
        .scan_count(
            count.id,
            ScanCountRequest {
                reason: Some("damaged".to_string()),
                ..scan_request(product, "8")
            },
        )
        .await
        .unwrap();
    assert_eq!(view.lines[0].reason.as_deref(), Some("damaged"));
    let view = edge
        .scan_count(
            count.id,
            ScanCountRequest {
                increment: true,
                ..scan_request(product, "1")
            },
        )
        .await
        .unwrap();
    assert_eq!(view.lines[0].counted_qty, dec("9"));
    assert_eq!(view.lines[0].reason.as_deref(), Some("damaged"));
    let view = edge
        .scan_count(
            count.id,
            ScanCountRequest {
                reason: Some("recounted".to_string()),
                ..scan_request(product, "9")
            },
        )
        .await
        .unwrap();
    assert_eq!(view.lines[0].reason.as_deref(), Some("recounted"));

    // Negative counted quantities are refused.
    assert!(
        edge.scan_count(count.id, scan_request(product, "-1"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn uncounted_snapshot_lines_post_nothing() {
    let edge = test_edge().await;
    let store_a = Uuid::from_u128(STORE_A);
    let product_a = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_A,
            sku: "BM-REGAL-1G",
            name: "Regal Select Interior Gallon",
            cost: "50.0000",
            category: None,
            line_code: None,
            vendor_id: None,
        },
    )
    .await;
    let product_b = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_B,
            sku: "BRUSH-2IN",
            name: "2 in Angle Brush",
            cost: "6.0000",
            category: None,
            line_code: None,
            vendor_id: None,
        },
    )
    .await;
    seed_on_hand(&edge, store_a, product_a, "10").await;
    seed_on_hand(&edge, store_a, product_b, "4").await;
    let count = edge.start_count(start_request(store_a)).await.unwrap();

    // Count only A, exactly as stocked: zero adjustment.
    edge.scan_count(count.id, scan_request(product_a, "10"))
        .await
        .unwrap();
    let report = edge
        .reconcile_count(count.id, ReconcileCountRequest::default())
        .await
        .unwrap();
    assert_eq!(report.adjustments.len(), 1);
    assert_eq!(report.adjustments[0].adjustment, dec("0"));

    // B was never counted: untouched, and still listed as
    // outstanding on the reconciled count's sheet.
    let balances = edge.inventory_balances(store_a).await.unwrap();
    assert_eq!(on_hand(&balances, product_b), dec("4"));
    let variance = edge.count_variance(count.id).await.unwrap();
    assert_eq!(variance.summary.counted_lines, 1);
    assert_eq!(variance.summary.uncounted_lines, 1);
    let outstanding = variance
        .lines
        .iter()
        .find(|l| l.product_id == product_b)
        .expect("B on the variance sheet");
    assert_eq!(outstanding.counted_qty, None);
    assert_eq!(outstanding.snapshot_qty, dec("4"));
}

#[tokio::test]
async fn variance_report_totals_over_and_under_at_cost() {
    let edge = test_edge().await;
    let store_a = Uuid::from_u128(STORE_A);
    let over = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_A,
            sku: "BM-REGAL-1G",
            name: "Regal Select Interior Gallon",
            cost: "50.0000",
            category: None,
            line_code: None,
            vendor_id: None,
        },
    )
    .await;
    let under = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_B,
            sku: "BRUSH-2IN",
            name: "2 in Angle Brush",
            cost: "25.0000",
            category: None,
            line_code: None,
            vendor_id: None,
        },
    )
    .await;
    seed_on_hand(&edge, store_a, over, "10").await;
    seed_on_hand(&edge, store_a, under, "10").await;
    let count = edge.start_count(start_request(store_a)).await.unwrap();
    edge.scan_count(count.id, scan_request(over, "12"))
        .await
        .unwrap();
    edge.scan_count(count.id, scan_request(under, "6"))
        .await
        .unwrap();

    let report = edge.count_variance(count.id).await.unwrap();
    assert_eq!(report.status, "open");
    assert_eq!(report.summary.counted_lines, 2);
    assert_eq!(report.summary.uncounted_lines, 0);
    assert_eq!(report.summary.lines_with_variance, 2);
    assert_eq!(report.summary.over_qty, dec("2"));
    assert_eq!(report.summary.over_value, dec("100.0000"));
    assert_eq!(report.summary.under_qty, dec("4"));
    assert_eq!(report.summary.under_value, dec("100.0000"));
    assert_eq!(report.summary.net_value, dec("0"));
    let over_line = report.lines.iter().find(|l| l.product_id == over).unwrap();
    assert_eq!(over_line.variance_qty, Some(dec("2")));
    let under_line = report.lines.iter().find(|l| l.product_id == under).unwrap();
    assert_eq!(under_line.variance_qty, Some(dec("-4")));
}

#[tokio::test]
async fn count_name_and_reason_length_are_guarded() {
    let edge = test_edge().await;
    let store_a = Uuid::from_u128(STORE_A);
    let product = seed_product(
        &edge,
        SeedSpec {
            id: PRODUCT_A,
            sku: "BM-REGAL-1G",
            name: "Regal Select Interior Gallon",
            cost: "50.0000",
            category: None,
            line_code: None,
            vendor_id: None,
        },
    )
    .await;
    seed_on_hand(&edge, store_a, product, "10").await;
    assert!(
        edge.start_count(StartCountRequest {
            name: Some("x".repeat(201)),
            ..start_request(store_a)
        })
        .await
        .is_err()
    );
    let count = edge.start_count(start_request(store_a)).await.unwrap();
    assert!(
        edge.scan_count(
            count.id,
            ScanCountRequest {
                reason: Some("x".repeat(201)),
                ..scan_request(product, "9")
            },
        )
        .await
        .is_err()
    );
    // A blank name / reason normalises to "no name / no reason".
    let blank = edge
        .start_count(StartCountRequest {
            name: Some("   ".to_string()),
            ..start_request(store_a)
        })
        .await
        .unwrap();
    assert_eq!(blank.name, None);
    let scanned = edge
        .scan_count(
            blank.id,
            ScanCountRequest {
                reason: Some("   ".to_string()),
                ..scan_request(product, "9")
            },
        )
        .await
        .unwrap();
    assert_eq!(scanned.lines[0].reason, None);
}
