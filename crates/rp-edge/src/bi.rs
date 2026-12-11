//! BI on the edge (Phase 6, v1.0; spec §7).
//!
//! The Rust API the HTTP endpoints call — no HTTP here. Every
//! method delegates to `rp-reports` (the single implementation);
//! this module is wiring only (pool/config lookup + the outbox
//! directory from [`EdgeConfig`](crate::types::EdgeConfig)).
//!
//! * [`Edge::kpi_dashboard`] — one store's KPI dashboard
//!   (sales, margin, inventory turns, AR aging, formula usage
//!   tracked only).
//! * [`Edge::dashboard_aggregate`] — one store's dashboard
//!   aggregate for the Products / Vendors / Dashboards screens
//!   (sales, daily, by-category, tenders, top products /
//!   customers, tint, low stock).
//! * [`Edge::eco_remittance`] — org-wide PaintCare/eco-fee
//!   remittance by jurisdiction.
//! * [`Edge::ad_hoc_inquiry`] — completed transactions filtered
//!   by date range + optional customer / product / doc type.
//! * [`Edge::slow_stock_report`] — slow-moving / dead stock plus
//!   per-line inventory turns over the trailing 12 months
//!   (decompile idea #13).
//! * [`Edge::credit_hold_report`] — every customer on credit
//!   hold, ledger-sum balance plus allocation-aware overdue /
//!   aging (Wave 4 #16).
//! * [`Edge::email_outbox`] — the queued scheduled-email
//!   deliveries from `manifest.json` in the configured outbox
//!   directory. Refused (`NotFound`) when no outbox directory is
//!   configured — the edge never invents a delivery record.
//! * [`Edge::accounting_export`] — a QuickBooks / Xero journal
//!   export (CSV or IIF) for daily sales, tax collected, AR
//!   payments, or COGS (post-v1.3.0 roadmap item 2).
//! * [`Edge::send_queued_mail`] — deliver the outbox's queued
//!   entries over SMTP when configured (post-v1.3.0 roadmap item
//!   2); when SMTP is not configured it reports the queue
//!   untouched instead of erroring.

use chrono::NaiveDate;
use rp_accounting::{AccountingJournal, ExportFormat};
use rp_mail::SendQueuedSummary;
use rp_reports::{
    AdHocInquiry, CreditHoldReport, DashboardAggregate, EcoRemittanceReport, EmailDelivery,
    InquiryRow, KpiDashboard, SlowStockReport,
};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;

impl Edge {
    /// One store's KPI dashboard for `[start, end]`, AR aging as
    /// of `as_of`.
    pub async fn kpi_dashboard(
        &self,
        store_id: Uuid,
        start: NaiveDate,
        end: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<KpiDashboard, EdgeError> {
        Ok(rp_reports::kpi_dashboard(
            self.pool(),
            self.config().org_id,
            store_id,
            start,
            end,
            as_of,
            self.currency(),
        )
        .await?)
    }

    /// One store's dashboard aggregate for `[start, end]`
    /// (sales, daily, by-category, tenders, top products /
    /// customers, tint, low stock).
    pub async fn dashboard_aggregate(
        &self,
        store_id: Uuid,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<DashboardAggregate, EdgeError> {
        Ok(rp_reports::dashboard_aggregate(
            self.pool(),
            self.config().org_id,
            store_id,
            start,
            end,
            self.currency(),
        )
        .await?)
    }

    /// Org-wide eco-fee remittance for `[start, end]`.
    pub async fn eco_remittance(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<EcoRemittanceReport, EdgeError> {
        Ok(rp_reports::eco_remittance_report(
            self.pool(),
            self.config().org_id,
            start,
            end,
            self.currency(),
        )
        .await?)
    }

    /// Ad-hoc inquiry over one store's completed transactions.
    pub async fn ad_hoc_inquiry(
        &self,
        store_id: Uuid,
        inquiry: &AdHocInquiry,
    ) -> Result<Vec<InquiryRow>, EdgeError> {
        Ok(rp_reports::run_inquiry(self.pool(), store_id, inquiry, self.currency()).await?)
    }

    /// Slow-moving / dead stock plus per-line inventory turns for
    /// one store as of `as_of` (defaults 6 / 12 months).
    pub async fn slow_stock_report(
        &self,
        store_id: Uuid,
        as_of: NaiveDate,
        slow_months: u32,
        dead_months: u32,
    ) -> Result<SlowStockReport, EdgeError> {
        Ok(rp_reports::slow_stock_report(
            self.pool(),
            self.config().org_id,
            store_id,
            as_of,
            slow_months,
            dead_months,
            self.currency(),
        )
        .await?)
    }

    /// Every customer on credit hold in the org as of `as_of`
    /// (Wave 4 #16).
    pub async fn credit_hold_report(
        &self,
        as_of: NaiveDate,
    ) -> Result<CreditHoldReport, EdgeError> {
        Ok(rp_reports::credit_hold_report(
            self.pool(),
            self.config().org_id,
            as_of,
            self.currency(),
        )
        .await?)
    }

    /// Queued scheduled-email deliveries from the configured
    /// outbox directory's `manifest.json`. An absent manifest
    /// reads as an empty outbox; an unconfigured outbox directory
    /// is an error, not an empty list.
    pub async fn email_outbox(&self) -> Result<Vec<EmailDelivery>, EdgeError> {
        let Some(dir) = self.email_outbox_dir() else {
            return Err(EdgeError::NotFound(
                "no email outbox directory configured for this edge (call Edge::set_email_outbox_dir or rp-server edge --email-outbox)"
                    .to_string(),
            ));
        };
        Ok(rp_reports::read_outbox_manifest(&dir)?)
    }

    /// One accounting journal export for a store over `[start,
    /// end]`: returns `(file_name, content_type, body)`. The
    /// store's code names the journal lines (the IIF `NAME`
    /// column). A reversed range or an unknown journal/format is
    /// refused by `rp-accounting`, not exported empty.
    pub async fn accounting_export(
        &self,
        store_id: Uuid,
        journal: AccountingJournal,
        format: ExportFormat,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<(String, String, String), EdgeError> {
        let store = rp_db::get_store(self.pool(), store_id).await?;
        let (file_name, body) = rp_accounting::export_journal(
            self.pool(),
            store_id,
            &store.code,
            journal,
            format,
            start,
            end,
        )
        .await?;
        let content_type = match format {
            ExportFormat::Csv => "text/csv",
            ExportFormat::Iif => "text/plain",
        };
        Ok((file_name, content_type.to_string(), body))
    }

    /// Deliver the outbox's queued (and retry its failed) entries
    /// over SMTP when configured. An unconfigured outbox directory
    /// is `NotFound`, like [`Edge::email_outbox`]; unconfigured
    /// SMTP is *not* an error — the summary reports
    /// `smtp_configured: false` with everything left queued, and
    /// `mailto:` keeps working.
    pub async fn send_queued_mail(&self) -> Result<SendQueuedSummary, EdgeError> {
        let Some(dir) = self.email_outbox_dir() else {
            return Err(EdgeError::NotFound(
                "no email outbox directory configured for this edge (call Edge::set_email_outbox_dir or rp-server edge --email-outbox)"
                    .to_string(),
            ));
        };
        let Some(config) = self.smtp_config()? else {
            let deliveries = rp_reports::read_outbox_manifest(&dir)?;
            let total = deliveries.len();
            let skipped = deliveries.iter().filter(|d| d.status == "sent").count();
            return Ok(SendQueuedSummary {
                smtp_configured: false,
                total,
                sent: 0,
                failed: Vec::new(),
                skipped,
            });
        };
        let transport = rp_mail::LettreTransport::new(&config)?;
        Ok(rp_mail::send_queued_mail(&dir, &transport).await?)
    }
}
