//! `rp-reports` — reports computed from `rp-db` data (Phase 2, v0.3; spec §7).
//!
//! * [`daily_usage_report`] — one store, one date: tracked formulas
//!   recorded (count + per-color breakdown), colorant usage (per
//!   colorant, fl oz + cost via `rp-domain` tint math) and sales
//!   totals from the completed transactions that day.
//! * [`low_stock_report`] — products below their minimum level (from
//!   the append-only inventory ledger), with purchase-order
//!   suggestions from [`rp_edi::generate_purchase_orders`].
//! * [`kpi_dashboard`] — Phase 6: one store's KPI dashboard
//!   (sales, margin, inventory turns, AR aging, formula usage
//!   tracked only) plus [`run_inquiry`] ad-hoc inquiries.
//! * [`dashboard_aggregate`] — Products / Vendors / Dashboards
//!   screens: one store's dashboard aggregate (sales, daily,
//!   by-category, tenders, top products / customers, tint, low
//!   stock), reusing the KPI sales + tint derivations.
//! * [`slow_stock_report`] — slow-moving / dead stock plus
//!   per-line inventory turns over the trailing 12 months
//!   (decompile idea #13; old app
//!   `FrmReportingSlowMovingStock` / `FrmReportingInventoryTurns`).
//! * [`credit_hold_report`] — every customer on credit hold
//!   (Wave 4 #16), ledger-sum balance plus allocation-aware
//!   overdue / aging (JSON + [`render_credit_hold_csv`]).
//! * [`eco_remittance_report`] — Phase 6: PaintCare/eco-fee
//!   remittance by jurisdiction (JSON + [`render_eco_csv`]).
//! * [`deliver_to_outbox`] — Phase 6: scheduled email delivery
//!   as a file-based outbox (rendered file + `manifest.json`);
//!   no live SMTP send.
//! * [`render_kpi_dashboard_pdf`] — Phase 6: the KPI dashboard
//!   as a real Typst PDF (same binary resolution as statements).
//!
//! Every report has a structured type (JSON-serializable) and a
//! plain-text rendering (`render_text`).
//! All money and volumes are `rust_decimal::Decimal` — never floats.
//!
//! No Excel output: that is Phase 6 (spec §7) — and Phase 6 has
//! no `.xlsx` writer available offline (no xlsx crate is vendored
//! in the cargo cache), so scheduled Excel delivery is a real CSV
//! (which Excel opens natively) plus a Typst PDF; see
//! [`outbox`] and the Phase 6 job in `rp-jobs`.
//!
//! Known gap, stated plainly: the schema has **no min-level table**
//! for products (spec §5 defines no `product_min_levels` table), so
//! the low-stock report takes its product thresholds from the caller
//! (`ProductThreshold`). The caller — today the edge daemon's
//! operator-configured thresholds — owns them until a back-office
//! min/max table lands in Phase 3.

pub mod credit_hold;
pub mod daily;
pub mod dashboard;
pub mod eco;
pub mod error;
pub mod kpi;
pub mod low_stock;
pub mod outbox;
pub mod slow_stock;
pub mod statement;

pub use credit_hold::{
    CreditHoldReport, CreditHoldRow, CreditHoldSummary, credit_hold_report, render_credit_hold_csv,
};
pub use daily::{ColorUsage, ColorantUsage, DailyUsageReport, SalesTotals, daily_usage_report};
pub use dashboard::{
    CategoryRow, DailySalesRow, DashboardAggregate, DashboardSales, DashboardTint, LowStockRow,
    TenderRow, TopCustomerRow, TopProductRow, dashboard_aggregate,
};
pub use eco::{EcoJurisdictionRow, EcoRemittanceReport, eco_remittance_report, render_eco_csv};
pub use error::ReportError;
pub use kpi::{
    AdHocInquiry, FormulaColorUsage, FormulaUsage, InquiryRow, KpiDashboard, KpiInventory,
    KpiMargin, KpiSales, kpi_dashboard, render_kpi_dashboard_pdf, render_kpi_dashboard_typst,
    run_inquiry,
};
pub use low_stock::{LowStockProduct, LowStockReport, ProductThreshold, low_stock_report};
pub use outbox::{
    EmailDelivery, deliver_to_outbox, file_sha256, read_outbox_manifest, update_outbox_delivery,
};
pub use slow_stock::{
    SlowStockReport, SlowStockRow, SlowStockStatus, SlowStockSummary, render_slow_stock_csv,
    slow_stock_report,
};
pub use statement::{
    StatementHeader, build_statements, format_money, header_for, period_label, persist_statement,
    render_statement_pdf, render_statement_typst, resolve_typst_binary, statement_pdf_sha256,
    to_statement_row,
};

#[cfg(test)]
pub(crate) mod test_support {
    use rp_db::{AnyPool, Dialect};

    /// In-memory SQLite pool with all migrations applied.
    pub(crate) async fn test_pool() -> AnyPool {
        let pool = rp_db::connect("sqlite::memory:").await.unwrap();
        rp_db::migrate(&pool, Dialect::Sqlite).await.unwrap();
        pool
    }
}
