//! SQLite round-trip for the mobile outbox idempotency records
//! (`mobile_idempotency_keys`, migration `0022`): a key is absent
//! until recorded, a recorded result reads back verbatim, a
//! duplicate insert of the same key + flow is a no-op, and the
//! same key under a different flow is a different record.

use chrono::Utc;
use df_db::mobile_idempotency::flow;
use df_db::{
    Dialect, MobileIdempotencyRow, connect, get_mobile_idempotency_result,
    insert_mobile_idempotency_result, migrate,
};
use uuid::Uuid;

async fn test_pool() -> df_db::AnyPool {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    pool
}

fn row(key: &str, flow: &str) -> MobileIdempotencyRow {
    MobileIdempotencyRow {
        idempotency_key: key.to_string(),
        flow: flow.to_string(),
        resource_id: Some(Uuid::now_v7()),
        result_json: r#"{"status":"delivered"}"#.to_string(),
        created_at: Utc::now(),
    }
}

#[tokio::test]
async fn mobile_idempotency_absent_until_recorded() {
    let pool = test_pool().await;
    assert_eq!(
        get_mobile_idempotency_result(&pool, flow::POD, "key-1")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn mobile_idempotency_round_trip_and_duplicate_noop() {
    let pool = test_pool().await;
    insert_mobile_idempotency_result(&pool, &row("key-1", flow::POD))
        .await
        .unwrap();
    let stored = get_mobile_idempotency_result(&pool, flow::POD, "key-1")
        .await
        .unwrap()
        .expect("recorded result reads back");
    assert_eq!(stored.result_json, r#"{"status":"delivered"}"#);
    assert_eq!(stored.flow, flow::POD);

    // A concurrent replay's insert is a no-op: the original row
    // (and its result) survives untouched.
    let mut duplicate = row("key-1", flow::POD);
    duplicate.result_json = r#"{"status":"something-else"}"#.to_string();
    insert_mobile_idempotency_result(&pool, &duplicate)
        .await
        .unwrap();
    let stored = get_mobile_idempotency_result(&pool, flow::POD, "key-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.result_json, r#"{"status":"delivered"}"#);

    // Same key, different flow: a different record.
    assert_eq!(
        get_mobile_idempotency_result(&pool, flow::PO_RECEIVE, "key-1")
            .await
            .unwrap(),
        None
    );
    insert_mobile_idempotency_result(&pool, &row("key-1", flow::PO_RECEIVE))
        .await
        .unwrap();
    assert!(
        get_mobile_idempotency_result(&pool, flow::PO_RECEIVE, "key-1")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        get_mobile_idempotency_result(&pool, flow::POD, "key-1")
            .await
            .unwrap()
            .is_some(),
        "the pod record is untouched by the po_receive record"
    );
}
