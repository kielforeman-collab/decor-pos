//! BI & reporting handlers (Phase 6): KPIs, dashboards, eco remittance,
//! ad-hoc inquiries, and email outbox.

use std::str::FromStr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use chrono::{Datelike, NaiveDate};
use rp_mail::SendQueuedSummary;
use rp_reports::{AdHocInquiry, DashboardAggregate, EmailDelivery, InquiryRow, KpiDashboard};
use serde::Deserialize;
use uuid::Uuid;

use super::{ErrorResponse, err_response, store_or_default};
use crate::edge::Edge;

// --- BI (Phase 6) ------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct BiKpiQuery {
    pub store_id: Option<Uuid>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BiEcoQuery {
    pub start: Option<String>,
    pub end: Option<String>,
    pub format: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BiInquiryQuery {
    pub store_id: Option<Uuid>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub customer_id: Option<Uuid>,
    pub product_id: Option<Uuid>,
    pub doc_type: Option<String>,
}

/// `?start=&end=` as `YYYY-MM-DD`, defaulting to `default_start`
/// / `default_end` when omitted. A malformed date is a 400, not a
/// silent default.
fn bi_date(
    label: &str,
    text: &Option<String>,
    default: NaiveDate,
) -> Result<NaiveDate, (StatusCode, Json<ErrorResponse>)> {
    match text {
        None => Ok(default),
        Some(text) => NaiveDate::from_str(text).map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: format!("{label} must be YYYY-MM-DD, got {text:?}"),
                }),
            )
        }),
    }
}

fn bi_range(
    start: &Option<String>,
    end: &Option<String>,
    default_start: NaiveDate,
    default_end: NaiveDate,
) -> Result<(NaiveDate, NaiveDate), (StatusCode, Json<ErrorResponse>)> {
    Ok((
        bi_date("start", start, default_start)?,
        bi_date("end", end, default_end)?,
    ))
}

pub(super) async fn bi_kpi(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BiKpiQuery>,
) -> Result<Json<KpiDashboard>, (StatusCode, Json<ErrorResponse>)> {
    let today = chrono::Utc::now().date_naive();
    let (start, end) = bi_range(&query.start, &query.end, today, today)?;
    let as_of = match &query.as_of {
        None => end,
        Some(text) => NaiveDate::from_str(text).map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: format!("as_of must be YYYY-MM-DD, got {text:?}"),
                }),
            )
        })?,
    };
    edge.kpi_dashboard(store_or_default(&edge, query.store_id), start, end, as_of)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn bi_dashboard(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BiKpiQuery>,
) -> Result<Json<DashboardAggregate>, (StatusCode, Json<ErrorResponse>)> {
    let today = chrono::Utc::now().date_naive();
    let (start, end) = bi_range(&query.start, &query.end, today, today)?;
    edge.dashboard_aggregate(store_or_default(&edge, query.store_id), start, end)
        .await
        .map(Json)
        .map_err(err_response)
}

#[derive(Debug, Deserialize)]
pub struct BiSlowStockQuery {
    pub store_id: Option<Uuid>,
    pub as_of: Option<String>,
    pub slow_months: Option<String>,
    pub dead_months: Option<String>,
    pub format: Option<String>,
}

/// Parse a `?slow_months=` / `?dead_months=` value: a whole number,
/// defaulting when omitted. A malformed value is a 400, not a
/// silent default.
fn bi_months(
    label: &str,
    text: &Option<String>,
    default: u32,
) -> Result<u32, (StatusCode, Json<ErrorResponse>)> {
    match text {
        None => Ok(default),
        Some(text) => text.parse::<u32>().map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: format!("{label} must be a whole number of months, got {text:?}"),
                }),
            )
        }),
    }
}

/// `GET /bi/slow-stock?store_id=&as_of=&slow_months=&dead_months=`
/// — slow-moving / dead stock plus per-line inventory turns for one
/// store as of `as_of` (defaults: today, slow 6 months, dead 12
/// months). `format=csv` downloads the slow-stock section as CSV
/// instead of JSON.
pub(super) async fn bi_slow_stock(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BiSlowStockQuery>,
) -> Result<axum::response::Response, (StatusCode, Json<ErrorResponse>)> {
    let today = chrono::Utc::now().date_naive();
    let as_of = bi_date("as_of", &query.as_of, today)?;
    let slow_months = bi_months("slow_months", &query.slow_months, 6)?;
    let dead_months = bi_months("dead_months", &query.dead_months, 12)?;
    if slow_months < 1 || slow_months >= dead_months || dead_months > 120 {
        return Err(bad_request(format!(
            "slow-moving stock needs 1 <= slow_months ({slow_months}) < dead_months ({dead_months}) <= 120"
        )));
    }
    let report = edge
        .slow_stock_report(
            store_or_default(&edge, query.store_id),
            as_of,
            slow_months,
            dead_months,
        )
        .await
        .map_err(err_response)?;
    match query.format.as_deref() {
        Some("csv") => {
            let csv = rp_reports::render_slow_stock_csv(&report);
            Ok(axum::response::Response::builder()
                .header("content-type", "text/csv")
                .header(
                    "content-disposition",
                    format!("attachment; filename=\"slow-stock-{as_of}.csv\""),
                )
                .body(axum::body::Body::from(csv))
                .unwrap())
        }
        _ => Ok(axum::response::Response::builder()
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::to_string(&report).unwrap(),
            ))
            .unwrap()),
    }
}

#[derive(Debug, Deserialize)]
pub struct BiCreditHoldQuery {
    pub as_of: Option<String>,
    pub format: Option<String>,
}

/// `GET /bi/credit-hold?as_of=` — every customer on credit hold
/// as of `as_of` (default: today), ledger-sum balance plus
/// allocation-aware overdue / aging (Wave 4 #16). `format=csv`
/// downloads the held-customer list as CSV instead of JSON.
pub(super) async fn bi_credit_hold(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BiCreditHoldQuery>,
) -> Result<axum::response::Response, (StatusCode, Json<ErrorResponse>)> {
    let today = chrono::Utc::now().date_naive();
    let as_of = bi_date("as_of", &query.as_of, today)?;
    let report = edge.credit_hold_report(as_of).await.map_err(err_response)?;
    match query.format.as_deref() {
        Some("csv") => {
            let csv = rp_reports::render_credit_hold_csv(&report);
            Ok(axum::response::Response::builder()
                .header("content-type", "text/csv")
                .header(
                    "content-disposition",
                    format!("attachment; filename=\"credit-hold-{as_of}.csv\""),
                )
                .body(axum::body::Body::from(csv))
                .unwrap())
        }
        _ => Ok(axum::response::Response::builder()
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::to_string(&report).unwrap(),
            ))
            .unwrap()),
    }
}

pub(super) async fn bi_eco(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BiEcoQuery>,
) -> Result<axum::response::Response, (StatusCode, Json<ErrorResponse>)> {
    let today = chrono::Utc::now().date_naive();
    let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    let (start, end) = bi_range(&query.start, &query.end, month_start, today)?;
    let report = edge
        .eco_remittance(start, end)
        .await
        .map_err(err_response)?;
    match query.format.as_deref() {
        Some("csv") => {
            let csv = rp_reports::render_eco_csv(&report);
            Ok(axum::response::Response::builder()
                .header("content-type", "text/csv")
                .body(axum::body::Body::from(csv))
                .unwrap())
        }
        _ => Ok(axum::response::Response::builder()
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::to_string(&report).unwrap(),
            ))
            .unwrap()),
    }
}

pub(super) async fn bi_inquiry(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BiInquiryQuery>,
) -> Result<Json<Vec<InquiryRow>>, (StatusCode, Json<ErrorResponse>)> {
    let today = chrono::Utc::now().date_naive();
    let (start, end) = bi_range(&query.start, &query.end, today, today)?;
    let inquiry = AdHocInquiry {
        start,
        end,
        customer_id: query.customer_id,
        product_id: query.product_id,
        doc_type: query.doc_type,
    };
    edge.ad_hoc_inquiry(store_or_default(&edge, query.store_id), &inquiry)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn bi_email_outbox(
    State(edge): State<Arc<Edge>>,
) -> Result<Json<Vec<EmailDelivery>>, (StatusCode, Json<ErrorResponse>)> {
    edge.email_outbox().await.map(Json).map_err(err_response)
}

#[derive(Debug, Deserialize)]
pub struct BiAccountingExportQuery {
    pub store_id: Option<Uuid>,
    pub journal: Option<String>,
    pub format: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
}

fn bad_request(error: String) -> (StatusCode, Json<ErrorResponse>) {
    (StatusCode::BAD_REQUEST, Json(ErrorResponse { error }))
}

/// `GET /bi/accounting-export?journal=&format=&store_id=&start=&end=`
/// — download one accounting journal (CSV or QuickBooks IIF) for
/// `[start, end]` (defaults: current month to date). `journal`
/// defaults to `daily-sales`, `format` to `csv`.
pub(super) async fn bi_accounting_export(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BiAccountingExportQuery>,
) -> Result<axum::response::Response, (StatusCode, Json<ErrorResponse>)> {
    let today = chrono::Utc::now().date_naive();
    let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    let (start, end) = bi_range(&query.start, &query.end, month_start, today)?;
    let journal =
        rp_accounting::AccountingJournal::parse(query.journal.as_deref().unwrap_or("daily-sales"))
            .map_err(|err| bad_request(err.to_string()))?;
    let format = rp_accounting::ExportFormat::parse(query.format.as_deref().unwrap_or("csv"))
        .map_err(|err| bad_request(err.to_string()))?;
    let (file_name, content_type, body) = edge
        .accounting_export(
            store_or_default(&edge, query.store_id),
            journal,
            format,
            start,
            end,
        )
        .await
        .map_err(err_response)?;
    Ok(axum::response::Response::builder()
        .header("content-type", content_type)
        .header(
            "content-disposition",
            format!("attachment; filename=\"{file_name}\""),
        )
        .body(axum::body::Body::from(body))
        .unwrap())
}

/// `POST /bi/email-outbox/send` — deliver the outbox's queued
/// entries over SMTP when configured. Returns the send summary;
/// when SMTP is not configured the summary reports
/// `smtp_configured: false` and the queue is left untouched.
pub(super) async fn bi_send_queued_mail(
    State(edge): State<Arc<Edge>>,
) -> Result<Json<SendQueuedSummary>, (StatusCode, Json<ErrorResponse>)> {
    edge.send_queued_mail()
        .await
        .map(Json)
        .map_err(err_response)
}
