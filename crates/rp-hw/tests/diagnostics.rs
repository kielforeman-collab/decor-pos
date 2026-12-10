//! Hardware diagnostics aggregate run against mock hardware.
//!
//! Proves the same checks the store will run: receipt bytes +
//! drawer kick through the mock printer, scanner parsing against a
//! catalog, and ZPL shelf-tag validation. The one failing check in
//! the report is the honest one — no label printer is attached here.

use rp_domain::{Currency, Money};
use rp_hw::{
    BarcodeEntry, MockPrinter, ReceiptData, ReceiptLine, ScannerTestCase, run_hardware_diagnostics,
};
use rp_hw::{PaymentSummary, format_money};
use rust_decimal::Decimal;

fn money(s: &str) -> Money {
    Money::from_str_amount(s, Currency::Usd).unwrap()
}

fn sample_receipt() -> ReceiptData {
    ReceiptData {
        store_name: "Diagnostics Store".to_string(),
        doc_number: "DIAG-000001".to_string(),
        lines: vec![ReceiptLine {
            description: "Premium Interior Eggshell 1 gal".to_string(),
            qty: Decimal::from(1),
            unit_price: money("45.9900"),
            line_total: money("45.9900"),
        }],
        subtotal: money("45.9900"),
        tax_total: money("5.5200"),
        eco_fee_total: money("0.6500"),
        pos_fee_total: money("0.0000"),
        grand_total: money("52.1600"),
        payments: vec![PaymentSummary {
            tender_label: "Cash".to_string(),
            amount: money("52.1600"),
        }],
        change_due: money("0.0000"),
    }
}

#[test]
fn aggregate_diagnostics_run_reports_exactly_the_unverifiable_check() {
    let printer = MockPrinter::new();
    let catalog = vec![
        BarcodeEntry {
            barcode: "012345678905".to_string(),
            uom_code: "ea".to_string(),
            qty_multiplier: Decimal::ONE,
        },
        BarcodeEntry {
            barcode: "112345678902".to_string(),
            uom_code: "case".to_string(),
            qty_multiplier: Decimal::from(12),
        },
    ];
    let cases = vec![
        ScannerTestCase::found("012345678905\r\n", "012345678905", Decimal::ONE, "ea"),
        ScannerTestCase::found("2*112345678902", "112345678902", Decimal::from(24), "case"),
        ScannerTestCase::unknown("999999999999"),
    ];
    let report = run_hardware_diagnostics(
        &printer,
        &sample_receipt(),
        &catalog,
        &cases,
        (
            "PAINT-EGG-1G",
            "Premium Interior Eggshell",
            money("45.9900"),
            "012345678905",
        ),
    );
    // 6 printer + 1 capture + 3 scanner + 5 shelf-tag = 15 checks.
    assert_eq!(report.checks.len(), 15);
    assert_eq!(report.passed_count(), 14);
    assert_eq!(report.failed().len(), 1);
    assert_eq!(
        report.failed()[0].name,
        "shelf_tag_printed_on_label_printer"
    );
    assert_eq!(
        report.summary(),
        "hardware diagnostics: 14 passed, 1 failed"
    );
    // The receipt really reached the mock printer, with the total.
    assert!(printer.captured_text().contains("DIAG-000001"));
    assert!(
        printer
            .captured_text()
            .contains(&format_money(money("52.1600")))
    );
}
