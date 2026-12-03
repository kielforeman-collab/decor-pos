//! Order-deposit repositories (migration `0029`).
//!
//! Write functions are generic over any sqlx executor so the edge
//! can run them inside one local SQLite transaction (`&mut *tx`).
//! The deposit ledger is append-only: a refund changes the row's
//! `status` to `refunded` and writes a negative `payments` row on
//! the order (same shape as return refunds) — it never deletes or
//! negates the deposit row itself.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::{AnyPool, Executor};
use uuid::Uuid;

use crate::codec::*;
use crate::error::DbError;
use crate::models::OrderDeposit;

fn order_deposit_from_row(row: &sqlx::any::AnyRow) -> Result<OrderDeposit, DbError> {
    Ok(OrderDeposit {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        store_id: uuid_col(row, "store_id")?,
        order_id: uuid_col(row, "order_id")?,
        customer_id: opt_uuid_col(row, "customer_id")?,
        amount: dec_col(row, "amount")?,
        tender: text_col(row, "tender")?,
        reference: opt_text_col(row, "reference")?,
        note: opt_text_col(row, "note")?,
        status: text_col(row, "status")?,
        received_by: opt_uuid_col(row, "received_by")?,
        created_at: dt_col(row, "created_at")?,
        resolved_at: opt_dt_col(row, "resolved_at")?,
    })
}

pub async fn insert_order_deposit<'e, E>(executor: E, deposit: &OrderDeposit) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO order_deposits (id, org_id, store_id, order_id, customer_id, amount, tender, reference, note, status, received_by, created_at, resolved_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(uuid_str(deposit.id))
    .bind(uuid_str(deposit.org_id))
    .bind(uuid_str(deposit.store_id))
    .bind(uuid_str(deposit.order_id))
    .bind(opt_uuid_str(deposit.customer_id))
    .bind(dec_str(deposit.amount))
    .bind(&deposit.tender)
    .bind(&deposit.reference)
    .bind(&deposit.note)
    .bind(&deposit.status)
    .bind(opt_uuid_str(deposit.received_by))
    .bind(dt_str(deposit.created_at))
    .bind(opt_dt_str(deposit.resolved_at))
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn get_order_deposit(pool: &AnyPool, id: Uuid) -> Result<OrderDeposit, DbError> {
    get_order_deposit_exec(pool, id).await
}

pub async fn get_order_deposit_exec<'e, E>(executor: E, id: Uuid) -> Result<OrderDeposit, DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    let row = sqlx::query("SELECT * FROM order_deposits WHERE id = $1")
        .bind(uuid_str(id))
        .fetch_one(executor)
        .await
        .map_err(not_found(&format!("order deposit {id}")))?;
    order_deposit_from_row(&row)
}

/// Deposits on one order, oldest first (the ledger order the
/// back-office deposit screen shows).
pub async fn list_deposits_for_order_exec<'e, E>(
    executor: E,
    order_id: Uuid,
) -> Result<Vec<OrderDeposit>, DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    let rows =
        sqlx::query("SELECT * FROM order_deposits WHERE order_id = $1 ORDER BY created_at ASC")
            .bind(uuid_str(order_id))
            .fetch_all(executor)
            .await?;
    rows.iter().map(order_deposit_from_row).collect()
}

pub async fn list_deposits_for_order(
    pool: &AnyPool,
    order_id: Uuid,
) -> Result<Vec<OrderDeposit>, DbError> {
    list_deposits_for_order_exec(pool, order_id).await
}

/// Every deposit at a store, newest first — the
/// `FrmReportingOrderDeposit` list.
pub async fn list_deposits_for_store(
    pool: &AnyPool,
    store_id: Uuid,
) -> Result<Vec<OrderDeposit>, DbError> {
    let rows =
        sqlx::query("SELECT * FROM order_deposits WHERE store_id = $1 ORDER BY created_at DESC")
            .bind(uuid_str(store_id))
            .fetch_all(pool)
            .await?;
    rows.iter().map(order_deposit_from_row).collect()
}

/// Move a deposit out of `held` (`applied` or `refunded`) and
/// stamp when it resolved. The caller writes the matching
/// `payments` row (and the `deposit_paid` sync) in the same
/// transaction.
pub async fn set_order_deposit_status<'e, E>(
    executor: E,
    id: Uuid,
    status: &str,
    resolved_at: DateTime<Utc>,
) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("UPDATE order_deposits SET status = $1, resolved_at = $2 WHERE id = $3")
        .bind(status)
        .bind(dt_str(resolved_at))
        .bind(uuid_str(id))
        .execute(executor)
        .await?;
    Ok(())
}

/// Sum of an order's deposits in `held` + `applied` — what
/// `transactions.deposit_paid` must read. Refunded deposits count
/// for nothing: the money went back.
pub fn deposited_total(deposits: &[OrderDeposit]) -> Decimal {
    deposits
        .iter()
        .filter(|d| d.status == "held" || d.status == "applied")
        .fold(Decimal::ZERO, |acc, d| acc + d.amount)
}
