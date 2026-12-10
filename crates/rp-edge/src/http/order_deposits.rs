//! Order deposits on special orders (decompile feature idea #3,
//! `FrmReportingOrderDeposit` / `FrmReportingOrderDepositReconciliation`).
//!
//! The deposit math and posting live in
//! [`Edge::take_order_deposit`](crate::edge::Edge::take_order_deposit)
//! and friends; this module is only the HTTP skin over it:
//!
//! * `GET /pos/order-deposits/orders?store_id=` — open special
//!   orders with their deposit position (balance due, held,
//!   applied). Same auth as the other counter reads.
//! * `GET /pos/orders/{id}/deposits` — one order's deposit ledger.
//! * `POST /pos/orders/{id}/deposits` — take a deposit
//!   (`{amount: "100.00", tender: "cash"|"visa"|…, reference?,
//!   note?}`; the amount is a decimal string, the tender a stored
//!   `payments.tender` value). Card tenders authorize through the
//!   edge's provider; `charge_account` is rejected — a deposit is
//!   money taken now.
//! * `POST /pos/orders/{id}/deposits/{deposit_id}/refund` —
//!   refund a held deposit (card deposits go back through the
//!   provider).
//! * `POST /pos/orders/{id}/deposits/{deposit_id}/apply` — mark a
//!   held deposit consumed against the order.
//! * `GET /reports/order-deposits?store_id=` — the deposit ledger
//!   for a store, newest first.
//! * `GET /reports/order-deposit-reconciliation?store_id=` —
//!   deposits vs orders, with the outstanding deposit liability.
//!
//! Route registration lives in `http/mod.rs` (coordinator-owned),
//! in the same `checkout_routes` group as layaways.

use std::str::FromStr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use rp_auth_http::AuthSession;
use rp_db::models::OrderDeposit;
use rust_decimal::Decimal;
use serde::Deserialize;
use uuid::Uuid;

use super::{HandlerResult, StoreQuery, err_response, store_or_default};
use crate::edge::{Edge, OrderDepositLedger, OrderDepositSummary};
use crate::error::EdgeError;
use crate::payments::TenderKind;
use rp_ar::DepositReconciliation;

/// `{"amount": "100.00", "tender": "cash", "reference"?,
/// "note"?}` for `POST /pos/orders/{id}/deposits`. The amount is
/// a decimal string (never a float); the tender is a stored
/// `payments.tender` value (`cash`, `visa`, `mastercard`, `amex`,
/// `debit`, `etransfer`, `gift_card`, `card`).
#[derive(Debug, Deserialize)]
pub struct TakeOrderDepositRequest {
    pub amount: String,
    pub tender: String,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

fn parse_amount(amount: &str) -> Result<Decimal, EdgeError> {
    Decimal::from_str(amount)
        .map_err(|_| EdgeError::InvalidInput(format!("amount must be a decimal, got {amount:?}")))
}

fn parse_tender(tender: &str) -> Result<TenderKind, EdgeError> {
    TenderKind::from_str_opt(tender)
        .ok_or_else(|| EdgeError::InvalidInput(format!("unknown tender {tender:?}")))
}

pub(super) async fn list_open_orders_with_deposits(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<StoreQuery>,
) -> HandlerResult<Vec<OrderDepositSummary>> {
    edge.list_open_orders_with_deposits(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn list_order_deposits(
    State(edge): State<Arc<Edge>>,
    Path(order_id): Path<Uuid>,
) -> HandlerResult<OrderDepositLedger> {
    edge.order_deposit_ledger(order_id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn take_order_deposit(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
    Path(order_id): Path<Uuid>,
    Json(body): Json<TakeOrderDepositRequest>,
) -> HandlerResult<OrderDeposit> {
    let amount = parse_amount(&body.amount).map_err(err_response)?;
    let tender = parse_tender(&body.tender).map_err(err_response)?;
    edge.take_order_deposit(
        order_id,
        amount,
        tender,
        body.reference,
        body.note,
        Some(auth.user_id),
    )
    .await
    .map(Json)
    .map_err(err_response)
}

pub(super) async fn refund_order_deposit(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
    Path((order_id, deposit_id)): Path<(Uuid, Uuid)>,
) -> HandlerResult<OrderDeposit> {
    edge.refund_order_deposit(order_id, deposit_id, Some(auth.user_id))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn apply_order_deposit(
    State(edge): State<Arc<Edge>>,
    Path((order_id, deposit_id)): Path<(Uuid, Uuid)>,
) -> HandlerResult<OrderDeposit> {
    edge.apply_order_deposit(order_id, deposit_id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn list_order_deposit_ledger(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<StoreQuery>,
) -> HandlerResult<Vec<OrderDeposit>> {
    edge.list_order_deposits_for_store(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn get_order_deposit_reconciliation(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<StoreQuery>,
) -> HandlerResult<DepositReconciliation> {
    edge.order_deposit_reconciliation(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}
