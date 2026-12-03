//! On-demand finance-charge runs, previews and the journal
//! (decompile feature idea #2, `FrmCustomerFinanceCharge`).
//!
//! The assessment math lives in `df-ar` ([`df_ar::FinanceChargePolicy`],
//! [`df_ar::overdue_balance_with_grace`],
//! [`df_ar::finance_charge_amount`]) and the posting in
//! [`Edge::run_finance_charges`](crate::edge::Edge::run_finance_charges);
//! this module is only the HTTP skin over it:
//!
//! * `POST /ar/finance-charges/run` — assess this month's finance
//!   charge on every charge account's overdue balance, as of
//!   `{"as_of": "YYYY-MM-DD"}` (optional per-run
//!   `rate_pct_monthly` override, a decimal string); Manager /
//!   Admin only (`ArStatementRun`, the same gate as the statement
//!   batch). Idempotent per statement period: re-running the same
//!   month posts nothing new.
//! * `GET /ar/finance-charges/preview?as_of=YYYY-MM-DD` — dry run:
//!   per-account overdue balance, rate, would-be charge, and the
//!   skip reason when nothing would post. Posts nothing. `ArView`.
//! * `GET /ar/finance-charges?period=YYYY-MM` — the finance-charge
//!   journal: every `finance_charge` ledger entry posted in that
//!   calendar month, with the account it belongs to. `ArView`.
//!
//! The store defaults the run uses (default rate, grace days,
//! minimum balance / assessment, description) are the
//! `store_finance_charge_settings` row served by
//! `GET/POST /admin/finance-charge-settings` (see `admin.rs`).
//! Route registration lives in `http/mod.rs` (coordinator-owned).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use chrono::NaiveDate;
use df_ar::FinanceChargePolicy;
use rust_decimal::Decimal;
use serde::Deserialize;
use std::str::FromStr;

use super::{HandlerResult, err_response};
use crate::ar::{FinanceChargeJournalEntry, FinanceChargePreview, FinanceChargeRunSummary};
use crate::edge::Edge;
use crate::error::EdgeError;

/// `{"as_of": "YYYY-MM-DD", "rate_pct_monthly": "1.5"?}` for
/// `POST /ar/finance-charges/run`. The rate is a per-run override
/// of the store default; omit it to use the saved store policy.
#[derive(Debug, Deserialize)]
pub struct RunFinanceChargesRequest {
    pub as_of: String,
    #[serde(default)]
    pub rate_pct_monthly: Option<String>,
}

/// `?as_of=YYYY-MM-DD` for the preview and `?period=YYYY-MM` for
/// the journal.
#[derive(Debug, Deserialize)]
pub struct FinanceChargeQuery {
    pub as_of: Option<String>,
    pub period: Option<String>,
}

fn parse_as_of(as_of: &str) -> Result<NaiveDate, EdgeError> {
    NaiveDate::parse_from_str(as_of, "%Y-%m-%d")
        .map_err(|_| EdgeError::InvalidInput(format!("as_of must be YYYY-MM-DD, got {as_of:?}")))
}

fn parse_rate(rate: &str) -> Result<Decimal, EdgeError> {
    let parsed = Decimal::from_str(rate).map_err(|_| {
        EdgeError::InvalidInput(format!("rate_pct_monthly must be a decimal, got {rate:?}"))
    })?;
    if parsed < Decimal::ZERO || parsed > Decimal::from(100) {
        return Err(EdgeError::InvalidInput(format!(
            "rate_pct_monthly must be between 0 and 100, got {rate:?}"
        )));
    }
    Ok(parsed)
}

/// Parse a `"YYYY-MM"` period into its first and last day.
/// A malformed period is a 400, not a silent default.
fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), EdgeError> {
    let invalid = || EdgeError::InvalidInput(format!("period must be YYYY-MM, got {period:?}"));
    let (year, month) = period.split_once('-').ok_or_else(invalid)?;
    if year.len() != 4 || month.len() != 2 {
        return Err(invalid());
    }
    let year: i32 = year.parse().map_err(|_| invalid())?;
    let month: u32 = month.parse().map_err(|_| invalid())?;
    if !(1..=12).contains(&month) {
        return Err(invalid());
    }
    let start = NaiveDate::from_ymd_opt(year, month, 1).ok_or_else(invalid)?;
    let (period_start, period_end) = df_ar::period_for(start);
    Ok((period_start, period_end))
}

pub(super) async fn run_finance_charges(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<RunFinanceChargesRequest>,
) -> HandlerResult<FinanceChargeRunSummary> {
    let as_of = parse_as_of(&body.as_of).map_err(err_response)?;
    let rate_override = match body.rate_pct_monthly {
        Some(rate) => Some(parse_rate(&rate).map_err(err_response)?),
        None => None,
    };
    let policy = policy_for_run(&edge, rate_override)
        .await
        .map_err(err_response)?;
    edge.run_finance_charges(as_of, &policy)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn preview_finance_charges(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<FinanceChargeQuery>,
) -> HandlerResult<Vec<FinanceChargePreview>> {
    let as_of = query.as_of.as_deref().ok_or_else(|| {
        err_response(EdgeError::InvalidInput(
            "as_of is required (YYYY-MM-DD)".to_string(),
        ))
    })?;
    let as_of = parse_as_of(as_of).map_err(err_response)?;
    let policy = policy_for_run(&edge, None).await.map_err(err_response)?;
    edge.preview_finance_charges(as_of, &policy)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn finance_charge_journal(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<FinanceChargeQuery>,
) -> HandlerResult<Vec<FinanceChargeJournalEntry>> {
    let period = query.period.as_deref().ok_or_else(|| {
        err_response(EdgeError::InvalidInput(
            "period is required (YYYY-MM)".to_string(),
        ))
    })?;
    let (period_start, period_end) = parse_period(period).map_err(err_response)?;
    edge.finance_charge_journal(period_start, period_end)
        .await
        .map(Json)
        .map_err(err_response)
}

/// The effective policy for a run: the saved store settings with
/// the built-in defaults filling every unset field, plus an
/// optional per-run rate override (which replaces the resolved
/// default rate only — grace days and minimums still come from
/// the store).
async fn policy_for_run(
    edge: &Edge,
    rate_override: Option<Decimal>,
) -> Result<FinanceChargePolicy, EdgeError> {
    edge.finance_charge_policy(rate_override).await
}
