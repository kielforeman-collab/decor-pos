//! Real till close-out repositories (idea #4, Dec 2, 2026;
//! migration `0028_till_closeout`).
//!
//! The old Decor Enterprise app closed the day with a float count,
//! a cash-out, payouts from the till, a petty-cash ledger and a
//! bank deposit report (`frmDailyTillFloatCount`,
//! `frmDailyTillCashOut`, `frmPayOut`,
//! `FrmMiscellaneousPayoutCodes`, `FrmReportingPettyCash`,
//! `FrmReportingDailyBankDeposit`). Decor-pos had only the till
//! open/close + Z-report; this module is the persistence half:
//!
//! * [`PayoutCode`] — a coded reason a payout can be made for.
//!   `code` is unique per store.
//! * [`TillPayout`] — one cash payout from an open till.
//! * [`PettyCashEntry`] — one petty-cash ledger row; `kind` is
//!   `in` (float top-up from the safe) or `out` (small cash spend).
//! * [`TillCloseout`] — one row per closed till: the full
//!   close-out figures plus the denomination breakdown that
//!   produced the counted total, as JSON.
//!
//! Write functions are generic over any sqlx executor, like
//! `transactions.rs`: pass `&pool` standalone, `&mut tx` inside a
//! transaction. Read functions take `&AnyPool`.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{AnyPool, Executor};
use uuid::Uuid;

use crate::codec::*;
use crate::error::DbError;

/// One payout code (a coded reason for a payout from the till).
/// `is_active = false` keeps old payouts readable but blocks new
/// ones under the code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PayoutCode {
    pub id: Uuid,
    pub org_id: Uuid,
    pub store_id: Uuid,
    pub code: String,
    pub description: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

/// One cash payout from a till.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TillPayout {
    pub id: Uuid,
    pub org_id: Uuid,
    pub store_id: Uuid,
    pub till_session_id: Uuid,
    pub payout_code_id: Uuid,
    pub amount: Decimal,
    pub payee: String,
    pub note: Option<String>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
}

/// One petty-cash ledger row. `kind` is `in` | `out`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PettyCashEntry {
    pub id: Uuid,
    pub org_id: Uuid,
    pub store_id: Uuid,
    pub till_session_id: Uuid,
    pub kind: String,
    pub amount: Decimal,
    pub description: String,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
}

/// One row of `till_closeouts`: the full close-out figures for one
/// closed till. `denominations_json` is the count breakdown that
/// produced `counted_cash` (a JSON array of
/// `{"denomination": "20.00", "count": 3}` objects).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TillCloseout {
    pub id: Uuid,
    pub till_session_id: Uuid,
    pub org_id: Uuid,
    pub store_id: Uuid,
    pub closed_by: Uuid,
    pub opened_at: DateTime<Utc>,
    pub closed_at: DateTime<Utc>,
    pub opening_float: Decimal,
    pub expected_cash: Decimal,
    pub counted_cash: Decimal,
    pub over_short: Decimal,
    pub total_payouts: Decimal,
    pub total_petty_cash_in: Decimal,
    pub total_petty_cash_out: Decimal,
    pub retained_float: Decimal,
    pub bank_deposit: Decimal,
    pub denominations_json: serde_json::Value,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
}

fn payout_code_from_row(row: &sqlx::any::AnyRow) -> Result<PayoutCode, DbError> {
    Ok(PayoutCode {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        store_id: uuid_col(row, "store_id")?,
        code: text_col(row, "code")?,
        description: text_col(row, "description")?,
        is_active: bool_col(row, "is_active")?,
        created_at: dt_col(row, "created_at")?,
    })
}

fn till_payout_from_row(row: &sqlx::any::AnyRow) -> Result<TillPayout, DbError> {
    Ok(TillPayout {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        store_id: uuid_col(row, "store_id")?,
        till_session_id: uuid_col(row, "till_session_id")?,
        payout_code_id: uuid_col(row, "payout_code_id")?,
        amount: dec_col(row, "amount")?,
        payee: text_col(row, "payee")?,
        note: opt_text_col(row, "note")?,
        created_by: uuid_col(row, "created_by")?,
        created_at: dt_col(row, "created_at")?,
    })
}

fn petty_cash_entry_from_row(row: &sqlx::any::AnyRow) -> Result<PettyCashEntry, DbError> {
    Ok(PettyCashEntry {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        store_id: uuid_col(row, "store_id")?,
        till_session_id: uuid_col(row, "till_session_id")?,
        kind: text_col(row, "kind")?,
        amount: dec_col(row, "amount")?,
        description: text_col(row, "description")?,
        created_by: uuid_col(row, "created_by")?,
        created_at: dt_col(row, "created_at")?,
    })
}

fn till_closeout_from_row(row: &sqlx::any::AnyRow) -> Result<TillCloseout, DbError> {
    Ok(TillCloseout {
        id: uuid_col(row, "id")?,
        till_session_id: uuid_col(row, "till_session_id")?,
        org_id: uuid_col(row, "org_id")?,
        store_id: uuid_col(row, "store_id")?,
        closed_by: uuid_col(row, "closed_by")?,
        opened_at: dt_col(row, "opened_at")?,
        closed_at: dt_col(row, "closed_at")?,
        opening_float: dec_col(row, "opening_float")?,
        expected_cash: dec_col(row, "expected_cash")?,
        counted_cash: dec_col(row, "counted_cash")?,
        over_short: dec_col(row, "over_short")?,
        total_payouts: dec_col(row, "total_payouts")?,
        total_petty_cash_in: dec_col(row, "total_petty_cash_in")?,
        total_petty_cash_out: dec_col(row, "total_petty_cash_out")?,
        retained_float: dec_col(row, "retained_float")?,
        bank_deposit: dec_col(row, "bank_deposit")?,
        denominations_json: json_col(row, "denominations_json")?,
        notes: opt_text_col(row, "notes")?,
        created_at: dt_col(row, "created_at")?,
    })
}

// --- payout codes -----------------------------------------------------------

pub async fn insert_payout_code<'e, E>(executor: E, code: &PayoutCode) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO payout_codes (id, org_id, store_id, code, description, is_active, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(uuid_str(code.id))
    .bind(uuid_str(code.org_id))
    .bind(uuid_str(code.store_id))
    .bind(&code.code)
    .bind(&code.description)
    .bind(code.is_active)
    .bind(dt_str(code.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn get_payout_code(pool: &AnyPool, id: Uuid) -> Result<PayoutCode, DbError> {
    let row = sqlx::query("SELECT * FROM payout_codes WHERE id = $1")
        .bind(uuid_str(id))
        .fetch_one(pool)
        .await
        .map_err(not_found(&format!("payout code {id}")))?;
    payout_code_from_row(&row)
}

/// Payout codes for a store, active first then by code. With
/// `include_inactive = false` only active codes are returned.
pub async fn list_payout_codes(
    pool: &AnyPool,
    store_id: Uuid,
    include_inactive: bool,
) -> Result<Vec<PayoutCode>, DbError> {
    let rows = if include_inactive {
        sqlx::query(
            "SELECT * FROM payout_codes WHERE store_id = $1 ORDER BY is_active DESC, code ASC",
        )
        .bind(uuid_str(store_id))
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(
            "SELECT * FROM payout_codes WHERE store_id = $1 AND is_active = $2 ORDER BY code ASC",
        )
        .bind(uuid_str(store_id))
        .bind(true)
        .fetch_all(pool)
        .await?
    };
    rows.iter().map(payout_code_from_row).collect()
}

pub async fn set_payout_code_active(
    pool: &AnyPool,
    id: Uuid,
    is_active: bool,
) -> Result<(), DbError> {
    sqlx::query("UPDATE payout_codes SET is_active = $1 WHERE id = $2")
        .bind(is_active)
        .bind(uuid_str(id))
        .execute(pool)
        .await?;
    Ok(())
}

// --- till payouts -----------------------------------------------------------

pub async fn insert_till_payout<'e, E>(executor: E, payout: &TillPayout) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO till_payouts (id, org_id, store_id, till_session_id, payout_code_id, amount, payee, note, created_by, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(uuid_str(payout.id))
    .bind(uuid_str(payout.org_id))
    .bind(uuid_str(payout.store_id))
    .bind(uuid_str(payout.till_session_id))
    .bind(uuid_str(payout.payout_code_id))
    .bind(dec_str(payout.amount))
    .bind(&payout.payee)
    .bind(&payout.note)
    .bind(uuid_str(payout.created_by))
    .bind(dt_str(payout.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

/// Payouts for one till, oldest first.
pub async fn list_till_payouts(
    pool: &AnyPool,
    till_session_id: Uuid,
) -> Result<Vec<TillPayout>, DbError> {
    let rows = sqlx::query(
        "SELECT * FROM till_payouts WHERE till_session_id = $1 ORDER BY created_at ASC",
    )
    .bind(uuid_str(till_session_id))
    .fetch_all(pool)
    .await?;
    rows.iter().map(till_payout_from_row).collect()
}

// --- petty cash -------------------------------------------------------------

pub async fn insert_petty_cash_entry<'e, E>(
    executor: E,
    entry: &PettyCashEntry,
) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO petty_cash_entries (id, org_id, store_id, till_session_id, kind, amount, description, created_by, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(uuid_str(entry.id))
    .bind(uuid_str(entry.org_id))
    .bind(uuid_str(entry.store_id))
    .bind(uuid_str(entry.till_session_id))
    .bind(&entry.kind)
    .bind(dec_str(entry.amount))
    .bind(&entry.description)
    .bind(uuid_str(entry.created_by))
    .bind(dt_str(entry.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

/// Petty-cash entries for one till, oldest first.
pub async fn list_petty_cash_entries(
    pool: &AnyPool,
    till_session_id: Uuid,
) -> Result<Vec<PettyCashEntry>, DbError> {
    let rows = sqlx::query(
        "SELECT * FROM petty_cash_entries WHERE till_session_id = $1 ORDER BY created_at ASC",
    )
    .bind(uuid_str(till_session_id))
    .fetch_all(pool)
    .await?;
    rows.iter().map(petty_cash_entry_from_row).collect()
}

// --- till closeouts ---------------------------------------------------------

pub async fn insert_till_closeout<'e, E>(
    executor: E,
    closeout: &TillCloseout,
) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO till_closeouts (id, till_session_id, org_id, store_id, closed_by, opened_at, closed_at, opening_float, expected_cash, counted_cash, over_short, total_payouts, total_petty_cash_in, total_petty_cash_out, retained_float, bank_deposit, denominations_json, notes, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
    )
    .bind(uuid_str(closeout.id))
    .bind(uuid_str(closeout.till_session_id))
    .bind(uuid_str(closeout.org_id))
    .bind(uuid_str(closeout.store_id))
    .bind(uuid_str(closeout.closed_by))
    .bind(dt_str(closeout.opened_at))
    .bind(dt_str(closeout.closed_at))
    .bind(dec_str(closeout.opening_float))
    .bind(dec_str(closeout.expected_cash))
    .bind(dec_str(closeout.counted_cash))
    .bind(dec_str(closeout.over_short))
    .bind(dec_str(closeout.total_payouts))
    .bind(dec_str(closeout.total_petty_cash_in))
    .bind(dec_str(closeout.total_petty_cash_out))
    .bind(dec_str(closeout.retained_float))
    .bind(dec_str(closeout.bank_deposit))
    .bind(closeout.denominations_json.to_string())
    .bind(&closeout.notes)
    .bind(dt_str(closeout.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn get_till_closeout(
    pool: &AnyPool,
    till_session_id: Uuid,
) -> Result<TillCloseout, DbError> {
    let row = sqlx::query("SELECT * FROM till_closeouts WHERE till_session_id = $1")
        .bind(uuid_str(till_session_id))
        .fetch_one(pool)
        .await
        .map_err(not_found(&format!(
            "till closeout for till {till_session_id}"
        )))?;
    till_closeout_from_row(&row)
}

/// Closeouts for a store, newest first, capped at `limit`.
pub async fn list_till_closeouts(
    pool: &AnyPool,
    store_id: Uuid,
    limit: i64,
) -> Result<Vec<TillCloseout>, DbError> {
    let rows = sqlx::query(
        "SELECT * FROM till_closeouts WHERE store_id = $1 ORDER BY closed_at DESC LIMIT $2",
    )
    .bind(uuid_str(store_id))
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(till_closeout_from_row).collect()
}
