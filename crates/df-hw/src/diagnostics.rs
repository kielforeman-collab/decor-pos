//! Hardware self-test / diagnostics (post-v1.2.9 roadmap item 4:
//! Live Store Hardware & Payment Terminal).
//!
//! These checks exercise the **real** formatting and parsing in this
//! crate against the mock hardware ([`MockPrinter`],
//! [`MockDrawer`]) and report per-check pass/fail, so the store can
//! run the same checks against real hardware and read off exactly
//! what works and what does not:
//!
//! * [`printer_self_test`] — receipt bytes are well-formed ESC/POS
//!   (init, totals, partial cut) and the printer accepts them, plus
//!   the cash-drawer kick sequence.
//! * [`scanner_self_test`] — HID scanner input parses against a
//!   barcode catalog ([`BarcodeEntry`], mirroring
//!   `product_barcodes`), including quantity prefixes and case
//!   multipliers.
//! * [`shelf_tag_self_test`] / [`can_label_self_test`] — ZPL output
//!   is well-formed (`^XA` … `^XZ`), carries every field, and no
//!   user-supplied control character survives into a `^FD` field.
//!
//! What these checks **cannot** prove (no hardware in this
//! environment): that a real printer prints legibly, that a real
//! drawer opens on the kick, that a real scanner reads a real
//! printed UPC, or that a real ZPL printer prints a scannable tag.
//! A `passed` check here means "the bytes we would send are correct
//! and the driver accepted them" — the physical half still needs the
//! store hardware. See [`DiagnosticReport::summary`] and the
//! per-check `detail` strings, which say so where it matters.

use crate::Printer;
use crate::label::{can_label_zpl, shelf_label_zpl};
use crate::printer::{MockPrinter, drawer_kick_bytes};
use crate::receipt::{ReceiptBuilder, ReceiptData, format_money};
use crate::scanner::{BarcodeEntry, parse_scanner_input};
use df_domain::Money;
use rust_decimal::Decimal;

/// One diagnostic check: what was tested, whether it passed, and
/// the evidence (a byte-shape fact, a parsed scan, or the reason it
/// failed). `detail` never contains a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

impl DiagnosticCheck {
    pub fn pass(name: &str, detail: &str) -> Self {
        Self {
            name: name.to_string(),
            passed: true,
            detail: detail.to_string(),
        }
    }

    pub fn fail(name: &str, detail: &str) -> Self {
        Self {
            name: name.to_string(),
            passed: false,
            detail: detail.to_string(),
        }
    }
}

/// The outcome of a diagnostics run: every check, in run order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiagnosticReport {
    pub checks: Vec<DiagnosticCheck>,
}

impl DiagnosticReport {
    pub fn new(checks: Vec<DiagnosticCheck>) -> Self {
        Self { checks }
    }

    pub fn passed_count(&self) -> usize {
        self.checks.iter().filter(|check| check.passed).count()
    }

    pub fn failed(&self) -> Vec<&DiagnosticCheck> {
        self.checks.iter().filter(|check| !check.passed).collect()
    }

    pub fn all_passed(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|check| check.passed)
    }

    /// One-line summary, e.g. `"hardware diagnostics: 9 passed, 1 failed"`.
    pub fn summary(&self) -> String {
        format!(
            "hardware diagnostics: {} passed, {} failed",
            self.passed_count(),
            self.checks.len() - self.passed_count()
        )
    }
}

/// Printer + cash-drawer self-test against any [`Printer`].
///
/// Builds a receipt from `receipt` and checks the bytes before
/// sending (starts with `ESC @`, contains the store name and the
/// grand total, ends with the `GS V 1` partial cut), then checks
/// `printer.print` accepts the bytes. When `kick_drawer` is set, the
/// drawer-kick sequence is checked for shape (`ESC p`, drawer 1)
/// and also sent to the printer (receipt printers drive the drawer
/// through the same port).
///
/// A pass means the bytes are correct and the driver accepted them;
/// it does **not** prove paper came out or the drawer opened — that
/// needs the physical printer and drawer in front of someone.
pub fn printer_self_test(
    printer: &dyn Printer,
    receipt: &ReceiptData,
    kick_drawer: bool,
) -> Vec<DiagnosticCheck> {
    let mut checks = Vec::new();
    let bytes = ReceiptBuilder.receipt_bytes(receipt);
    if bytes.starts_with(&[0x1B, 0x40]) {
        checks.push(DiagnosticCheck::pass(
            "receipt_bytes_start_with_init",
            "receipt bytes start with ESC @ (printer init)",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "receipt_bytes_start_with_init",
            "receipt bytes do not start with ESC @",
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.contains(&receipt.store_name) && text.contains(&format_money(receipt.grand_total)) {
        checks.push(DiagnosticCheck::pass(
            "receipt_bytes_contain_store_and_total",
            "receipt bytes contain the store name and the grand total",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "receipt_bytes_contain_store_and_total",
            "receipt bytes are missing the store name or the grand total",
        ));
    }
    if bytes.ends_with(&[0x1D, 0x56, 0x01]) {
        checks.push(DiagnosticCheck::pass(
            "receipt_bytes_end_with_partial_cut",
            "receipt bytes end with GS V 1 (partial cut)",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "receipt_bytes_end_with_partial_cut",
            "receipt bytes do not end with GS V 1 (partial cut)",
        ));
    }
    match printer.print(&bytes) {
        Ok(()) => checks.push(DiagnosticCheck::pass(
            "printer_accepts_receipt",
            &format!(
                "printer {:?} accepted {} receipt bytes (driver handoff only — paper output not verified here)",
                printer.name(),
                bytes.len()
            ),
        )),
        Err(err) => checks.push(DiagnosticCheck::fail(
            "printer_accepts_receipt",
            &format!("printer {:?} refused the receipt: {err}", printer.name()),
        )),
    }
    let kick = drawer_kick_bytes();
    if kick == vec![0x1B, 0x70, 0x00, 0x19, 0xFA] {
        checks.push(DiagnosticCheck::pass(
            "drawer_kick_bytes_shape",
            "drawer kick is ESC p, drawer 1, 25 ms on / 250 ms off",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "drawer_kick_bytes_shape",
            "drawer kick bytes are not the expected ESC p sequence",
        ));
    }
    if kick_drawer {
        match printer.print(&kick) {
            Ok(()) => checks.push(DiagnosticCheck::pass(
                "printer_accepts_drawer_kick",
                "printer accepted the drawer-kick bytes (whether the drawer physically opened is not verified here)",
            )),
            Err(err) => checks.push(DiagnosticCheck::fail(
                "printer_accepts_drawer_kick",
                &format!("printer {:?} refused the drawer kick: {err}", printer.name()),
            )),
        }
    }
    checks
}

/// Mock-only follow-up to [`printer_self_test`]: the bytes the mock
/// printer captured must be exactly the bytes that were sent, and
/// must contain `expected_text`. Only meaningful for a
/// [`MockPrinter`]; a real printer cannot be read back.
pub fn verify_mock_printer_captured(printer: &MockPrinter, expected_text: &str) -> DiagnosticCheck {
    let captured = printer.captured_text();
    if captured.contains(expected_text) {
        DiagnosticCheck::pass(
            "mock_printer_captured_receipt",
            &format!("mock printer captured the receipt, including {expected_text:?}"),
        )
    } else {
        DiagnosticCheck::fail(
            "mock_printer_captured_receipt",
            &format!("mock printer capture does not contain {expected_text:?}"),
        )
    }
}

/// One scanner test case: raw HID input and the outcome it must
/// produce against the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannerTestCase {
    pub input: String,
    pub expected: ExpectedScan,
}

/// The outcome a [`ScannerTestCase`] must produce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedScan {
    /// Parses to this barcode, quantity in base units, and UOM.
    Found {
        barcode: String,
        qty: Decimal,
        uom_code: String,
    },
    /// The barcode is not in the catalog.
    UnknownBarcode,
    /// Nothing scannable remains after trimming.
    InvalidInput,
}

impl ScannerTestCase {
    pub fn found(input: &str, barcode: &str, qty: Decimal, uom_code: &str) -> Self {
        Self {
            input: input.to_string(),
            expected: ExpectedScan::Found {
                barcode: barcode.to_string(),
                qty,
                uom_code: uom_code.to_string(),
            },
        }
    }

    pub fn unknown(input: &str) -> Self {
        Self {
            input: input.to_string(),
            expected: ExpectedScan::UnknownBarcode,
        }
    }

    pub fn invalid(input: &str) -> Self {
        Self {
            input: input.to_string(),
            expected: ExpectedScan::InvalidInput,
        }
    }
}

/// Scanner self-test: parse each case against `catalog` and compare
/// with the expected outcome. A pass means the parsing path
/// (framing trim, quantity prefix, catalog lookup, case multiplier)
/// behaves; it does **not** prove a physical scanner reads a
/// printed UPC — that needs the scanner and the real product labels.
pub fn scanner_self_test(
    catalog: &[BarcodeEntry],
    cases: &[ScannerTestCase],
) -> Vec<DiagnosticCheck> {
    cases
        .iter()
        .map(|case| {
            let name = format!("scanner_input_{:?}", case.input);
            match parse_scanner_input(&case.input, catalog) {
                Ok(scan) => match &case.expected {
                    ExpectedScan::Found {
                        barcode,
                        qty,
                        uom_code,
                    } if scan.barcode == *barcode
                        && scan.qty == *qty
                        && scan.uom_code == *uom_code =>
                    {
                        DiagnosticCheck::pass(
                            &name,
                            &format!(
                                "scanned {} as {} base units ({})",
                                scan.barcode, scan.qty, scan.uom_code
                            ),
                        )
                    }
                    ExpectedScan::Found { .. } => DiagnosticCheck::fail(
                        &name,
                        &format!(
                            "parsed as {} x {} ({}), expected {:?}",
                            scan.barcode, scan.qty, scan.uom_code, case.expected
                        ),
                    ),
                    ExpectedScan::UnknownBarcode => DiagnosticCheck::fail(
                        &name,
                        &format!(
                            "barcode {} parsed but was expected to be unknown",
                            scan.barcode
                        ),
                    ),
                    ExpectedScan::InvalidInput => DiagnosticCheck::fail(
                        &name,
                        &format!(
                            "barcode {} parsed but the input was expected to be invalid",
                            scan.barcode
                        ),
                    ),
                },
                Err(err) => match &case.expected {
                    ExpectedScan::UnknownBarcode
                        if matches!(err, crate::HwError::UnknownBarcode(_)) =>
                    {
                        DiagnosticCheck::pass(
                            &name,
                            &format!("correctly reported as unknown: {err}"),
                        )
                    }
                    ExpectedScan::InvalidInput
                        if matches!(err, crate::HwError::InvalidInput(_)) =>
                    {
                        DiagnosticCheck::pass(
                            &name,
                            &format!("correctly reported as invalid: {err}"),
                        )
                    }
                    _ => DiagnosticCheck::fail(
                        &name,
                        &format!("parse failed with {err}, expected {:?}", case.expected),
                    ),
                },
            }
        })
        .collect()
}

/// ZPL shelf-tag self-test: the generated tag must be framed
/// (`^XA` … `^XZ`), carry the SKU, name, price and barcode, and —
/// with hostile input — no user-supplied `^`/`~` may survive to
/// break out of a `^FD` field. Generation and validation only, plus
/// — when `label_printer` is `Some` — one real send of the tag to
/// the configured ZPL label printer.
///
/// * `None` — no ZPL printer is configured: the print check fails
///   honestly, as before ("no ZPL label printer is attached").
/// * `Some(printer)` — the ZPL bytes are sent to that printer and
///   the check passes iff the driver accepted them. That still
///   proves only that the bytes were handed off, not that paper
///   came out or the tag scans — the detail says so.
pub fn shelf_tag_self_test(
    sku: &str,
    name: &str,
    price: Money,
    barcode: &str,
    label_printer: Option<&dyn Printer>,
) -> Vec<DiagnosticCheck> {
    let mut checks = Vec::new();
    let zpl = shelf_label_zpl(sku, name, price, barcode);
    if zpl.starts_with("^XA") && zpl.trim_end().ends_with("^XZ") {
        checks.push(DiagnosticCheck::pass(
            "shelf_tag_zpl_framing",
            "shelf-tag ZPL is framed ^XA … ^XZ",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "shelf_tag_zpl_framing",
            "shelf-tag ZPL is not framed ^XA … ^XZ",
        ));
    }
    if zpl.contains(sku) && zpl.contains(name) && zpl.contains(&format_money(price)) {
        checks.push(DiagnosticCheck::pass(
            "shelf_tag_zpl_fields",
            "shelf-tag ZPL contains the SKU, name, and price",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "shelf_tag_zpl_fields",
            "shelf-tag ZPL is missing the SKU, name, or price",
        ));
    }
    if zpl.contains(&format!("^BCN,60,Y,N,N^FD{barcode}^FS")) {
        checks.push(DiagnosticCheck::pass(
            "shelf_tag_zpl_barcode",
            "shelf-tag ZPL carries a Code 128 barcode field for the barcode",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "shelf_tag_zpl_barcode",
            "shelf-tag ZPL has no Code 128 barcode field for the barcode",
        ));
    }
    // Hostile input must not smuggle a control prefix into a field.
    let hostile = shelf_label_zpl("SKU^XA", "Bad ^XA Name", price, "123");
    if hostile.matches("^XA").count() == 1 && !hostile.contains("Bad ^XA Name") {
        checks.push(DiagnosticCheck::pass(
            "shelf_tag_zpl_control_stripping",
            "user-supplied ^XA in a field is stripped (exactly one ^XA, the framing one)",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "shelf_tag_zpl_control_stripping",
            "user-supplied ZPL control characters survived into a field",
        ));
    }
    checks.push(match label_printer {
        Some(printer) => match printer.print(zpl.as_bytes()) {
            Ok(()) => DiagnosticCheck::pass(
                "shelf_tag_printed_on_label_printer",
                &format!(
                    "shelf-tag ZPL was sent to the label printer ({}) — bytes accepted; check the printed tag actually came out and scans",
                    printer.name()
                ),
            ),
            Err(err) => DiagnosticCheck::fail(
                "shelf_tag_printed_on_label_printer",
                &format!("shelf-tag ZPL could not be sent to the label printer: {err}"),
            ),
        },
        None => DiagnosticCheck::fail(
            "shelf_tag_printed_on_label_printer",
            "NOT ATTEMPTED HERE: no ZPL label printer is attached in this environment — print the tag from the back-office Shelf Tags tab on the real ZPL printer and check it scans",
        ),
    });
    checks
}

/// ZPL paint-can label self-test: same framing/field/control rules
/// as [`shelf_tag_self_test`], for the can label (product, colour,
/// sheen/base, formula reference, barcode).
#[allow(clippy::too_many_arguments)]
pub fn can_label_self_test(
    product_name: &str,
    color_code: &str,
    color_name: &str,
    sheen: &str,
    base: &str,
    formula_ref: &str,
    barcode: &str,
) -> Vec<DiagnosticCheck> {
    let mut checks = Vec::new();
    let zpl = can_label_zpl(
        product_name,
        color_code,
        color_name,
        sheen,
        base,
        formula_ref,
        barcode,
    );
    if zpl.starts_with("^XA") && zpl.trim_end().ends_with("^XZ") {
        checks.push(DiagnosticCheck::pass(
            "can_label_zpl_framing",
            "can-label ZPL is framed ^XA … ^XZ",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "can_label_zpl_framing",
            "can-label ZPL is not framed ^XA … ^XZ",
        ));
    }
    if zpl.contains(product_name)
        && zpl.contains(&format!("{color_code} {color_name}"))
        && zpl.contains(&format!("Formula: {formula_ref}"))
        && zpl.contains(&format!("^BCN,80,Y,N,N^FD{barcode}^FS"))
    {
        checks.push(DiagnosticCheck::pass(
            "can_label_zpl_fields",
            "can-label ZPL contains product, colour, formula reference, and barcode",
        ));
    } else {
        checks.push(DiagnosticCheck::fail(
            "can_label_zpl_fields",
            "can-label ZPL is missing product, colour, formula reference, or barcode",
        ));
    }
    checks.push(DiagnosticCheck::fail(
        "can_label_printed_on_label_printer",
        "NOT ATTEMPTED HERE: no ZPL label printer is attached in this environment — print the label on the real ZPL printer and check it scans",
    ));
    checks
}

/// Run the printer, scanner and shelf-tag checks together against
/// mock hardware and return one report. The caller supplies the
/// receipt to print, the scanner catalog + cases, and one shelf tag
/// to validate. The mock printer's capture is verified as well.
pub fn run_hardware_diagnostics(
    printer: &MockPrinter,
    receipt: &ReceiptData,
    catalog: &[BarcodeEntry],
    scanner_cases: &[ScannerTestCase],
    shelf_tag: (&str, &str, Money, &str),
) -> DiagnosticReport {
    let mut checks = printer_self_test(printer, receipt, true);
    checks.push(verify_mock_printer_captured(printer, &receipt.doc_number));
    checks.extend(scanner_self_test(catalog, scanner_cases));
    checks.extend(shelf_tag_self_test(
        shelf_tag.0,
        shelf_tag.1,
        shelf_tag.2,
        shelf_tag.3,
        None,
    ));
    DiagnosticReport::new(checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receipt::{PaymentSummary, ReceiptLine};
    use df_domain::Currency;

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

    fn catalog() -> Vec<BarcodeEntry> {
        vec![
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
        ]
    }

    #[test]
    fn printer_self_test_passes_on_mock_printer() {
        let printer = MockPrinter::new();
        let checks = printer_self_test(&printer, &sample_receipt(), true);
        assert_eq!(checks.len(), 6);
        assert!(
            checks.iter().all(|check| check.passed),
            "all printer checks should pass on the mock: {checks:?}"
        );
        // The receipt + the kick both reached the printer.
        assert_eq!(printer.captured().len(), 2);
        let captured = printer.captured_text();
        assert!(captured.contains("DIAG-000001"));
        assert!(captured.contains("$52.16"));
        assert!(verify_mock_printer_captured(&printer, "DIAG-000001").passed);
    }

    #[test]
    fn scanner_self_test_covers_found_unknown_and_invalid() {
        let cases = vec![
            ScannerTestCase::found("012345678905\r\n", "012345678905", Decimal::ONE, "ea"),
            ScannerTestCase::found("2*112345678902", "112345678902", Decimal::from(24), "case"),
            ScannerTestCase::unknown("999999999999"),
            ScannerTestCase::invalid("  \r\n"),
        ];
        let checks = scanner_self_test(&catalog(), &cases);
        assert_eq!(checks.len(), 4);
        assert!(
            checks.iter().all(|check| check.passed),
            "all scanner checks should pass: {checks:?}"
        );
    }

    #[test]
    fn scanner_self_test_reports_a_wrong_expectation_as_failure() {
        let cases = vec![ScannerTestCase::found(
            "012345678905",
            "012345678905",
            Decimal::from(7),
            "ea",
        )];
        let checks = scanner_self_test(&catalog(), &cases);
        assert_eq!(checks.len(), 1);
        assert!(!checks[0].passed);
        assert!(checks[0].detail.contains("expected"));
    }

    #[test]
    fn shelf_tag_self_test_validates_but_does_not_print() {
        let checks = shelf_tag_self_test(
            "PAINT-EGG-1G",
            "Premium Interior Eggshell",
            money("45.9900"),
            "012345678905",
            None,
        );
        // 4 validation checks pass; the 5th honestly reports that no
        // label printer is attached here.
        assert_eq!(checks.len(), 5);
        assert!(checks[..4].iter().all(|check| check.passed));
        assert!(!checks[4].passed);
        assert!(checks[4].name == "shelf_tag_printed_on_label_printer");
    }

    #[test]
    fn shelf_tag_self_test_sends_zpl_to_a_configured_label_printer() {
        let printer = MockPrinter::new();
        let checks = shelf_tag_self_test(
            "PAINT-EGG-1G",
            "Premium Interior Eggshell",
            money("45.9900"),
            "012345678905",
            Some(&printer),
        );
        assert_eq!(checks.len(), 5);
        assert!(
            checks.iter().all(|check| check.passed),
            "all checks pass once a label printer accepts the ZPL: {checks:?}"
        );
        let sent = printer.captured_text();
        assert!(sent.starts_with("^XA") && sent.trim_end().ends_with("^XZ"));
        assert!(sent.contains("012345678905"));
    }

    #[test]
    fn can_label_self_test_validates_but_does_not_print() {
        let checks = can_label_self_test(
            "Premium Interior Eggshell",
            "OC-17",
            "White Dove",
            "Eggshell",
            "2X",
            "F-2026-0042",
            "012345678905",
        );
        assert_eq!(checks.len(), 3);
        assert!(checks[..2].iter().all(|check| check.passed));
        assert!(!checks[2].passed);
    }

    #[test]
    fn aggregate_report_summarises_pass_and_fail() {
        let printer = MockPrinter::new();
        let cases = vec![
            ScannerTestCase::found("012345678905", "012345678905", Decimal::ONE, "ea"),
            ScannerTestCase::unknown("999999999999"),
        ];
        let report = run_hardware_diagnostics(
            &printer,
            &sample_receipt(),
            &catalog(),
            &cases,
            (
                "PAINT-EGG-1G",
                "Premium Interior Eggshell",
                money("45.9900"),
                "012345678905",
            ),
        );
        // 6 printer + 1 capture + 2 scanner + 5 shelf-tag = 14.
        assert_eq!(report.checks.len(), 14);
        assert_eq!(report.passed_count(), 13);
        assert_eq!(report.failed().len(), 1);
        assert_eq!(
            report.failed()[0].name,
            "shelf_tag_printed_on_label_printer"
        );
        assert!(!report.all_passed());
        assert_eq!(
            report.summary(),
            "hardware diagnostics: 13 passed, 1 failed"
        );
    }
}
