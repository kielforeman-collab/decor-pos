//! SQLite round-trip for the per-store hardware settings
//! (`store_hardware_settings`, migration `0021`): absent until
//! saved, upsert replaces the whole row, and `None` fields survive
//! the trip as "unset" (env vars / defaults still govern).

use chrono::Utc;
use df_db::models::{HardwareSettings, Organization, Store};
use df_db::{Dialect, connect, get_hardware_settings, migrate, upsert_hardware_settings};
use uuid::Uuid;

async fn test_pool() -> df_db::AnyPool {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    pool
}

async fn test_store(pool: &df_db::AnyPool) -> Uuid {
    let org_id = Uuid::now_v7();
    df_db::insert_organization(
        pool,
        &Organization {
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
    let store_id = Uuid::now_v7();
    df_db::insert_store(
        pool,
        &Store {
            id: store_id,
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
        },
    )
    .await
    .unwrap();
    store_id
}

#[tokio::test]
async fn hardware_settings_absent_until_saved() {
    let pool = test_pool().await;
    let store_id = test_store(&pool).await;
    assert_eq!(
        get_hardware_settings(&pool, store_id).await.unwrap(),
        None,
        "no row exists before anything is saved"
    );
}

#[tokio::test]
async fn hardware_settings_round_trip_and_upsert_replaces() {
    let pool = test_pool().await;
    let store_id = test_store(&pool).await;

    let mut settings = HardwareSettings::blank(store_id);
    settings.receipt_printer_host = Some("192.168.1.50".to_string());
    settings.receipt_printer_port = Some(9100);
    settings.zpl_printer_host = Some("192.168.1.51".to_string());
    settings.zpl_printer_port = Some(9100);
    settings.terminal_provider = Some("stripe_terminal".to_string());
    settings.terminal_reader_id = Some("tmr_FakeReader".to_string());
    settings.terminal_location_id = Some("tml_FakeLocation".to_string());
    upsert_hardware_settings(&pool, &settings).await.unwrap();
    assert_eq!(
        get_hardware_settings(&pool, store_id).await.unwrap(),
        Some(settings.clone()),
        "every field survives the round-trip"
    );
    assert_eq!(
        settings.receipt_printer_target().as_deref(),
        Some("192.168.1.50:9100")
    );
    assert_eq!(
        settings.zpl_printer_target().as_deref(),
        Some("192.168.1.51:9100")
    );

    // A second upsert replaces the row in place (no duplicate) and
    // clearing a field back to None persists as unset.
    settings.receipt_printer_host = None;
    settings.receipt_printer_port = None;
    settings.terminal_reader_id = None;
    upsert_hardware_settings(&pool, &settings).await.unwrap();
    let reloaded = get_hardware_settings(&pool, store_id)
        .await
        .unwrap()
        .expect("row still exists after upsert");
    assert_eq!(reloaded, settings);
    assert_eq!(reloaded.receipt_printer_target(), None);
    assert_eq!(reloaded.terminal_reader_id, None);
    // Untouched fields are preserved by the upsert.
    assert_eq!(
        reloaded.zpl_printer_target().as_deref(),
        Some("192.168.1.51:9100")
    );
    assert_eq!(
        reloaded.terminal_provider.as_deref(),
        Some("stripe_terminal")
    );
}

#[tokio::test]
async fn blank_hardware_settings_have_no_targets() {
    let settings = HardwareSettings::blank(Uuid::now_v7());
    assert_eq!(settings.receipt_printer_target(), None);
    assert_eq!(settings.zpl_printer_target(), None);
    // A host without a port (or vice versa) is not a target.
    let mut partial = settings.clone();
    partial.receipt_printer_host = Some("192.168.1.50".to_string());
    assert_eq!(partial.receipt_printer_target(), None);
}
