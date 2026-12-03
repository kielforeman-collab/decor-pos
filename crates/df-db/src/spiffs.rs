//! Spiffs and commission repositories (idea #1, Dec 2, 2026;
//! migration `0026_spiffs_commission`).
//!
//! The old Decor Enterprise app paid per-item bonuses (spiffs) to
//! sales staff and reported commission per rep
//! (`FrmMiscellaneousSpiff`, `FrmSpiffInquiry`,
//! `FrmReportingCommission`, `FrmReportingSalesByRepByCustomer`).
//! Decor-pos had no salesperson tracking at all; this module is the
//! persistence half:
//!
//! * [`Salesperson`] — a rep (not a login account; `user_id` is an
//!   optional link to `users(id)`).
//! * [`SpiffRule`] — one bonus rule. `spiff_type` mirrors the old
//!   app's `spd_spifftype`: `per_unit` (fixed dollars per unit),
//!   `pct_extension` (fraction of the line extension), `pct_margin`
//!   (fraction of the line margin, floored at zero). `amount` is
//!   dollars for `per_unit`, a fraction for the percent types.
//!   `product_id` `None` means every product.
//! * [`SpiffAccrual`] — one earned bonus, written in the same
//!   transaction as the sale. The unique index on
//!   `(transaction_line_id, spiff_id, salesperson_id)` keeps a
//!   re-run from accruing the same line twice.
//! * [`CommissionPayment`] — cash paid to a rep for a period.
//!
//! The commission report itself is computed in `df-edge`
//! (`Edge::commission_report`), which loads transactions and
//! filters by date in Rust — the same pattern `df-reports` uses —
//! so no SQL date functions are needed on either dialect.
//!
//! Write functions are generic over any sqlx executor, like
//! `transactions.rs`: pass `&pool` standalone, `&mut *tx` inside a
//! transaction. Read functions take `&AnyPool`.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{AnyPool, Executor};
use uuid::Uuid;

use crate::codec::*;
use crate::error::DbError;

/// One salesperson (rep). Not a login account: `user_id` is an
/// optional link to `users(id)` so the till can default a sale to
/// the signed-in cashier's rep row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Salesperson {
    pub id: Uuid,
    pub org_id: Uuid,
    pub display_name: String,
    pub email: Option<String>,
    /// Sales commission in percent (5 = 5% of net sales).
    pub commission_rate_pct: Decimal,
    pub active: bool,
    pub user_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// One spiff (per-item bonus) rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpiffRule {
    pub id: Uuid,
    pub org_id: Uuid,
    pub description: String,
    /// `per_unit` | `pct_extension` | `pct_margin`.
    pub spiff_type: String,
    /// Dollars per unit (`per_unit`) or a fraction (`pct_*`).
    pub amount: Decimal,
    /// `None` means every product.
    pub product_id: Option<Uuid>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

/// One earned spiff, tied to the sale line that earned it.
/// `status`: `accrued` | `paid` | `voided`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpiffAccrual {
    pub id: Uuid,
    pub org_id: Uuid,
    pub store_id: Uuid,
    pub transaction_id: Uuid,
    pub transaction_line_id: Uuid,
    pub salesperson_id: Uuid,
    pub spiff_id: Uuid,
    pub amount: Decimal,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub paid_at: Option<DateTime<Utc>>,
}

/// One cash commission payment to a rep for a period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommissionPayment {
    pub id: Uuid,
    pub org_id: Uuid,
    pub salesperson_id: Uuid,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub amount: Decimal,
    pub note: Option<String>,
    pub paid_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

fn salesperson_from_row(row: &sqlx::any::AnyRow) -> Result<Salesperson, DbError> {
    Ok(Salesperson {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        display_name: text_col(row, "display_name")?,
        email: opt_text_col(row, "email")?,
        commission_rate_pct: dec_col(row, "commission_rate_pct")?,
        active: bool_col(row, "active")?,
        user_id: opt_uuid_col(row, "user_id")?,
        created_at: dt_col(row, "created_at")?,
    })
}

fn spiff_from_row(row: &sqlx::any::AnyRow) -> Result<SpiffRule, DbError> {
    Ok(SpiffRule {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        description: text_col(row, "description")?,
        spiff_type: text_col(row, "spiff_type")?,
        amount: dec_col(row, "amount")?,
        product_id: opt_uuid_col(row, "product_id")?,
        start_date: date_col(row, "start_date")?,
        end_date: date_col(row, "end_date")?,
        active: bool_col(row, "active")?,
        created_at: dt_col(row, "created_at")?,
    })
}

fn accrual_from_row(row: &sqlx::any::AnyRow) -> Result<SpiffAccrual, DbError> {
    Ok(SpiffAccrual {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        store_id: uuid_col(row, "store_id")?,
        transaction_id: uuid_col(row, "transaction_id")?,
        transaction_line_id: uuid_col(row, "transaction_line_id")?,
        salesperson_id: uuid_col(row, "salesperson_id")?,
        spiff_id: uuid_col(row, "spiff_id")?,
        amount: dec_col(row, "amount")?,
        status: text_col(row, "status")?,
        created_at: dt_col(row, "created_at")?,
        paid_at: opt_dt_col(row, "paid_at")?,
    })
}

fn payment_from_row(row: &sqlx::any::AnyRow) -> Result<CommissionPayment, DbError> {
    Ok(CommissionPayment {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        salesperson_id: uuid_col(row, "salesperson_id")?,
        period_start: date_col(row, "period_start")?,
        period_end: date_col(row, "period_end")?,
        amount: dec_col(row, "amount")?,
        note: opt_text_col(row, "note")?,
        paid_at: dt_col(row, "paid_at")?,
        created_at: dt_col(row, "created_at")?,
    })
}

// --- salespeople ------------------------------------------------------------

pub async fn insert_salesperson<'e, E>(executor: E, rep: &Salesperson) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO salespeople (id, org_id, display_name, email, commission_rate_pct, active, user_id, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(uuid_str(rep.id))
    .bind(uuid_str(rep.org_id))
    .bind(&rep.display_name)
    .bind(&rep.email)
    .bind(dec_str(rep.commission_rate_pct))
    .bind(rep.active)
    .bind(opt_uuid_str(rep.user_id))
    .bind(dt_str(rep.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn get_salesperson(pool: &AnyPool, id: Uuid) -> Result<Salesperson, DbError> {
    let row = sqlx::query("SELECT * FROM salespeople WHERE id = $1")
        .bind(uuid_str(id))
        .fetch_one(pool)
        .await
        .map_err(not_found("salesperson"))?;
    salesperson_from_row(&row)
}

/// The rep row linked to a login account, if any (active or not —
/// the caller decides whether an inactive link still defaults).
pub async fn salesperson_for_user(
    pool: &AnyPool,
    org_id: Uuid,
    user_id: Uuid,
) -> Result<Option<Salesperson>, DbError> {
    let row = sqlx::query(
        "SELECT * FROM salespeople WHERE org_id = $1 AND user_id = $2 ORDER BY created_at LIMIT 1",
    )
    .bind(uuid_str(org_id))
    .bind(uuid_str(user_id))
    .fetch_optional(pool)
    .await?;
    match row {
        None => Ok(None),
        Some(row) => Ok(Some(salesperson_from_row(&row)?)),
    }
}

/// All reps for the org, newest first. Inactive rows are included
/// only when `include_inactive` is set (the till picker lists
/// active reps; the management screen lists everyone).
pub async fn list_salespeople(
    pool: &AnyPool,
    org_id: Uuid,
    include_inactive: bool,
) -> Result<Vec<Salesperson>, DbError> {
    let sql = if include_inactive {
        "SELECT * FROM salespeople WHERE org_id = $1 ORDER BY display_name"
    } else {
        "SELECT * FROM salespeople WHERE org_id = $1 AND active = $2 ORDER BY display_name"
    };
    let mut query = sqlx::query(sql).bind(uuid_str(org_id));
    if !include_inactive {
        query = query.bind(true);
    }
    let rows = query.fetch_all(pool).await?;
    rows.iter().map(salesperson_from_row).collect()
}

pub async fn update_salesperson<'e, E>(executor: E, rep: &Salesperson) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "UPDATE salespeople SET display_name = $1, email = $2, commission_rate_pct = $3, active = $4, user_id = $5 WHERE id = $6",
    )
    .bind(&rep.display_name)
    .bind(&rep.email)
    .bind(dec_str(rep.commission_rate_pct))
    .bind(rep.active)
    .bind(opt_uuid_str(rep.user_id))
    .bind(uuid_str(rep.id))
    .execute(executor)
    .await?;
    Ok(())
}

// --- spiff rules ------------------------------------------------------------

pub async fn insert_spiff<'e, E>(executor: E, rule: &SpiffRule) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO spiffs (id, org_id, description, spiff_type, amount, product_id, start_date, end_date, active, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(uuid_str(rule.id))
    .bind(uuid_str(rule.org_id))
    .bind(&rule.description)
    .bind(&rule.spiff_type)
    .bind(dec_str(rule.amount))
    .bind(opt_uuid_str(rule.product_id))
    .bind(date_str(rule.start_date))
    .bind(date_str(rule.end_date))
    .bind(rule.active)
    .bind(dt_str(rule.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn get_spiff(pool: &AnyPool, id: Uuid) -> Result<SpiffRule, DbError> {
    let row = sqlx::query("SELECT * FROM spiffs WHERE id = $1")
        .bind(uuid_str(id))
        .fetch_one(pool)
        .await
        .map_err(not_found("spiff"))?;
    spiff_from_row(&row)
}

/// All rules for the org, newest first. Inactive rows are included
/// only when `include_inactive` is set.
pub async fn list_spiffs(
    pool: &AnyPool,
    org_id: Uuid,
    include_inactive: bool,
) -> Result<Vec<SpiffRule>, DbError> {
    let sql = if include_inactive {
        "SELECT * FROM spiffs WHERE org_id = $1 ORDER BY created_at DESC"
    } else {
        "SELECT * FROM spiffs WHERE org_id = $1 AND active = $2 ORDER BY created_at DESC"
    };
    let mut query = sqlx::query(sql).bind(uuid_str(org_id));
    if !include_inactive {
        query = query.bind(true);
    }
    let rows = query.fetch_all(pool).await?;
    rows.iter().map(spiff_from_row).collect()
}

/// Active rules whose date range covers `on` and which pay on
/// `product_id` (a rule with `product_id` NULL pays on every
/// product). The caller still checks participants.
pub async fn list_active_spiffs_for_sale<'e, E>(
    executor: E,
    org_id: Uuid,
    product_id: Uuid,
    on: NaiveDate,
) -> Result<Vec<SpiffRule>, DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    let rows = sqlx::query(
        "SELECT * FROM spiffs WHERE org_id = $1 AND active = $2 AND start_date <= $3 AND end_date >= $4 AND (product_id IS NULL OR product_id = $5) ORDER BY created_at",
    )
    .bind(uuid_str(org_id))
    .bind(true)
    .bind(date_str(on))
    .bind(date_str(on))
    .bind(uuid_str(product_id))
    .fetch_all(executor)
    .await?;
    rows.iter().map(spiff_from_row).collect()
}

pub async fn update_spiff<'e, E>(executor: E, rule: &SpiffRule) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "UPDATE spiffs SET description = $1, amount = $2, start_date = $3, end_date = $4, active = $5 WHERE id = $6",
    )
    .bind(&rule.description)
    .bind(dec_str(rule.amount))
    .bind(date_str(rule.start_date))
    .bind(date_str(rule.end_date))
    .bind(rule.active)
    .bind(uuid_str(rule.id))
    .execute(executor)
    .await?;
    Ok(())
}

/// Replace a rule's participant list wholesale (delete + insert in
/// the caller's transaction). Takes the open connection directly —
/// sqlx 0.8 has no `Executor` impl for `&mut E`, so a generic
/// executor cannot be reused across statements; callers pass
/// `&mut *tx` for a `Transaction` (which derefs to `AnyConnection`).
pub async fn set_spiff_participants(
    conn: &mut sqlx::AnyConnection,
    spiff_id: Uuid,
    salesperson_ids: &[Uuid],
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM spiff_participants WHERE spiff_id = $1")
        .bind(uuid_str(spiff_id))
        .execute(&mut *conn)
        .await?;
    for rep_id in salesperson_ids {
        sqlx::query("INSERT INTO spiff_participants (spiff_id, salesperson_id) VALUES ($1, $2)")
            .bind(uuid_str(spiff_id))
            .bind(uuid_str(*rep_id))
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

pub async fn list_spiff_participants<'e, E>(
    executor: E,
    spiff_id: Uuid,
) -> Result<Vec<Uuid>, DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    let rows = sqlx::query(
        "SELECT salesperson_id FROM spiff_participants WHERE spiff_id = $1 ORDER BY salesperson_id",
    )
    .bind(uuid_str(spiff_id))
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|row| uuid_col(row, "salesperson_id"))
        .collect()
}

// --- accruals ---------------------------------------------------------------

pub async fn insert_spiff_accrual<'e, E>(executor: E, accrual: &SpiffAccrual) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO spiff_accruals (id, org_id, store_id, transaction_id, transaction_line_id, salesperson_id, spiff_id, amount, status, created_at, paid_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(uuid_str(accrual.id))
    .bind(uuid_str(accrual.org_id))
    .bind(uuid_str(accrual.store_id))
    .bind(uuid_str(accrual.transaction_id))
    .bind(uuid_str(accrual.transaction_line_id))
    .bind(uuid_str(accrual.salesperson_id))
    .bind(uuid_str(accrual.spiff_id))
    .bind(dec_str(accrual.amount))
    .bind(&accrual.status)
    .bind(dt_str(accrual.created_at))
    .bind(opt_dt_str(accrual.paid_at))
    .execute(executor)
    .await?;
    Ok(())
}

/// Accruals for one rep (optionally one store / status), newest
/// first — the spiff inquiry list.
pub async fn list_spiff_accruals(
    pool: &AnyPool,
    org_id: Uuid,
    salesperson_id: Option<Uuid>,
    status: Option<&str>,
) -> Result<Vec<SpiffAccrual>, DbError> {
    let mut sql = String::from("SELECT * FROM spiff_accruals WHERE org_id = $1");
    if salesperson_id.is_some() {
        sql.push_str(" AND salesperson_id = $2");
    }
    if status.is_some() {
        sql.push_str(if salesperson_id.is_some() {
            " AND status = $3"
        } else {
            " AND status = $2"
        });
    }
    sql.push_str(" ORDER BY created_at DESC");
    let mut query = sqlx::query(&sql).bind(uuid_str(org_id));
    if let Some(rep_id) = salesperson_id {
        query = query.bind(uuid_str(rep_id));
    }
    if let Some(status) = status {
        query = query.bind(status);
    }
    let rows = query.fetch_all(pool).await?;
    rows.iter().map(accrual_from_row).collect()
}

pub async fn list_accruals_for_transaction(
    pool: &AnyPool,
    transaction_id: Uuid,
) -> Result<Vec<SpiffAccrual>, DbError> {
    let rows =
        sqlx::query("SELECT * FROM spiff_accruals WHERE transaction_id = $1 ORDER BY created_at")
            .bind(uuid_str(transaction_id))
            .fetch_all(pool)
            .await?;
    rows.iter().map(accrual_from_row).collect()
}

/// Void every still-`accrued` bonus on a sale (its void path).
/// Paid spiffs stay `paid` — the money already went out.
pub async fn void_accruals_for_transaction<'e, E>(
    executor: E,
    transaction_id: Uuid,
) -> Result<u64, DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    let result = sqlx::query(
        "UPDATE spiff_accruals SET status = 'voided' WHERE transaction_id = $1 AND status = 'accrued'",
    )
    .bind(uuid_str(transaction_id))
    .execute(executor)
    .await?;
    Ok(result.rows_affected())
}

/// Reduce the still-`accrued` bonuses on one original sale line by
/// the fraction `returned_qty / original_qty` — the return clawback.
/// A full return zeroes the line's accruals (status `voided`);
/// a partial return shrinks them pro-rata. Each return is applied
/// to the accrual's *current* amount, so a second partial return
/// of the remaining half leaves a quarter, not zero — full returns
/// (the common case) are exact; repeated partials are a known
/// approximation (see plan.md).
pub async fn reduce_accruals_for_returned_line(
    conn: &mut sqlx::AnyConnection,
    transaction_line_id: Uuid,
    returned_qty: Decimal,
    original_qty: Decimal,
) -> Result<(), DbError> {
    if original_qty <= Decimal::ZERO || returned_qty <= Decimal::ZERO {
        return Ok(());
    }
    let fraction = returned_qty / original_qty;
    let rows = sqlx::query(
        "SELECT * FROM spiff_accruals WHERE transaction_line_id = $1 AND status = 'accrued'",
    )
    .bind(uuid_str(transaction_line_id))
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let accrual = accrual_from_row(&row)?;
        let reduced = (accrual.amount * (Decimal::ONE - fraction))
            .round_dp(2)
            .max(Decimal::ZERO);
        if reduced.is_zero() {
            sqlx::query("UPDATE spiff_accruals SET amount = '0', status = 'voided' WHERE id = $1")
                .bind(uuid_str(accrual.id))
                .execute(&mut *conn)
                .await?;
        } else {
            sqlx::query("UPDATE spiff_accruals SET amount = $1 WHERE id = $2")
                .bind(dec_str(reduced))
                .bind(uuid_str(accrual.id))
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

/// Mark a rep's still-`accrued` bonuses whose sale falls in
/// `[start, end]` (by accrual date, which is the sale date) as paid.
/// The caller only does this once the period's payments cover the
/// accrued total.
pub async fn mark_accruals_paid_for_period<'e, E>(
    executor: E,
    org_id: Uuid,
    salesperson_id: Uuid,
    start: NaiveDate,
    end: NaiveDate,
    paid_at: DateTime<Utc>,
) -> Result<u64, DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    let result = sqlx::query(
        "UPDATE spiff_accruals SET status = 'paid', paid_at = $1 WHERE org_id = $2 AND salesperson_id = $3 AND status = 'accrued' AND substr(created_at, 1, 10) >= $4 AND substr(created_at, 1, 10) <= $5",
    )
    .bind(dt_str(paid_at))
    .bind(uuid_str(org_id))
    .bind(uuid_str(salesperson_id))
    .bind(date_str(start))
    .bind(date_str(end))
    .execute(executor)
    .await?;
    Ok(result.rows_affected())
}

// --- commission payments ----------------------------------------------------

pub async fn insert_commission_payment<'e, E>(
    executor: E,
    payment: &CommissionPayment,
) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO commission_payments (id, org_id, salesperson_id, period_start, period_end, amount, note, paid_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(uuid_str(payment.id))
    .bind(uuid_str(payment.org_id))
    .bind(uuid_str(payment.salesperson_id))
    .bind(date_str(payment.period_start))
    .bind(date_str(payment.period_end))
    .bind(dec_str(payment.amount))
    .bind(&payment.note)
    .bind(dt_str(payment.paid_at))
    .bind(dt_str(payment.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

/// Payments to one rep whose period lies inside `[start, end]`,
/// newest first.
pub async fn list_commission_payments(
    pool: &AnyPool,
    salesperson_id: Uuid,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<CommissionPayment>, DbError> {
    let rows = sqlx::query(
        "SELECT * FROM commission_payments WHERE salesperson_id = $1 AND period_start >= $2 AND period_end <= $3 ORDER BY paid_at DESC",
    )
    .bind(uuid_str(salesperson_id))
    .bind(date_str(start))
    .bind(date_str(end))
    .fetch_all(pool)
    .await?;
    rows.iter().map(payment_from_row).collect()
}
