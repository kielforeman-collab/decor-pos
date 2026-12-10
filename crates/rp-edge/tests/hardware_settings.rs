//! Saved hardware settings applied to the running edge
//! (post-v1.3.0 roadmap item 1).
//!
//! (a) With a receipt + ZPL printer target saved, `apply_
//!     hardware_settings` installs `TcpPrinter`s for both, and a
//!     diagnostics run sends real ESC/POS bytes to the receipt
//!     listener and real ZPL to the label listener — the
//!     `shelf_tag_printed_on_label_printer` check passes.
//! (b) With `stripe_terminal` saved but no Stripe secret key in the
//!     environment, the provider falls back to Mock loudly and no
//!     live call is attempted.
//! (c) With nothing saved, `apply_hardware_settings` is the old
//!     env/default path: mock provider, no printers, and the
//!     diagnostics printer section fails honestly.
//!
//! The "printers" here are loopback TCP listeners: they prove the
//! bytes leave the edge for the configured target. Paper coming
//! out and a tag scanning still need the real store hardware.

use std::io::Read;
use std::net::TcpListener;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use chrono::Utc;
use rp_db::models::{HardwareSettings, Organization, Product, Store};
use rp_domain::{Currency, Money};
use rp_edge::{Edge, EdgeConfig};
use uuid::Uuid;

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;

/// A loopback TCP listener standing in for a store network
/// printer. Accepts connections until stopped and collects every
/// byte received, so a test can assert the edge really sent the
/// receipt / ZPL to the configured target.
struct CapturingListener {
    port: u16,
    received: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl CapturingListener {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let received_clone = received.clone();
        let stop_clone = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_clone.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // The printer closes after each write, so
                        // read_to_end returns when the print is done.
                        let _ = stream.set_nonblocking(false);
                        let mut bytes = Vec::new();
                        if stream.read_to_end(&mut bytes).is_ok() {
                            received_clone
                                .lock()
                                .expect("listener lock")
                                .extend_from_slice(&bytes);
                        }
                    }
                    Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            received,
            stop,
            handle: Some(handle),
        }
    }

    fn received_text(&self) -> String {
        String::from_utf8_lossy(&self.received.lock().expect("listener lock")).into_owned()
    }
}

impl Drop for CapturingListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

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
    edge
}

#[tokio::test]
async fn saved_printer_targets_send_real_bytes_to_listeners() {
    let edge = seeded_edge().await;
    let receipt = CapturingListener::start();
    let zpl = CapturingListener::start();

    let mut settings = HardwareSettings::blank(Uuid::from_u128(STORE_ID));
    settings.receipt_printer_host = Some("127.0.0.1".to_string());
    settings.receipt_printer_port = Some(i32::from(receipt.port));
    settings.zpl_printer_host = Some("127.0.0.1".to_string());
    settings.zpl_printer_port = Some(i32::from(zpl.port));
    settings.terminal_provider = Some("mock".to_string());
    rp_db::upsert_hardware_settings(edge.pool(), &settings)
        .await
        .unwrap();

    let outcome = edge.apply_hardware_settings().await.unwrap();
    assert_eq!(outcome.terminal_provider, "mock");
    assert_eq!(outcome.terminal_provider_source, "saved");
    assert!(!outcome.fell_back_to_mock);
    assert_eq!(
        outcome.receipt_printer.as_deref(),
        Some(format!("127.0.0.1:{}", receipt.port).as_str())
    );
    assert_eq!(
        outcome.zpl_printer.as_deref(),
        Some(format!("127.0.0.1:{}", zpl.port).as_str())
    );

    let report = edge
        .hardware_diagnostics(vec!["012345678905".to_string()])
        .await;
    assert!(
        report.printer.iter().all(|check| check.passed),
        "printer checks: {:?}",
        report.printer
    );
    assert!(
        report.scanner.iter().all(|check| check.passed),
        "scanner checks: {:?}",
        report.scanner
    );
    let print_check = report
        .labels
        .iter()
        .find(|check| check.name == "shelf_tag_printed_on_label_printer")
        .expect("label print check exists");
    assert!(print_check.passed, "label print check: {print_check:?}");

    // Give the listener threads a moment to finish reading.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let receipt_text = receipt.received_text();
    assert!(
        receipt_text.contains("DIAG-000001"),
        "receipt listener got the diagnostics receipt: {receipt_text:?}"
    );
    let zpl_text = zpl.received_text();
    assert!(
        zpl_text.starts_with("^XA"),
        "ZPL listener got ZPL: {zpl_text:?}"
    );
    assert!(zpl_text.contains("012345678905"));
}

#[tokio::test]
async fn saved_stripe_terminal_without_a_secret_key_falls_back_to_mock() {
    // No RP_STRIPE_SECRET_KEY / STRIPE_API_KEY is set in this test
    // environment: the saved selection must fail closed to Mock
    // and say so, never attempt a live call.
    let edge = seeded_edge().await;
    let mut settings = HardwareSettings::blank(Uuid::from_u128(STORE_ID));
    settings.terminal_provider = Some("stripe_terminal".to_string());
    settings.terminal_reader_id = Some("tmr_FakeReader".to_string());
    settings.terminal_location_id = Some("tml_FakeLocation".to_string());
    rp_db::upsert_hardware_settings(edge.pool(), &settings)
        .await
        .unwrap();

    let outcome = edge.apply_hardware_settings().await.unwrap();
    assert_eq!(outcome.terminal_provider, "mock");
    assert!(outcome.fell_back_to_mock);
    assert_eq!(
        outcome.terminal_reader_id.as_deref(),
        Some("tmr_FakeReader")
    );
    assert_eq!(outcome.terminal_reader_source, "saved");
    assert!(
        outcome.note.contains("falling back to the mock provider"),
        "note: {}",
        outcome.note
    );
    assert_eq!(edge.payment_provider_name().as_deref(), Some("mock"));
}

#[tokio::test]
async fn nothing_saved_is_the_old_env_default_path() {
    let edge = seeded_edge().await;
    let outcome = edge.apply_hardware_settings().await.unwrap();
    assert_eq!(outcome.terminal_provider, "mock");
    assert_eq!(outcome.terminal_provider_source, "default");
    assert!(!outcome.fell_back_to_mock);
    assert_eq!(outcome.receipt_printer, None);
    assert_eq!(outcome.zpl_printer, None);

    let report = edge.hardware_diagnostics(vec![]).await;
    assert!(!report.printer.iter().all(|check| check.passed));
    assert!(
        report
            .printer
            .iter()
            .any(|check| check.detail.contains("no receipt printer is configured")),
        "printer checks: {:?}",
        report.printer
    );
}
