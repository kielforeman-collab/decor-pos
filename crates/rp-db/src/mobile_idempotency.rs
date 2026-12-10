//! Mobile outbox idempotency records (post-v1.3.0 roadmap item 5).
//!
//! One row per client-generated idempotency key + flow: the JSON
//! result of the first application of a mobile mutation (POD,
//! cycle-count scan/reconcile, PO receive). A replay of the same
//! key returns the stored result and applies nothing again — the
//! same pattern as `portal_payments` for bill pay (migration
//! 0010), generalized to these flows. The table lives in migration
//! `0022_mobile_idempotency` (both dialects).

use chrono::{DateTime, Utc};
use sqlx::AnyPool;
use uuid::Uuid;

use crate::codec::*;
use crate::error::DbError;

/// The flow a key belongs to. Stored as the plain string; the
/// key + flow pair is the dedup identity.
pub mod flow {
    pub const POD: &str = "pod";
    pub const COUNT_SCAN: &str = "count_scan";
    pub const COUNT_RECONCILE: &str = "count_reconcile";
    pub const PO_RECEIVE: &str = "po_receive";
}

/// One row of `mobile_idempotency_keys`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileIdempotencyRow {
    pub idempotency_key: String,
    pub flow: String,
    pub resource_id: Option<Uuid>,
    pub result_json: String,
    pub created_at: DateTime<Utc>,
}

fn mobile_idempotency_from_row(row: &sqlx::any::AnyRow) -> Result<MobileIdempotencyRow, DbError> {
    Ok(MobileIdempotencyRow {
        idempotency_key: text_col(row, "idempotency_key")?,
        flow: text_col(row, "flow")?,
        resource_id: opt_uuid_col(row, "resource_id")?,
        result_json: text_col(row, "result_json")?,
        created_at: dt_col(row, "created_at")?,
    })
}

/// Record the result of a first application. A concurrent replay
/// that already inserted the same key + flow is a no-op (`ON
/// CONFLICT DO NOTHING`) — the caller returns its own fresh result,
/// which is the same mutation applied once.
pub async fn insert_mobile_idempotency_result<'e, E>(
    executor: E,
    row: &MobileIdempotencyRow,
) -> Result<(), DbError>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO mobile_idempotency_keys (idempotency_key, flow, resource_id, result_json, created_at) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (idempotency_key, flow) DO NOTHING",
    )
    .bind(&row.idempotency_key)
    .bind(&row.flow)
    .bind(row.resource_id.map(uuid_str))
    .bind(&row.result_json)
    .bind(dt_str(row.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

/// The stored result for a key + flow, if this mutation was
/// already applied.
pub async fn get_mobile_idempotency_result(
    pool: &AnyPool,
    flow: &str,
    idempotency_key: &str,
) -> Result<Option<MobileIdempotencyRow>, DbError> {
    let row = sqlx::query(
        "SELECT * FROM mobile_idempotency_keys WHERE idempotency_key = $1 AND flow = $2",
    )
    .bind(idempotency_key)
    .bind(flow)
    .fetch_optional(pool)
    .await?;
    match row {
        None => Ok(None),
        Some(row) => Ok(Some(mobile_idempotency_from_row(&row)?)),
    }
}
