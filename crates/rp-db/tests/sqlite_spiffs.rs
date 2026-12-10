//! SQLite tests for spiffs and commission (`rp_db::spiffs`,
//! migration `0026_spiffs_commission`).
//!
//! Covers: salesperson CRUD + lookup by linked user, spiff rule
//! CRUD + participants + the active-rule lookup (date range and
//! product match), accrual insert / unique-guard / void /
//! return-reduction / pay-marking, and commission-payment listing.

use chrono::{NaiveDate, Utc};
use rp_db::{CommissionPayment, Dialect, Salesperson, SpiffAccrual, SpiffRule, connect, migrate};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

async fn test_pool() -> rp_db::AnyPool {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    pool
}

fn rep(org_id: Uuid, name: &str, rate: &str) -> Salesperson {
    Salesperson {
        id: Uuid::now_v7(),
        org_id,
        display_name: name.to_string(),
        email: None,
        commission_rate_pct: dec(rate),
        active: true,
        user_id: None,
        created_at: Utc::now(),
    }
}

fn rule(org_id: Uuid, description: &str, spiff_type: &str, amount: &str) -> SpiffRule {
    SpiffRule {
        id: Uuid::now_v7(),
        org_id,
        description: description.to_string(),
        spiff_type: spiff_type.to_string(),
        amount: dec(amount),
        product_id: None,
        start_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        end_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        active: true,
        created_at: Utc::now(),
    }
}

fn accrual(
    org_id: Uuid,
    store_id: Uuid,
    tx_id: Uuid,
    line_id: Uuid,
    rep_id: Uuid,
    spiff_id: Uuid,
    amount: &str,
) -> SpiffAccrual {
    SpiffAccrual {
        id: Uuid::now_v7(),
        org_id,
        store_id,
        transaction_id: tx_id,
        transaction_line_id: line_id,
        salesperson_id: rep_id,
        spiff_id,
        amount: dec(amount),
        status: "accrued".to_string(),
        created_at: Utc::now(),
        paid_at: None,
    }
}

#[tokio::test]
async fn salesperson_crud_and_user_link() {
    let pool = test_pool().await;
    let org_id = Uuid::now_v7();
    // The rep's user link is a real FK to users(id): create the
    // org + user first, then link the rep to that user row.
    rp_db::insert_organization(
        &pool,
        &rp_db::models::Organization {
            id: org_id,
            name: "Test Paint Co".to_string(),
            default_currency: "USD".to_string(),
            enabled_modules: serde_json::json!({}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    let user = rp_db::auth::create_user(
        &pool,
        &rp_db::auth::NewUser {
            org_id,
            email: "ada@example.invalid".to_string(),
            display_name: "Ada".to_string(),
            password_hash: None,
            counter_pin_hash: None,
            badge_token_hash: None,
            role: rp_auth::Role::SalesAssociate,
            portal_customer_id: None,
            active: true,
        },
    )
    .await
    .unwrap();
    let user_id = user.id;
    let mut ada = rep(org_id, "Ada", "5");
    ada.user_id = Some(user_id);
    rp_db::insert_salesperson(&pool, &ada).await.unwrap();
    let fetched = rp_db::get_salesperson(&pool, ada.id).await.unwrap();
    assert_eq!(fetched, ada);
    assert_eq!(
        rp_db::salesperson_for_user(&pool, org_id, user_id)
            .await
            .unwrap()
            .unwrap()
            .id,
        ada.id
    );
    assert!(
        rp_db::salesperson_for_user(&pool, org_id, Uuid::now_v7())
            .await
            .unwrap()
            .is_none()
    );
    // Active-only list hides a deactivated rep; the full list keeps her.
    let mut inactive = ada.clone();
    inactive.active = false;
    rp_db::update_salesperson(&pool, &inactive).await.unwrap();
    assert!(
        rp_db::list_salespeople(&pool, org_id, false)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        rp_db::list_salespeople(&pool, org_id, true)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(rp_db::get_salesperson(&pool, Uuid::now_v7()).await.is_err());
}

#[tokio::test]
async fn spiff_rules_participants_and_active_lookup() {
    let pool = test_pool().await;
    let org_id = Uuid::now_v7();
    let product_id = Uuid::now_v7();
    let other_product = Uuid::now_v7();
    let ada = rep(org_id, "Ada", "5");
    rp_db::insert_salesperson(&pool, &ada).await.unwrap();
    let mut all_products = rule(org_id, "All paint $2/gal", "per_unit", "2");
    all_products.product_id = None;
    let mut one_product = rule(org_id, "Regal 10%", "pct_extension", "0.10");
    one_product.product_id = Some(product_id);
    let mut expired = rule(org_id, "Old deal", "per_unit", "5");
    expired.start_date = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    expired.end_date = NaiveDate::from_ymd_opt(2025, 12, 31).unwrap();
    for r in [&all_products, &one_product, &expired] {
        rp_db::insert_spiff(&pool, r).await.unwrap();
    }
    let mut tx = pool.begin().await.unwrap();
    rp_db::set_spiff_participants(&mut tx, all_products.id, &[ada.id])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        rp_db::list_spiff_participants(&pool, all_products.id)
            .await
            .unwrap(),
        vec![ada.id]
    );
    let on = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    // The matching product sees both live rules; the other product
    // sees only the all-products rule; the expired rule never shows.
    let found = rp_db::list_active_spiffs_for_sale(&pool, org_id, product_id, on)
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    let found = rp_db::list_active_spiffs_for_sale(&pool, org_id, other_product, on)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, all_products.id);
    // Deactivate: the rule drops out of the active lookup but stays listed.
    let mut off = all_products.clone();
    off.active = false;
    rp_db::update_spiff(&pool, &off).await.unwrap();
    let found = rp_db::list_active_spiffs_for_sale(&pool, org_id, other_product, on)
        .await
        .unwrap();
    assert!(found.is_empty());
    assert_eq!(
        rp_db::list_spiffs(&pool, org_id, true).await.unwrap().len(),
        3
    );
    assert_eq!(
        rp_db::list_spiffs(&pool, org_id, false)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn accrual_lifecycle_void_reduce_pay() {
    let pool = test_pool().await;
    let org_id = Uuid::now_v7();
    let store_id = Uuid::now_v7();
    let tx_id = Uuid::now_v7();
    let line_id = Uuid::now_v7();
    let rep_id = Uuid::now_v7();
    let spiff_id = Uuid::now_v7();
    let first = accrual(org_id, store_id, tx_id, line_id, rep_id, spiff_id, "10.00");
    rp_db::insert_spiff_accrual(&pool, &first).await.unwrap();
    // The unique index refuses a second accrual for the same
    // line + rule + rep.
    let duplicate = accrual(org_id, store_id, tx_id, line_id, rep_id, spiff_id, "10.00");
    assert!(
        rp_db::insert_spiff_accrual(&pool, &duplicate)
            .await
            .is_err()
    );
    // A half return halves the open accrual; a full return voids it.
    let mut tx = pool.begin().await.unwrap();
    rp_db::reduce_accruals_for_returned_line(&mut tx, line_id, dec("1"), dec("2"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let rows = rp_db::list_accruals_for_transaction(&pool, tx_id)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].amount, dec("5.00"));
    assert_eq!(rows[0].status, "accrued");
    let mut tx = pool.begin().await.unwrap();
    rp_db::reduce_accruals_for_returned_line(&mut tx, line_id, dec("2"), dec("2"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let rows = rp_db::list_accruals_for_transaction(&pool, tx_id)
        .await
        .unwrap();
    assert_eq!(rows[0].amount, dec("0"));
    assert_eq!(rows[0].status, "voided");
    // Voiding a transaction only touches still-accrued rows.
    let line2 = Uuid::now_v7();
    let second = accrual(org_id, store_id, tx_id, line2, rep_id, spiff_id, "4.00");
    rp_db::insert_spiff_accrual(&pool, &second).await.unwrap();
    assert_eq!(
        rp_db::void_accruals_for_transaction(&pool, tx_id)
            .await
            .unwrap(),
        1
    );
    // Pay-marking flips accrued rows in the period to paid.
    let third = accrual(
        org_id,
        store_id,
        tx_id,
        Uuid::now_v7(),
        rep_id,
        spiff_id,
        "7.50",
    );
    rp_db::insert_spiff_accrual(&pool, &third).await.unwrap();
    let today = Utc::now().date_naive();
    assert_eq!(
        rp_db::mark_accruals_paid_for_period(&pool, org_id, rep_id, today, today, Utc::now())
            .await
            .unwrap(),
        1
    );
    let rows = rp_db::list_spiff_accruals(&pool, org_id, Some(rep_id), Some("paid"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].amount, dec("7.50"));
    assert!(rows[0].paid_at.is_some());
}

#[tokio::test]
async fn commission_payments_listed_by_period() {
    let pool = test_pool().await;
    let org_id = Uuid::now_v7();
    let rep_id = Uuid::now_v7();
    let pay = |start: NaiveDate, end: NaiveDate, amount: &str| CommissionPayment {
        id: Uuid::now_v7(),
        org_id,
        salesperson_id: rep_id,
        period_start: start,
        period_end: end,
        amount: dec(amount),
        note: None,
        paid_at: Utc::now(),
        created_at: Utc::now(),
    };
    let nov = (
        NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
        NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
    );
    let dec_range = (
        NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
    );
    rp_db::insert_commission_payment(&pool, &pay(nov.0, nov.1, "100.00"))
        .await
        .unwrap();
    rp_db::insert_commission_payment(&pool, &pay(dec_range.0, dec_range.1, "50.00"))
        .await
        .unwrap();
    let rows = rp_db::list_commission_payments(&pool, rep_id, nov.0, nov.1)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].amount, dec("100.00"));
}
