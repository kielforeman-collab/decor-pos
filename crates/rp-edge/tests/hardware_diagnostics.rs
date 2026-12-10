//! Store-hardware diagnostics entry point (`rp-edge/src/hw.rs`).
//!
//! (a) With a mock printer, a mock provider, and scanner samples
//!     for a real seeded product, the printer + scanner sections
//!     pass, the terminal reports the mock provider ready, and the
//!     labels section validates the ZPL — except the one check that
//!     can only pass on a real ZPL printer.
//! (b) With no printer, no provider, and no samples, the report
//!     honestly fails those sections instead of pretending.
//! (c) With an unconfigured Stripe Terminal provider, the terminal
//!     section reports not-ready and no live call is attempted.

use chrono::Utc;
use rp_db::models::{Organization, Product, Store};
use rp_domain::{Currency, Money};
use rp_edge::hw::run_hardware_diagnostics;
use rp_edge::payments::{PaymentProvider, StripeTerminal};
use rp_edge::{Edge, EdgeConfig, MockPrinter, MockTerminal};
use uuid::Uuid;

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;

async fn seeded_edge() -> Edge {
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
    // One product: UPC on the product row, plus a case barcode in
    // `product_barcodes` (the two lookup paths the scanner check
    // exercises).
    rp_db::insert_product(
        pool,
        &Product {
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
            list_price: Money::from_units(100, Currency::Usd).amount(),
            standard_cost: Money::from_units(50, Currency::Usd).amount(),
            avg_cost: Money::from_units(50, Currency::Usd).amount(),
            min_margin_pct: None,
            sheen: Some("Eggshell".to_string()),
            paint_base_code: Some("1X".to_string()),
            container_volume_ml: Some(3785),
            eco_fee_category: Some("architectural_paint".to_string()),
            tax_class_id: Uuid::now_v7(),
            prompt_template_id: None,
            upc: Some("012345678905".to_string()),
            category: None,
            line_code: None,
            color_name: Some("White Dove".to_string()),
            size_code: None,
            source_metadata: None,
            is_active: true,
            map: None,
            msrp: None,
        },
    )
    .await
    .unwrap();
    rp_db::upsert_product_barcode(
        pool,
        Uuid::from_u128(ORG_ID),
        Uuid::from_u128(PRODUCT_ID),
        "112345678902",
        "case",
    )
    .await
    .unwrap();
    edge
}

#[tokio::test]
async fn diagnostics_pass_except_the_physical_label_print() {
    let edge = seeded_edge().await;
    let printer = MockPrinter::new();
    let provider = MockTerminal::new();
    let samples = vec![
        "012345678905\r\n".to_string(),
        "2*112345678902".to_string(),
        "999999999999".to_string(),
    ];
    let report = run_hardware_diagnostics(
        edge.pool(),
        Uuid::from_u128(ORG_ID),
        Currency::Usd,
        Some(&printer),
        Some(&provider),
        None,
        &samples,
    )
    .await;
    assert!(
        report.printer.iter().all(|check| check.passed),
        "printer checks: {:?}",
        report.printer
    );
    // Both real barcodes resolve; the unknown one is reported.
    assert_eq!(report.scanner.len(), 3);
    assert!(report.scanner[0].passed);
    assert!(
        report.scanner[0]
            .detail
            .contains("Regal Select Interior Gallon")
    );
    assert!(report.scanner[1].passed);
    assert!(!report.scanner[2].passed);
    assert!(report.scanner[2].detail.contains("not in product_barcodes"));
    // Terminal: the mock provider is ready (no live terminal).
    assert!(report.terminal.passed);
    assert!(report.terminal.detail.contains("mock"));
    // Labels: ZPL validates, the can label validates, and exactly
    // two checks fail — the physical prints, which need a real ZPL
    // printer.
    let failed_labels: Vec<_> = report.labels.iter().filter(|check| !check.passed).collect();
    assert_eq!(failed_labels.len(), 2);
    assert!(
        failed_labels
            .iter()
            .all(|check| check.name.ends_with("printed_on_label_printer"))
    );
    assert!(!report.all_passed());
    assert!(report.summary.contains("failed"));
    // The receipt really reached the mock printer.
    assert!(printer.captured_text().contains("DIAG-000001"));
}

#[tokio::test]
async fn diagnostics_without_hardware_fails_honestly() {
    let edge = seeded_edge().await;
    let report = run_hardware_diagnostics(
        edge.pool(),
        Uuid::from_u128(ORG_ID),
        Currency::Usd,
        None,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(report.printer.len(), 1);
    assert!(!report.printer[0].passed);
    assert!(report.printer[0].detail.contains("no receipt printer"));
    assert_eq!(report.scanner.len(), 1);
    assert!(!report.scanner[0].passed);
    assert_eq!(report.labels.len(), 1);
    assert!(!report.labels[0].passed);
    assert!(!report.terminal.passed);
    assert!(report.terminal.detail.contains("no payment provider"));
    assert!(!report.all_passed());
}

#[tokio::test]
async fn diagnostics_reports_unconfigured_stripe_terminal_not_ready() {
    let edge = seeded_edge().await;
    let printer = MockPrinter::new();
    // Obviously fake credentials, no reader: the provider reports
    // not-ready and diagnostics attempts no live call.
    let stripe = StripeTerminal::new("sk_test_fake".to_string(), "tml_fake_location".to_string());
    assert!(!stripe.provider_info().ready);
    let report = run_hardware_diagnostics(
        edge.pool(),
        Uuid::from_u128(ORG_ID),
        Currency::Usd,
        Some(&printer),
        Some(&stripe),
        None,
        &["BM-REGAL-1G".to_string()],
    )
    .await;
    assert!(!report.terminal.passed);
    assert!(report.terminal.detail.contains("stripe_terminal"));
    assert!(report.terminal.detail.contains("reader configured: false"));
    // The scanner sample resolved via the SKU fallback, so the
    // label section still validated.
    assert!(report.scanner[0].passed);
}
