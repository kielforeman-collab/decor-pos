//! Real till close-out end-to-end tests (idea #4, Dec 2, 2026).
//!
//! Covers: payout-code seeding + CRUD, payout and petty-cash
//! recording with the cash-on-hand cap, the full close-out math
//! (float count by denomination, payouts + petty cash netted into
//! the expected cash, retained float, bank deposit, over/short),
//! the deposit report, close-out views + history, and the
//! rejection paths (payout over the cash on hand, payout on a
//! closed till, denomination total mismatch, bad denomination,
//! double close).

use chrono::Utc;
use rp_db::models::{Organization, Product, Store};
use rp_domain::{Currency, Money};
use rp_edge::{
    CloseoutInput, DenominationCount, Edge, EdgeConfig, MockTerminal, SaleInput, SaleLineInput,
    TenderInput, TenderKind,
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

fn denom(s: &str, count: u32) -> DenominationCount {
    DenominationCount {
        denomination: dec(s),
        count,
    }
}

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;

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
    edge
}

fn cash_sale_input() -> SaleInput {
    SaleInput {
        customer_id: None,
        job_id: None,
        price_level_id: None,
        job_name: None,
        salesperson_id: None,
        lines: vec![SaleLineInput {
            product_id: Uuid::from_u128(PRODUCT_ID),
            sku: "BM-REGAL-1G".to_string(),
            description: "Regal Select Interior Gallon".to_string(),
            qty: dec("2"),
            uom: "gal".to_string(),
            unit_price: money("100.0000"),
            unit_cost: money("50.0000"),
        }],
        tenders: vec![TenderInput {
            kind: TenderKind::Cash,
            amount: None,
            reference: None,
        }],
        po_number: None,
        signature: None,
    }
}

/// Open a till, sell 2 gallons for cash ($216.1088), and return
/// the till id + cashier id. Expected cash before any payout or
/// petty cash is $150 float + $216.1088 = $366.1088.
async fn till_with_cash_sale(edge: &Edge) -> (Uuid, Uuid) {
    let cashier = Uuid::now_v7();
    let till = edge.open_till(cashier, money("150.0000")).await.unwrap();
    edge.checkout(cash_sale_input(), &MockTerminal::new())
        .await
        .unwrap();
    (till.id, cashier)
}

#[tokio::test]
async fn payout_codes_seed_defaults_and_crud() {
    let edge = test_edge().await;
    // First list seeds the six standard codes.
    let codes = edge.list_payout_codes(false).await.unwrap();
    assert_eq!(codes.len(), 6);
    assert!(codes.iter().any(|c| c.code == "POSTAGE"));
    assert!(codes.iter().any(|c| c.code == "MISC"));
    // A second list does not re-seed.
    assert_eq!(edge.list_payout_codes(true).await.unwrap().len(), 6);

    let custom = edge
        .create_payout_code("COURIER".to_string(), "Same-day courier".to_string())
        .await
        .unwrap();
    assert_eq!(custom.code, "COURIER");
    assert_eq!(edge.list_payout_codes(false).await.unwrap().len(), 7);
    // Duplicate code for the store is rejected.
    assert!(
        edge.create_payout_code("COURIER".to_string(), "Again".to_string())
            .await
            .is_err()
    );
    // Deactivate: it drops out of the active list but stays in
    // the full list.
    let updated = edge.set_payout_code_active(custom.id, false).await.unwrap();
    assert!(!updated.is_active);
    assert_eq!(edge.list_payout_codes(false).await.unwrap().len(), 6);
    assert_eq!(edge.list_payout_codes(true).await.unwrap().len(), 7);
}

#[tokio::test]
async fn payout_and_petty_cash_cap_at_cash_on_hand() {
    let edge = test_edge().await;
    let (till_id, cashier) = till_with_cash_sale(&edge).await;
    let codes = edge.list_payout_codes(false).await.unwrap();
    let postage = codes.iter().find(|c| c.code == "POSTAGE").unwrap().clone();

    // Cash on hand: $366.1088. A $25 payout leaves $341.1088.
    let payout = edge
        .record_payout(
            till_id,
            postage.id,
            money("25.0000"),
            "Canada Post".to_string(),
            Some("Registered mail".to_string()),
            cashier,
        )
        .await
        .unwrap();
    assert_eq!(payout.amount, dec("25.0000"));
    assert_eq!(payout.payee, "Canada Post");
    assert_eq!(edge.cash_on_hand(till_id).await.unwrap(), money("341.1088"));

    // A payout over the cash on hand is rejected.
    assert!(
        edge.record_payout(
            till_id,
            postage.id,
            money("9999.0000"),
            "Too much".to_string(),
            None,
            cashier,
        )
        .await
        .is_err()
    );
    // Zero / negative payouts are rejected.
    assert!(
        edge.record_payout(
            till_id,
            postage.id,
            money("0.0000"),
            "Zero".to_string(),
            None,
            cashier,
        )
        .await
        .is_err()
    );
    // Petty cash out is capped the same way; petty cash in adds.
    assert!(
        edge.record_petty_cash(
            till_id,
            "out".to_string(),
            money("9999.0000"),
            "Too much".to_string(),
            cashier,
        )
        .await
        .is_err()
    );
    edge.record_petty_cash(
        till_id,
        "in".to_string(),
        money("50.0000"),
        "Float top-up from safe".to_string(),
        cashier,
    )
    .await
    .unwrap();
    assert_eq!(edge.cash_on_hand(till_id).await.unwrap(), money("391.1088"));
    edge.record_petty_cash(
        till_id,
        "out".to_string(),
        money("10.0000"),
        "Coffee filters".to_string(),
        cashier,
    )
    .await
    .unwrap();
    assert_eq!(edge.cash_on_hand(till_id).await.unwrap(), money("381.1088"));
    // Bad kind is rejected.
    assert!(
        edge.record_petty_cash(
            till_id,
            "sideways".to_string(),
            money("1.0000"),
            "Nope".to_string(),
            cashier,
        )
        .await
        .is_err()
    );

    let payouts = edge.list_till_payouts(till_id).await.unwrap();
    assert_eq!(payouts.len(), 1);
    assert_eq!(payouts[0].code, "POSTAGE");
    let petty = edge.list_petty_cash(till_id).await.unwrap();
    assert_eq!(petty.len(), 2);
}

#[tokio::test]
async fn full_closeout_math_and_deposit_report() {
    let edge = test_edge().await;
    let (till_id, cashier) = till_with_cash_sale(&edge).await;
    let codes = edge.list_payout_codes(false).await.unwrap();
    let postage = codes.iter().find(|c| c.code == "POSTAGE").unwrap().clone();
    edge.record_payout(
        till_id,
        postage.id,
        money("25.0000"),
        "Canada Post".to_string(),
        None,
        cashier,
    )
    .await
    .unwrap();
    edge.record_petty_cash(
        till_id,
        "in".to_string(),
        money("50.0000"),
        "Float top-up from safe".to_string(),
        cashier,
    )
    .await
    .unwrap();
    edge.record_petty_cash(
        till_id,
        "out".to_string(),
        money("10.0000"),
        "Coffee filters".to_string(),
        cashier,
    )
    .await
    .unwrap();
    // Expected cash: 150 float + 216.1088 cash sale - 25 payout
    // + 50 petty in - 10 petty out = 381.1088.
    assert_eq!(edge.cash_on_hand(till_id).await.unwrap(), money("381.1088"));

    // Float count: 3x$100 + $50 + $20 + $10 + $1 + 2x$0.05
    // = $381.10 — the sub-nickel $0.0088 is the over/short.
    let denominations = vec![
        denom("100", 3),
        denom("50", 1),
        denom("20", 1),
        denom("10", 1),
        denom("1", 1),
        denom("0.05", 2),
    ];
    let view = edge
        .close_till_detailed(
            till_id,
            CloseoutInput {
                counted_cash: money("381.1000"),
                denominations: denominations.clone(),
                retained_float: Some(money("150.0000")),
                notes: Some("End of day".to_string()),
            },
            Some(cashier),
        )
        .await
        .unwrap();
    assert_eq!(view.z.expected_cash, money("381.1088"));
    assert_eq!(view.z.counted_cash, money("381.1000"));
    assert_eq!(view.z.over_short, money("-0.0088"));
    assert_eq!(view.z.cash_sales, money("216.1088"));
    assert_eq!(view.z.total_payouts, money("25.0000"));
    assert_eq!(view.z.total_petty_cash_in, money("50.0000"));
    assert_eq!(view.z.total_petty_cash_out, money("10.0000"));
    assert_eq!(view.z.retained_float, money("150.0000"));
    assert_eq!(view.z.bank_deposit, money("231.1000"));
    assert_eq!(view.denominations, denominations);
    assert_eq!(view.notes.as_deref(), Some("End of day"));
    assert_eq!(view.payouts.len(), 1);
    assert_eq!(view.petty_cash.len(), 2);

    // The deposit report agrees with the close-out.
    let report = edge.bank_deposit_report(till_id).await.unwrap();
    assert_eq!(report.bank_deposit, money("231.1000"));
    assert_eq!(report.opening_float, money("150.0000"));
    assert_eq!(report.cash_sales, money("216.1088"));
    assert_eq!(report.total_payouts, money("25.0000"));
    assert_eq!(report.payouts_by_code.len(), 1);
    assert_eq!(report.payouts_by_code[0].code, "POSTAGE");
    assert_eq!(report.payouts_by_code[0].total, money("25.0000"));
    assert_eq!(report.total_petty_cash_in, money("50.0000"));
    assert_eq!(report.total_petty_cash_out, money("10.0000"));
    assert_eq!(report.over_short, money("-0.0088"));

    // History + stored view round-trip.
    let history = edge.list_closeout_views(20).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, view.id);
    let stored = edge.get_closeout_view(till_id).await.unwrap();
    assert_eq!(stored.z.bank_deposit, money("231.1000"));

    // The till is closed: a second close and any further payout
    // are both rejected.
    assert!(edge.close_till(till_id, money("381.1000")).await.is_err());
    assert!(
        edge.record_payout(
            till_id,
            postage.id,
            money("1.0000"),
            "Late".to_string(),
            None,
            cashier,
        )
        .await
        .is_err()
    );
    // An inactive code cannot take a new payout either (fresh
    // till: the close above already closed this one, so check the
    // code path on a new till).
    let till2 = edge.open_till(cashier, money("100.0000")).await.unwrap();
    let custom = edge
        .create_payout_code("DEAD".to_string(), "Retired code".to_string())
        .await
        .unwrap();
    edge.set_payout_code_active(custom.id, false).await.unwrap();
    assert!(
        edge.record_payout(
            till2.id,
            custom.id,
            money("1.0000"),
            "Nope".to_string(),
            None,
            cashier,
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn closeout_rejects_bad_counts() {
    let edge = test_edge().await;
    let (till_id, cashier) = till_with_cash_sale(&edge).await;
    // Denomination total ($100) does not match counted ($150).
    assert!(
        edge.close_till_detailed(
            till_id,
            CloseoutInput {
                counted_cash: money("150.0000"),
                denominations: vec![denom("100", 1)],
                retained_float: None,
                notes: None,
            },
            Some(cashier),
        )
        .await
        .is_err()
    );
    // $3 is not a Canadian till denomination.
    assert!(
        edge.close_till_detailed(
            till_id,
            CloseoutInput {
                counted_cash: money("3.0000"),
                denominations: vec![denom("3", 1)],
                retained_float: None,
                notes: None,
            },
            Some(cashier),
        )
        .await
        .is_err()
    );
    // Retained float above the counted cash is rejected.
    assert!(
        edge.close_till_detailed(
            till_id,
            CloseoutInput {
                counted_cash: money("100.0000"),
                denominations: vec![denom("100", 1)],
                retained_float: Some(money("150.0000")),
                notes: None,
            },
            Some(cashier),
        )
        .await
        .is_err()
    );
    // The till is still open after the three rejections: the
    // plain close still works and defaults the retained float to
    // the opening float ($150, capped at the $366.1088 counted
    // here — counted exceeds it, so retained is $150).
    let report = edge.close_till(till_id, money("366.1088")).await.unwrap();
    assert_eq!(report.expected_cash, money("366.1088"));
    assert_eq!(report.retained_float, money("150.0000"));
    assert_eq!(report.bank_deposit, money("216.1088"));
    assert_eq!(report.total_payouts, money("0.0000"));
}
