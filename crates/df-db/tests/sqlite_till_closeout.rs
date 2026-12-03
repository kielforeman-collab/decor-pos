//! SQLite round-trip tests for the real till close-out tables
//! (idea #4, Dec 2, 2026; migration `0028_till_closeout`).
//!
//! Covers: payout-code CRUD + the per-store code uniqueness,
//! payout + petty-cash insert/list round-trips, and till-closeout
//! insert/get/list round-trips including the denomination JSON.

use chrono::Utc;
use df_db::models::{Organization, Store, TillSession};
use df_db::{
    Dialect, PayoutCode, PettyCashEntry, TillCloseout, TillPayout, connect, get_payout_code,
    get_till_closeout, insert_payout_code, insert_petty_cash_entry, insert_till_closeout,
    insert_till_payout, list_payout_codes, list_petty_cash_entries, list_till_closeouts,
    list_till_payouts, migrate, set_payout_code_active,
};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

async fn test_pool() -> df_db::AnyPool {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    pool
}

fn org() -> Organization {
    Organization {
        id: Uuid::now_v7(),
        name: "Test Paint Co".to_string(),
        default_currency: "USD".to_string(),
        enabled_modules: serde_json::json!({"core_pos": true}),
        settings_json: serde_json::json!({}),
        created_at: Utc::now(),
    }
}

fn store(org_id: Uuid) -> Store {
    Store {
        id: Uuid::now_v7(),
        org_id,
        code: "MAIN".to_string(),
        name: "Main Store".to_string(),
        country_code: "US".to_string(),
        region_code: "CA".to_string(),
        postal_code: "90210".to_string(),
        currency: "USD".to_string(),
        tax_zone_id: Uuid::now_v7(),
        timezone: "America/Los_Angeles".to_string(),
        is_warehouse: false,
    }
}

fn till(org_id: Uuid, store_id: Uuid, cashier_id: Uuid) -> TillSession {
    TillSession {
        id: Uuid::now_v7(),
        org_id,
        store_id,
        cashier_id,
        opened_at: Utc::now(),
        closed_at: None,
        opening_float: dec("150.0000"),
        counted_cash: None,
        expected_cash: None,
        status: "open".to_string(),
    }
}

fn payout_code(org_id: Uuid, store_id: Uuid, code: &str) -> PayoutCode {
    PayoutCode {
        id: Uuid::now_v7(),
        org_id,
        store_id,
        code: code.to_string(),
        description: format!("{code} payouts"),
        is_active: true,
        created_at: Utc::now(),
    }
}

#[tokio::test]
async fn payout_code_crud_and_uniqueness() {
    let pool = test_pool().await;
    let org = org();
    let store = store(org.id);
    df_db::insert_organization(&pool, &org).await.unwrap();
    df_db::insert_store(&pool, &store).await.unwrap();

    let code = payout_code(org.id, store.id, "POSTAGE");
    insert_payout_code(&pool, &code).await.unwrap();
    let fetched = get_payout_code(&pool, code.id).await.unwrap();
    assert_eq!(fetched, code);

    // The same code twice for one store violates the unique index.
    let dup = payout_code(org.id, store.id, "POSTAGE");
    assert!(insert_payout_code(&pool, &dup).await.is_err());
    // A different store may use the same code.
    let other_store = Store {
        id: Uuid::now_v7(),
        org_id: org.id,
        code: "SECOND".to_string(),
        name: "Second Store".to_string(),
        country_code: "US".to_string(),
        region_code: "CA".to_string(),
        postal_code: "90210".to_string(),
        currency: "USD".to_string(),
        tax_zone_id: Uuid::now_v7(),
        timezone: "America/Los_Angeles".to_string(),
        is_warehouse: false,
    };
    df_db::insert_store(&pool, &other_store).await.unwrap();
    let same_code_other_store = payout_code(org.id, other_store.id, "POSTAGE");
    insert_payout_code(&pool, &same_code_other_store)
        .await
        .unwrap();

    insert_payout_code(&pool, &payout_code(org.id, store.id, "MISC"))
        .await
        .unwrap();
    assert_eq!(
        list_payout_codes(&pool, store.id, false)
            .await
            .unwrap()
            .len(),
        2
    );
    set_payout_code_active(&pool, code.id, false).await.unwrap();
    assert_eq!(
        list_payout_codes(&pool, store.id, false)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        list_payout_codes(&pool, store.id, true)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn payout_petty_cash_and_closeout_round_trip() {
    let pool = test_pool().await;
    let org = org();
    let store = store(org.id);
    df_db::insert_organization(&pool, &org).await.unwrap();
    df_db::insert_store(&pool, &store).await.unwrap();
    let cashier = Uuid::now_v7();
    let till = till(org.id, store.id, cashier);
    df_db::insert_till_session(&pool, &till).await.unwrap();
    let code = payout_code(org.id, store.id, "POSTAGE");
    insert_payout_code(&pool, &code).await.unwrap();

    let payout = TillPayout {
        id: Uuid::now_v7(),
        org_id: org.id,
        store_id: store.id,
        till_session_id: till.id,
        payout_code_id: code.id,
        amount: dec("25.0000"),
        payee: "Canada Post".to_string(),
        note: Some("Registered mail".to_string()),
        created_by: cashier,
        created_at: Utc::now(),
    };
    insert_till_payout(&pool, &payout).await.unwrap();
    let payouts = list_till_payouts(&pool, till.id).await.unwrap();
    assert_eq!(payouts, vec![payout]);

    let entry = PettyCashEntry {
        id: Uuid::now_v7(),
        org_id: org.id,
        store_id: store.id,
        till_session_id: till.id,
        kind: "out".to_string(),
        amount: dec("10.0000"),
        description: "Coffee filters".to_string(),
        created_by: cashier,
        created_at: Utc::now(),
    };
    insert_petty_cash_entry(&pool, &entry).await.unwrap();
    let entries = list_petty_cash_entries(&pool, till.id).await.unwrap();
    assert_eq!(entries, vec![entry]);

    let closeout = TillCloseout {
        id: Uuid::now_v7(),
        till_session_id: till.id,
        org_id: org.id,
        store_id: store.id,
        closed_by: cashier,
        opened_at: till.opened_at,
        closed_at: Utc::now(),
        opening_float: dec("150.0000"),
        expected_cash: dec("381.1088"),
        counted_cash: dec("381.1000"),
        over_short: dec("-0.0088"),
        total_payouts: dec("25.0000"),
        total_petty_cash_in: dec("50.0000"),
        total_petty_cash_out: dec("10.0000"),
        retained_float: dec("150.0000"),
        bank_deposit: dec("231.1000"),
        denominations_json: serde_json::json!([
            {"denomination": "100", "count": 3},
            {"denomination": "50", "count": 1},
        ]),
        notes: Some("End of day".to_string()),
        created_at: Utc::now(),
    };
    insert_till_closeout(&pool, &closeout).await.unwrap();
    let fetched = get_till_closeout(&pool, till.id).await.unwrap();
    assert_eq!(fetched, closeout);
    // One closeout per till: a second row for the same till
    // violates the unique index.
    let mut dup = closeout.clone();
    dup.id = Uuid::now_v7();
    assert!(insert_till_closeout(&pool, &dup).await.is_err());
    let history = list_till_closeouts(&pool, store.id, 20).await.unwrap();
    assert_eq!(history, vec![closeout]);
}
