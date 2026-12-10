//! Real till close-out handlers (idea #4, Dec 2, 2026).
//!
//! * `GET /pos/tills/current` — the open till for this store, if
//!   any (`PosTillManage`).
//! * `GET /pos/tills/payout-codes` — payout codes; the first list
//!   seeds the six standard codes for a store that has none
//!   (`PosTillManage`).
//! * `POST /pos/tills/payout-codes` — create a code
//!   (`PosTillManage`); `POST /pos/tills/payout-codes/{id}/active`
//!   — activate / deactivate one (`PosTillManage`).
//! * `GET /pos/tills/{id}/payouts` + `POST /pos/tills/{id}/payouts`
//!   — payouts from an open till (`PosTillManage`).
//! * `GET /pos/tills/{id}/petty-cash` +
//!   `POST /pos/tills/{id}/petty-cash` — the petty-cash ledger
//!   (`PosTillManage`).
//! * `GET /pos/tills/{id}/closeout` — the full close-out view for
//!   a closed till (`ReportView`).
//! * `GET /pos/tills/closeouts` — recent close-outs, newest first
//!   (`ReportView`).
//! * `GET /pos/tills/{id}/deposit-report` — the bank deposit
//!   report (`ReportView`).
//!
//! The close itself stays on `POST /pos/tills/{id}/close` (see
//! `pos.rs`): its body now also accepts an optional denomination
//! breakdown, retained float, and notes, and returns the full
//! close-out view instead of the bare Z-report.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use rp_auth_http::AuthSession;
use rp_db::{PayoutCode, PettyCashEntry, TillSession};
use rp_domain::Money;
use serde::Deserialize;
use uuid::Uuid;

use super::{HandlerResult, err_response};
use crate::edge::Edge;
use crate::till_closeout::{BankDepositReport, CloseoutInput, TillCloseoutView, TillPayoutView};

#[derive(Debug, serde::Serialize)]
pub struct CurrentTillResponse {
    pub till: Option<TillSession>,
}

pub(super) async fn get_current_till(
    State(edge): State<Arc<Edge>>,
) -> HandlerResult<CurrentTillResponse> {
    let till = rp_db::open_till_for_store(edge.pool(), edge.config().store_id)
        .await
        .map_err(crate::error::EdgeError::from)
        .map_err(err_response)?;
    Ok(Json(CurrentTillResponse { till }))
}

#[derive(Debug, Deserialize)]
pub struct IncludeInactiveQuery {
    pub include_inactive: Option<bool>,
}

pub(super) async fn list_payout_codes(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<IncludeInactiveQuery>,
) -> HandlerResult<Vec<PayoutCode>> {
    edge.list_payout_codes(query.include_inactive.unwrap_or(false))
        .await
        .map(Json)
        .map_err(err_response)
}

#[derive(Debug, Deserialize)]
pub struct CreatePayoutCodeRequest {
    pub code: String,
    pub description: String,
}

pub(super) async fn create_payout_code(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<CreatePayoutCodeRequest>,
) -> HandlerResult<PayoutCode> {
    edge.create_payout_code(body.code, body.description)
        .await
        .map(Json)
        .map_err(err_response)
}

#[derive(Debug, Deserialize)]
pub struct SetPayoutCodeActiveRequest {
    pub is_active: bool,
}

pub(super) async fn set_payout_code_active(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    Json(body): Json<SetPayoutCodeActiveRequest>,
) -> HandlerResult<PayoutCode> {
    edge.set_payout_code_active(id, body.is_active)
        .await
        .map(Json)
        .map_err(err_response)
}

#[derive(Debug, serde::Serialize)]
pub struct CashOnHandResponse {
    pub till_id: Uuid,
    pub cash_on_hand: Money,
}

pub(super) async fn get_cash_on_hand(
    State(edge): State<Arc<Edge>>,
    Path(till_id): Path<Uuid>,
) -> HandlerResult<CashOnHandResponse> {
    let cash_on_hand = edge.cash_on_hand(till_id).await.map_err(err_response)?;
    Ok(Json(CashOnHandResponse {
        till_id,
        cash_on_hand,
    }))
}

pub(super) async fn list_payouts(
    State(edge): State<Arc<Edge>>,
    Path(till_id): Path<Uuid>,
) -> HandlerResult<Vec<TillPayoutView>> {
    edge.list_till_payouts(till_id)
        .await
        .map(Json)
        .map_err(err_response)
}

#[derive(Debug, Deserialize)]
pub struct RecordPayoutRequest {
    pub payout_code_id: Uuid,
    pub amount: Money,
    pub payee: String,
    #[serde(default)]
    pub note: Option<String>,
}

pub(super) async fn record_payout(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
    Path(till_id): Path<Uuid>,
    Json(body): Json<RecordPayoutRequest>,
) -> HandlerResult<rp_db::TillPayout> {
    edge.record_payout(
        till_id,
        body.payout_code_id,
        body.amount,
        body.payee,
        body.note,
        auth.user_id,
    )
    .await
    .map(Json)
    .map_err(err_response)
}

pub(super) async fn list_petty_cash(
    State(edge): State<Arc<Edge>>,
    Path(till_id): Path<Uuid>,
) -> HandlerResult<Vec<PettyCashEntry>> {
    edge.list_petty_cash(till_id)
        .await
        .map(Json)
        .map_err(err_response)
}

#[derive(Debug, Deserialize)]
pub struct RecordPettyCashRequest {
    pub kind: String,
    pub amount: Money,
    pub description: String,
}

pub(super) async fn record_petty_cash(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
    Path(till_id): Path<Uuid>,
    Json(body): Json<RecordPettyCashRequest>,
) -> HandlerResult<PettyCashEntry> {
    edge.record_petty_cash(
        till_id,
        body.kind,
        body.amount,
        body.description,
        auth.user_id,
    )
    .await
    .map(Json)
    .map_err(err_response)
}

pub(super) async fn get_closeout(
    State(edge): State<Arc<Edge>>,
    Path(till_id): Path<Uuid>,
) -> HandlerResult<TillCloseoutView> {
    edge.get_closeout_view(till_id)
        .await
        .map(Json)
        .map_err(err_response)
}

#[derive(Debug, Deserialize)]
pub struct CloseoutsQuery {
    pub limit: Option<i64>,
}

pub(super) async fn list_closeouts(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<CloseoutsQuery>,
) -> HandlerResult<Vec<TillCloseoutView>> {
    edge.list_closeout_views(query.limit.unwrap_or(20))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn get_deposit_report(
    State(edge): State<Arc<Edge>>,
    Path(till_id): Path<Uuid>,
) -> HandlerResult<BankDepositReport> {
    edge.bank_deposit_report(till_id)
        .await
        .map(Json)
        .map_err(err_response)
}

/// Build the domain close-out input from the HTTP close body,
/// which carries the optional close-out fields alongside
/// `counted_cash` (see `pos.rs`).
pub(super) fn closeout_input_from(body: super::pos::CloseTillRequest) -> CloseoutInput {
    CloseoutInput {
        counted_cash: body.counted_cash,
        denominations: body.denominations.unwrap_or_default(),
        retained_float: body.retained_float,
        notes: body.notes,
    }
}
