//! Customer jobs + month-end AR statement runs (post-v1.2.9
//! roadmap item #3).
//!
//! Jobs are the `customer_jobs` sub-ledger under one charge
//! account (`GET/POST /pos/customers/{id}/jobs`,
//! `POST /pos/customers/jobs/{id}/update|delete` —
//! `CustomerManage`, the same gate as the customer endpoints).
//! Statement runs reuse the `rp-ar` batch through
//! [`Edge::run_statement_batch`](crate::edge::Edge::run_statement_batch)
//! (`POST /ar/statements/run` — `ArStatementRun`,
//! Manager/Admin only); preview, list and PDF download of a
//! frozen statement are `ArView` reads
//! (`GET /ar/statements`, `/ar/statements/preview`,
//! `/ar/statements/pdf`).
//!
//! Route registration lives in `http/mod.rs` (coordinator-owned);
//! the exact `.route(...)` lines are in this file's module docs
//! in the handoff, not here, so this file stays wiring-free.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rp_ar::Statement;
use rp_db::models::{CustomerJob, StatementRow};
use serde::Deserialize;
use uuid::Uuid;

use super::crm::DeletedResponse;
use super::{ErrorResponse, HandlerResult, err_response};
use crate::customers::{CustomerJobInput, CustomerJobUpdate, StatementRunSummary};
use crate::edge::Edge;

/// `{"period": "YYYY-MM"}` for `POST /ar/statements/run`.
#[derive(Debug, Deserialize)]
pub struct RunStatementsRequest {
    pub period: String,
}

/// `?customer_id=&period=YYYY-MM` for the statement reads.
/// `period` is required for preview / PDF download; the list
/// endpoint ignores it.
#[derive(Debug, Deserialize)]
pub struct StatementQuery {
    pub customer_id: Uuid,
    pub period: Option<String>,
}

fn missing_period() -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrorResponse {
            error: "period is required (YYYY-MM)".to_string(),
        }),
    )
}

// --- customer jobs ----------------------------------------------------------

pub(super) async fn list_customer_jobs(
    State(edge): State<Arc<Edge>>,
    Path(customer_id): Path<Uuid>,
) -> HandlerResult<Vec<CustomerJob>> {
    edge.list_customer_jobs(customer_id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn create_customer_job(
    State(edge): State<Arc<Edge>>,
    Path(customer_id): Path<Uuid>,
    Json(body): Json<CustomerJobInput>,
) -> HandlerResult<CustomerJob> {
    edge.create_customer_job(customer_id, body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn update_customer_job(
    State(edge): State<Arc<Edge>>,
    Path(job_id): Path<Uuid>,
    Json(body): Json<CustomerJobUpdate>,
) -> HandlerResult<CustomerJob> {
    edge.update_customer_job(job_id, body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn delete_customer_job(
    State(edge): State<Arc<Edge>>,
    Path(job_id): Path<Uuid>,
) -> HandlerResult<DeletedResponse> {
    edge.delete_customer_job(job_id)
        .await
        .map(|()| {
            Json(DeletedResponse {
                id: job_id,
                deleted: true,
            })
        })
        .map_err(err_response)
}

// --- month-end AR statements ------------------------------------------------

pub(super) async fn run_statements(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<RunStatementsRequest>,
) -> HandlerResult<StatementRunSummary> {
    edge.run_statement_batch(&body.period)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn list_statements(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<StatementQuery>,
) -> HandlerResult<Vec<StatementRow>> {
    edge.list_statements_for_customer(query.customer_id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn preview_statement(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<StatementQuery>,
) -> Result<Json<Statement>, (StatusCode, Json<ErrorResponse>)> {
    let period = query.period.as_deref().ok_or_else(missing_period)?;
    edge.statement_preview(query.customer_id, period)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn download_statement_pdf(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<StatementQuery>,
) -> Result<Response, (StatusCode, Json<ErrorResponse>)> {
    let period = query.period.as_deref().ok_or_else(missing_period)?;
    let (bytes, _sha256, filename) = edge
        .statement_pdf(query.customer_id, period)
        .await
        .map_err(err_response)?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    error: "statement filename is not a valid header value".to_string(),
                }),
            )
        })?,
    );
    Ok((headers, bytes).into_response())
}
