//! SQLite tests for promotional pricing (`rp_db::promotions`,
//! migration `0030_promotions`).
//!
//! Covers: CRUD round-trip (product scope + fixed price, category
//! scope + pct off), update/end, the active-window lookup
//! (`active` flag + inclusive date range), and the table CHECKs
//! rejecting scope/value XOR violations. All dates are relative
//! to today — never hardcoded.

use chrono::{Duration, NaiveDate, Utc};
use rp_db::{Dialect, Promotion, connect, migrate};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

async fn test_pool() -> rp_db::AnyPool {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    pool
}

fn promo(org_id: Uuid, name: &str, start_offset: i64, end_offset: i64) -> Promotion {
    Promotion {
        id: Uuid::now_v7(),
        org_id,
        name: name.to_string(),
        product_id: Some(Uuid::now_v7()),
        category: None,
        promo_price: Some(dec("79.99")),
        pct_off: None,
        start_date: today() + Duration::days(start_offset),
        end_date: today() + Duration::days(end_offset),
        active: true,
        created_at: Utc::now(),
    }
}

#[tokio::test]
async fn promotion_crud_and_update() {
    let pool = test_pool().await;
    let org_id = Uuid::now_v7();

    let product_promo = promo(org_id, "Regal sale", -1, 6);
    rp_db::insert_promotion(&pool, &product_promo)
        .await
        .unwrap();
    assert_eq!(
        rp_db::get_promotion(&pool, product_promo.id).await.unwrap(),
        product_promo
    );

    // Category scope + pct off round-trips too.
    let mut category_promo = promo(org_id, "Interior week", 0, 0);
    category_promo.product_id = None;
    category_promo.category = Some("INTERIOR".to_string());
    category_promo.promo_price = None;
    category_promo.pct_off = Some(dec("25"));
    rp_db::insert_promotion(&pool, &category_promo)
        .await
        .unwrap();
    assert_eq!(
        rp_db::get_promotion(&pool, category_promo.id)
            .await
            .unwrap(),
        category_promo
    );

    // Another org's promotions never leak into the list.
    let other = promo(Uuid::now_v7(), "Other org", -1, 6);
    rp_db::insert_promotion(&pool, &other).await.unwrap();
    assert_eq!(
        rp_db::list_promotions(&pool, org_id, true)
            .await
            .unwrap()
            .len(),
        2
    );

    // Update: move the product promo to a category pct-off, then
    // end it; the default list drops ended rows.
    let mut updated = product_promo.clone();
    updated.name = "Interior week (moved)".to_string();
    updated.product_id = None;
    updated.category = Some("INTERIOR".to_string());
    updated.promo_price = None;
    updated.pct_off = Some(dec("10"));
    rp_db::update_promotion(&pool, &updated).await.unwrap();
    assert_eq!(
        rp_db::get_promotion(&pool, updated.id).await.unwrap(),
        updated
    );

    updated.active = false;
    rp_db::update_promotion(&pool, &updated).await.unwrap();
    let listed = rp_db::list_promotions(&pool, org_id, false).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, category_promo.id);
    assert_eq!(
        rp_db::list_promotions(&pool, org_id, true)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn active_window_is_inclusive_and_flag_gated() {
    let pool = test_pool().await;
    let org_id = Uuid::now_v7();

    let in_window = promo(org_id, "now", -3, 3);
    let starts_today = promo(org_id, "starts today", 0, 3);
    let ends_today = promo(org_id, "ends today", -3, 0);
    let expired = promo(org_id, "expired", -10, -1);
    let upcoming = promo(org_id, "upcoming", 1, 10);
    let mut ended = promo(org_id, "ended early", -3, 3);
    ended.active = false;
    for p in [
        &in_window,
        &starts_today,
        &ends_today,
        &expired,
        &upcoming,
        &ended,
    ] {
        rp_db::insert_promotion(&pool, p).await.unwrap();
    }

    let active = rp_db::list_active_promotions(&pool, org_id, today())
        .await
        .unwrap();
    let names: Vec<&str> = active.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.contains(&"now"));
    assert!(names.contains(&"starts today"));
    assert!(names.contains(&"ends today"));

    // Yesterday the expired one was still in force and the
    // starts-today one was not.
    let yesterday = rp_db::list_active_promotions(&pool, org_id, today() - Duration::days(1))
        .await
        .unwrap();
    let names: Vec<&str> = yesterday.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"expired"), "{names:?}");
    assert!(!names.contains(&"starts today"), "{names:?}");
}

#[tokio::test]
async fn check_constraints_reject_scope_and_value_violations() {
    let pool = test_pool().await;
    let org_id = Uuid::now_v7();

    // Both scopes set.
    let mut both_scopes = promo(org_id, "both scopes", -1, 6);
    both_scopes.category = Some("INTERIOR".to_string());
    assert!(rp_db::insert_promotion(&pool, &both_scopes).await.is_err());

    // Neither scope.
    let mut no_scope = promo(org_id, "no scope", -1, 6);
    no_scope.product_id = None;
    assert!(rp_db::insert_promotion(&pool, &no_scope).await.is_err());

    // Both values set.
    let mut both_values = promo(org_id, "both values", -1, 6);
    both_values.pct_off = Some(dec("10"));
    assert!(rp_db::insert_promotion(&pool, &both_values).await.is_err());

    // Neither value.
    let mut no_value = promo(org_id, "no value", -1, 6);
    no_value.promo_price = None;
    assert!(rp_db::insert_promotion(&pool, &no_value).await.is_err());

    // Backwards dates.
    let backwards = promo(org_id, "backwards", 6, -1);
    assert!(rp_db::insert_promotion(&pool, &backwards).await.is_err());
}
