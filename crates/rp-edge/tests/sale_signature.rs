//! Till signature capture (feature #6, decompile `frmSignature`).
//!
//! Covers: a charge sale with a signature persists it in
//! `sale_signatures` (base64 PNG + SHA-256 + printed name) and the
//! invoice endpoint returns it for reprint / history; a bad
//! signature (invalid base64, empty bytes, blank or over-long
//! printed name, oversized image) is refused up front and writes
//! nothing — no transaction, no AR entry, no outbox row.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
use chrono::Utc;
use rp_db::models::{Customer, Organization, Product, Store};
use rp_delivery::pod::sha256_hex;
use rp_domain::{Currency, Money};
use rp_edge::{
    Edge, EdgeConfig, MockTerminal, SaleInput, SaleLineInput, SaleSignatureInput, TenderInput,
    TenderKind,
};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn money(s: &str) -> Money {
    Money::from_str_amount(s, Currency::Usd).unwrap()
}

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;
const CUSTOMER_ID: u128 = 0x4000;

/// Fake PNG bytes + their base64 (what the till canvas sends).
const SIG_BYTES: &[u8] = b"fake-png-bytes";
const SIG_B64: &str = "ZmFrZS1wbmctYnl0ZXM=";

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
            enabled_modules: serde_json::json!({"core_pos": true}),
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
        },
    )
    .await
    .unwrap();
    // Charge-enabled customer: charge sales look the customer up
    // (credit check + invoice charge block), so a random id fails
    // with NotFound before the signature is ever stored.
    rp_db::insert_customer(
        pool,
        &Customer {
            id: Uuid::from_u128(CUSTOMER_ID),
            org_id: Uuid::from_u128(ORG_ID),
            account_number: "C-1001".to_string(),
            customer_type: "contractor".to_string(),
            company_name: Some("Acme Painting".to_string()),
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
        },
    )
    .await
    .unwrap();
    edge
}

fn sale_input(tender: TenderKind, customer_id: Option<Uuid>) -> SaleInput {
    SaleInput {
        customer_id,
        job_id: None,
        lines: vec![SaleLineInput {
            product_id: Uuid::from_u128(PRODUCT_ID),
            sku: "BM-REGAL-1G".to_string(),
            description: "Regal Select Interior Gallon".to_string(),
            qty: dec("1"),
            uom: "gal".to_string(),
            unit_price: money("100.0000"),
            unit_cost: money("50.0000"),
        }],
        tenders: vec![TenderInput {
            kind: tender,
            amount: None,
            reference: None,
        }],
        po_number: None,
        signature: None,
        salesperson_id: None,
        job_name: None,
        price_level_id: None,
    }
}

fn signature(name: &str) -> SaleSignatureInput {
    SaleSignatureInput {
        signature_b64: SIG_B64.to_string(),
        signer_name: name.to_string(),
    }
}

#[tokio::test]
async fn charge_sale_with_signature_persists_and_appears_on_invoice() {
    let edge = test_edge().await;
    let customer_id = Uuid::from_u128(CUSTOMER_ID);
    let mut input = sale_input(TenderKind::ChargeAccount, Some(customer_id));
    input.signature = Some(signature("Dana Driver"));
    let sale = edge.checkout(input, &MockTerminal::new()).await.unwrap();

    let row = rp_db::get_sale_signature_for_transaction(edge.pool(), sale.transaction_id)
        .await
        .unwrap()
        .expect("signature row stored with the sale");
    assert_eq!(row.transaction_id, sale.transaction_id);
    assert_eq!(row.signature_b64, SIG_B64);
    assert_eq!(row.signature_sha256, sha256_hex(SIG_BYTES));
    assert_eq!(row.signer_name, "Dana Driver");
    assert_eq!(row.captured_at, row.created_at);

    // Reprint / history: the invoice carries the same signature.
    let invoice = edge.invoice(sale.transaction_id).await.unwrap();
    let sig = invoice.signature.expect("invoice carries the signature");
    assert_eq!(sig.signer_name, "Dana Driver");
    assert_eq!(sig.image_b64, SIG_B64);
    assert_eq!(sig.captured_at, row.captured_at);
}

#[tokio::test]
async fn sale_without_signature_has_no_signature_row() {
    let edge = test_edge().await;
    let sale = edge
        .checkout(sale_input(TenderKind::Cash, None), &MockTerminal::new())
        .await
        .unwrap();
    assert!(
        rp_db::get_sale_signature_for_transaction(edge.pool(), sale.transaction_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        edge.invoice(sale.transaction_id)
            .await
            .unwrap()
            .signature
            .is_none()
    );
}

#[tokio::test]
async fn cash_sale_with_signature_persists_too() {
    // The server stores a valid signature whenever one is sent —
    // the charge-only prompting lives in the till UI, not the API.
    let edge = test_edge().await;
    let mut input = sale_input(TenderKind::Cash, None);
    input.signature = Some(signature("Walk-in Customer"));
    let sale = edge.checkout(input, &MockTerminal::new()).await.unwrap();
    let row = rp_db::get_sale_signature_for_transaction(edge.pool(), sale.transaction_id)
        .await
        .unwrap()
        .expect("signature row stored");
    assert_eq!(row.signer_name, "Walk-in Customer");
}

#[tokio::test]
async fn invalid_signature_is_refused_and_writes_nothing() {
    let edge = test_edge().await;
    let customer_id = Uuid::from_u128(CUSTOMER_ID);

    // Not base64 at all.
    let mut bad_b64 = sale_input(TenderKind::ChargeAccount, Some(customer_id));
    bad_b64.signature = Some(SaleSignatureInput {
        signature_b64: "!!!not-base64!!!".to_string(),
        signer_name: "Dana".to_string(),
    });
    assert!(edge.checkout(bad_b64, &MockTerminal::new()).await.is_err());

    // Empty capture bytes.
    let mut empty = sale_input(TenderKind::ChargeAccount, Some(customer_id));
    empty.signature = Some(SaleSignatureInput {
        signature_b64: String::new(),
        signer_name: "Dana".to_string(),
    });
    assert!(edge.checkout(empty, &MockTerminal::new()).await.is_err());

    // Blank printed name.
    let mut blank_name = sale_input(TenderKind::ChargeAccount, Some(customer_id));
    blank_name.signature = Some(SaleSignatureInput {
        signature_b64: SIG_B64.to_string(),
        signer_name: "   ".to_string(),
    });
    assert!(
        edge.checkout(blank_name, &MockTerminal::new())
            .await
            .is_err()
    );

    // Printed name over the old form's 26-char cap.
    let mut long_name = sale_input(TenderKind::ChargeAccount, Some(customer_id));
    long_name.signature = Some(SaleSignatureInput {
        signature_b64: SIG_B64.to_string(),
        signer_name: "A very long printed name here".to_string(),
    });
    assert!(
        edge.checkout(long_name, &MockTerminal::new())
            .await
            .is_err()
    );

    // Oversized image (over the 1 MB decoded cap).
    let mut huge = sale_input(TenderKind::ChargeAccount, Some(customer_id));
    huge.signature = Some(SaleSignatureInput {
        signature_b64: BASE64_STANDARD.encode(vec![7u8; 1_000_001]),
        signer_name: "Dana".to_string(),
    });
    assert!(edge.checkout(huge, &MockTerminal::new()).await.is_err());

    // Nothing was written by any of the refused checkouts: no
    // transaction, no AR entry, no outbox row.
    assert_eq!(
        rp_db::count_transactions_for_store(edge.pool(), Uuid::from_u128(STORE_ID))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        rp_db::ar_balance_for_customer(edge.pool(), customer_id)
            .await
            .unwrap(),
        dec("0")
    );
    assert_eq!(edge.pending_outbox_count().await.unwrap(), 0);
}
