//! Spiffs and commission (idea #1, Dec 2, 2026; migration
//! `0026_spiffs_commission`).
//!
//! The old Decor Enterprise app paid per-item bonuses (spiffs) to
//! sales staff and reported commission per rep
//! (`FrmMiscellaneousSpiff`, `FrmSpiffInquiry`,
//! `FrmReportingCommission`, `FrmReportingSalesByRepByCustomer`).
//! Decor-pos had no salesperson tracking at all; this module is the
//! wiring half over the `df-db::spiffs` repositories:
//!
//! * [`Edge::create_salesperson`] / [`Edge::update_salesperson`] /
//!   [`Edge::list_salespeople`] — the rep directory. A rep is not a
//!   login account; `user_id` optionally links one.
//! * [`Edge::create_spiff`] / [`Edge::update_spiff`] /
//!   [`Edge::list_spiffs`] — bonus rules + participants.
//! * [`Edge::resolve_salesperson`] — the rep for a sale: the
//!   counter's explicit pick, else the signed-in cashier's linked
//!   rep row, else none.
//! * [`Edge::accrue_spiffs_for_sale`] — per-line bonus accrual,
//!   written in the same transaction as the sale (called from
//!   checkout). The spiff amount follows the old app's formula
//!   (`SpiffClass.GenerateSpiffs`): `per_unit` pays qty x amount,
//!   `pct_extension` pays (extension) x rate, `pct_margin` pays
//!   (margin) x rate — all rounded to 2 decimals, margin floored
//!   at zero so a below-cost sale never earns a negative spiff.
//! * [`Edge::commission_report`] — per rep: net sales (completed
//!   sales less returns), commission due (rate x net sales),
//!   spiffs accrued / paid, cash already paid, and the unpaid
//!   balance, with a per-customer sales breakdown (the old
//!   sales-by-rep-by-customer view).
//! * [`Edge::pay_commission`] — record a cash payment for a
//!   period. A payment never exceeds the period's unpaid balance.
//!   Payments are applied to accrued spiffs first: once the
//!   period's cumulative payments cover its accrued spiff total,
//!   those accruals flip to `paid`.
//!
//! Dates are UTC dates throughout (the same convention as the
//! mobile KPIs and the daily reports): a sale's spiff window and
//! the report period both read `completed_at` / `created_at` as a
//! UTC date.

use std::collections::HashMap;

use chrono::{NaiveDate, Utc};
use df_db::{CommissionPayment, Salesperson, SpiffAccrual, SpiffRule};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;

/// One sale line's spiff inputs, collected at checkout so the
/// accrual can be written in the same transaction as the sale.
#[derive(Debug, Clone)]
pub struct AccrualLine {
    pub line_id: Uuid,
    pub product_id: Uuid,
    pub qty: Decimal,
    pub line_total: Decimal,
    pub unit_cost: Decimal,
}

/// The bonus a single sale line earned under one rule.
fn compute_spiff_amount(
    spiff_type: &str,
    amount: Decimal,
    qty: Decimal,
    line_total: Decimal,
    unit_cost: Decimal,
) -> Result<Decimal, EdgeError> {
    let raw = match spiff_type {
        "per_unit" => qty * amount,
        "pct_extension" => line_total * amount,
        "pct_margin" => {
            let margin = line_total - qty * unit_cost;
            margin.max(Decimal::ZERO) * amount
        }
        other => {
            return Err(EdgeError::InvalidInput(format!(
                "unknown spiff_type {other:?}"
            )));
        }
    };
    let mut out = raw.round_dp(2);
    out.rescale(2);
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSalespersonRequest {
    pub display_name: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub commission_rate_pct: Decimal,
    #[serde(default)]
    pub user_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSalespersonRequest {
    #[serde(default)]
    pub display_name: Option<String>,
    /// Absent = leave; `null` = clear; value = set.
    #[serde(default)]
    pub email: Option<Option<String>>,
    #[serde(default)]
    pub commission_rate_pct: Option<Decimal>,
    #[serde(default)]
    pub active: Option<bool>,
    /// Absent = leave; `null` = unlink; value = link.
    #[serde(default)]
    pub user_id: Option<Option<Uuid>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSpiffRequest {
    pub description: String,
    pub spiff_type: String,
    pub amount: Decimal,
    #[serde(default)]
    pub product_id: Option<Uuid>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    #[serde(default)]
    pub participant_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSpiffRequest {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub start_date: Option<NaiveDate>,
    #[serde(default)]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default)]
    pub participant_ids: Option<Vec<Uuid>>,
}

/// A spiff rule with its participant list, as the UI reads it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpiffRuleView {
    #[serde(flatten)]
    pub rule: SpiffRule,
    pub participant_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayCommissionRequest {
    pub salesperson_id: Uuid,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    /// Defaults to the period's full unpaid balance.
    #[serde(default)]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommissionByCustomer {
    pub customer_id: Option<Uuid>,
    pub customer_name: String,
    pub net_sales: Decimal,
}

/// One rep's commission position for a period.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalespersonCommission {
    pub salesperson_id: Uuid,
    pub display_name: String,
    pub commission_rate_pct: Decimal,
    /// Completed sales less returns (line totals, tax/eco excluded).
    pub net_sales: Decimal,
    /// `commission_rate_pct` % of net sales.
    pub commission_due: Decimal,
    /// Spiffs earned on sales in the period (accrued + paid).
    pub spiffs_accrued: Decimal,
    /// Of those, the spiffs already paid out.
    pub spiffs_paid: Decimal,
    /// Cash already paid for the period.
    pub paid_total: Decimal,
    /// `commission_due + spiffs_accrued - paid_total`, floored at 0.
    pub unpaid: Decimal,
    pub by_customer: Vec<CommissionByCustomer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommissionReport {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub rows: Vec<SalespersonCommission>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayCommissionResponse {
    pub payment: CommissionPayment,
    pub row: SalespersonCommission,
}

fn round2(amount: Decimal) -> Decimal {
    let mut out = amount.round_dp(2);
    out.rescale(2);
    out
}

fn display_name_for_customer(customer: &df_db::models::Customer) -> String {
    if let Some(company) = &customer.company_name {
        if !company.trim().is_empty() {
            return company.clone();
        }
    }
    let parts = [
        customer.first_name.as_deref(),
        customer.last_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");
    if parts.trim().is_empty() {
        customer.account_number.clone()
    } else {
        parts
    }
}

impl Edge {
    // --- salespeople ---------------------------------------------------------

    pub async fn create_salesperson(
        &self,
        req: CreateSalespersonRequest,
    ) -> Result<Salesperson, EdgeError> {
        if req.display_name.trim().is_empty() {
            return Err(EdgeError::InvalidInput(
                "salesperson display_name must not be blank".to_string(),
            ));
        }
        if req.commission_rate_pct < Decimal::ZERO || req.commission_rate_pct > Decimal::from(100) {
            return Err(EdgeError::InvalidInput(format!(
                "commission_rate_pct must be 0..=100, got {}",
                req.commission_rate_pct
            )));
        }
        if let Some(user_id) = req.user_id {
            df_db::get_user_by_id(self.pool(), user_id).await?;
        }
        let rep = Salesperson {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            display_name: req.display_name.trim().to_string(),
            email: req
                .email
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty()),
            commission_rate_pct: req.commission_rate_pct,
            active: true,
            user_id: req.user_id,
            created_at: Utc::now(),
        };
        df_db::insert_salesperson(self.pool(), &rep).await?;
        Ok(rep)
    }

    pub async fn update_salesperson(
        &self,
        id: Uuid,
        req: UpdateSalespersonRequest,
    ) -> Result<Salesperson, EdgeError> {
        let mut rep = df_db::get_salesperson(self.pool(), id).await?;
        if let Some(name) = req.display_name {
            if name.trim().is_empty() {
                return Err(EdgeError::InvalidInput(
                    "salesperson display_name must not be blank".to_string(),
                ));
            }
            rep.display_name = name.trim().to_string();
        }
        if let Some(email) = req.email {
            rep.email = email
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty());
        }
        if let Some(rate) = req.commission_rate_pct {
            if rate < Decimal::ZERO || rate > Decimal::from(100) {
                return Err(EdgeError::InvalidInput(format!(
                    "commission_rate_pct must be 0..=100, got {rate}"
                )));
            }
            rep.commission_rate_pct = rate;
        }
        if let Some(active) = req.active {
            rep.active = active;
        }
        if let Some(user_id) = req.user_id {
            if let Some(user_id) = user_id {
                df_db::get_user_by_id(self.pool(), user_id).await?;
            }
            rep.user_id = user_id;
        }
        df_db::update_salesperson(self.pool(), &rep).await?;
        Ok(rep)
    }

    pub async fn list_salespeople(
        &self,
        include_inactive: bool,
    ) -> Result<Vec<Salesperson>, EdgeError> {
        Ok(df_db::list_salespeople(self.pool(), self.config().org_id, include_inactive).await?)
    }

    // --- spiff rules ----------------------------------------------------------

    fn validate_spiff_amount(spiff_type: &str, amount: Decimal) -> Result<(), EdgeError> {
        match spiff_type {
            "per_unit" | "pct_extension" | "pct_margin" => {}
            other => {
                return Err(EdgeError::InvalidInput(format!(
                    "spiff_type must be per_unit, pct_extension or pct_margin, got {other:?}"
                )));
            }
        }
        if amount < Decimal::ZERO {
            return Err(EdgeError::InvalidInput(format!(
                "spiff amount must not be negative, got {amount}"
            )));
        }
        if spiff_type != "per_unit" && amount > Decimal::ONE {
            return Err(EdgeError::InvalidInput(format!(
                "pct spiff amount is a fraction 0..=1, got {amount}"
            )));
        }
        Ok(())
    }

    async fn validate_participants(&self, ids: &[Uuid]) -> Result<(), EdgeError> {
        for id in ids {
            df_db::get_salesperson(self.pool(), *id).await?;
        }
        Ok(())
    }

    pub async fn create_spiff(&self, req: CreateSpiffRequest) -> Result<SpiffRuleView, EdgeError> {
        if req.description.trim().is_empty() {
            return Err(EdgeError::InvalidInput(
                "spiff description must not be blank".to_string(),
            ));
        }
        Self::validate_spiff_amount(&req.spiff_type, req.amount)?;
        if req.start_date > req.end_date {
            return Err(EdgeError::InvalidInput(format!(
                "spiff start_date {} is after end_date {}",
                req.start_date, req.end_date
            )));
        }
        if let Some(product_id) = req.product_id {
            df_db::get_product(self.pool(), product_id).await?;
        }
        self.validate_participants(&req.participant_ids).await?;
        let rule = SpiffRule {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            description: req.description.trim().to_string(),
            spiff_type: req.spiff_type,
            amount: req.amount,
            product_id: req.product_id,
            start_date: req.start_date,
            end_date: req.end_date,
            active: true,
            created_at: Utc::now(),
        };
        let mut db_tx = self.pool().begin().await.map_err(df_db::DbError::Sqlx)?;
        df_db::insert_spiff(&mut *db_tx, &rule).await?;
        df_db::set_spiff_participants(&mut db_tx, rule.id, &req.participant_ids).await?;
        db_tx.commit().await.map_err(df_db::DbError::Sqlx)?;
        Ok(SpiffRuleView {
            rule,
            participant_ids: req.participant_ids,
        })
    }

    pub async fn update_spiff(
        &self,
        id: Uuid,
        req: UpdateSpiffRequest,
    ) -> Result<SpiffRuleView, EdgeError> {
        let mut rule = df_db::get_spiff(self.pool(), id).await?;
        if let Some(description) = req.description {
            if description.trim().is_empty() {
                return Err(EdgeError::InvalidInput(
                    "spiff description must not be blank".to_string(),
                ));
            }
            rule.description = description.trim().to_string();
        }
        if let Some(amount) = req.amount {
            Self::validate_spiff_amount(&rule.spiff_type, amount)?;
            rule.amount = amount;
        }
        if let Some(start) = req.start_date {
            rule.start_date = start;
        }
        if let Some(end) = req.end_date {
            rule.end_date = end;
        }
        if rule.start_date > rule.end_date {
            return Err(EdgeError::InvalidInput(format!(
                "spiff start_date {} is after end_date {}",
                rule.start_date, rule.end_date
            )));
        }
        if let Some(active) = req.active {
            rule.active = active;
        }
        if let Some(participant_ids) = &req.participant_ids {
            self.validate_participants(participant_ids).await?;
        }
        let mut db_tx = self.pool().begin().await.map_err(df_db::DbError::Sqlx)?;
        df_db::update_spiff(&mut *db_tx, &rule).await?;
        if let Some(participant_ids) = &req.participant_ids {
            df_db::set_spiff_participants(&mut db_tx, rule.id, participant_ids).await?;
        }
        db_tx.commit().await.map_err(df_db::DbError::Sqlx)?;
        let participant_ids = df_db::list_spiff_participants(self.pool(), rule.id).await?;
        Ok(SpiffRuleView {
            rule,
            participant_ids,
        })
    }

    pub async fn list_spiffs(
        &self,
        include_inactive: bool,
    ) -> Result<Vec<SpiffRuleView>, EdgeError> {
        let rules = df_db::list_spiffs(self.pool(), self.config().org_id, include_inactive).await?;
        let mut views = Vec::with_capacity(rules.len());
        for rule in rules {
            let participant_ids = df_db::list_spiff_participants(self.pool(), rule.id).await?;
            views.push(SpiffRuleView {
                rule,
                participant_ids,
            });
        }
        Ok(views)
    }

    // --- accruals -------------------------------------------------------------

    /// The rep for a sale: the counter's explicit pick (which must
    /// exist and be active), else the signed-in cashier's linked rep
    /// row when that row exists and is active, else none. A sale
    /// with no rep earns no spiffs and no commission.
    pub async fn resolve_salesperson(
        &self,
        input: Option<Uuid>,
        cashier_id: Option<Uuid>,
    ) -> Result<Option<Uuid>, EdgeError> {
        if let Some(rep_id) = input {
            let rep = df_db::get_salesperson(self.pool(), rep_id).await?;
            if !rep.active {
                return Err(EdgeError::InvalidInput(format!(
                    "salesperson {} is inactive",
                    rep.display_name
                )));
            }
            return Ok(Some(rep_id));
        }
        let Some(cashier_id) = cashier_id else {
            return Ok(None);
        };
        let linked =
            df_db::salesperson_for_user(self.pool(), self.config().org_id, cashier_id).await?;
        Ok(linked.filter(|rep| rep.active).map(|rep| rep.id))
    }

    /// Accrue spiffs for one completed sale, inside the caller's
    /// transaction. For each line, every active rule whose date
    /// range covers `sale_date` and which pays on that product is
    /// checked against its participant list; the rep earns the
    /// rule's amount for the line. Zero-amount accruals are skipped.
    /// The unique index on `(transaction_line_id, spiff_id,
    /// salesperson_id)` keeps a second call from double-accruing.
    pub(crate) async fn accrue_spiffs_for_sale(
        &self,
        db_tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        tx_id: Uuid,
        salesperson_id: Uuid,
        lines: &[AccrualLine],
        sale_date: NaiveDate,
    ) -> Result<Vec<SpiffAccrual>, EdgeError> {
        let mut accrued = Vec::new();
        let now = Utc::now();
        for line in lines {
            // Reads run on the sale's own transaction: the
            // `sqlite::memory:` pool has exactly one connection, so
            // going back to `self.pool()` here would wait out the
            // pool timeout while checkout holds that connection.
            let rules = df_db::list_active_spiffs_for_sale(
                &mut **db_tx,
                self.config().org_id,
                line.product_id,
                sale_date,
            )
            .await?;
            for rule in rules {
                let participants = df_db::list_spiff_participants(&mut **db_tx, rule.id).await?;
                if !participants.contains(&salesperson_id) {
                    continue;
                }
                let amount = compute_spiff_amount(
                    &rule.spiff_type,
                    rule.amount,
                    line.qty,
                    line.line_total,
                    line.unit_cost,
                )?;
                if amount.is_zero() {
                    continue;
                }
                let accrual = SpiffAccrual {
                    id: Uuid::now_v7(),
                    org_id: self.config().org_id,
                    store_id: self.config().store_id,
                    transaction_id: tx_id,
                    transaction_line_id: line.line_id,
                    salesperson_id,
                    spiff_id: rule.id,
                    amount,
                    status: "accrued".to_string(),
                    created_at: now,
                    paid_at: None,
                };
                df_db::insert_spiff_accrual(&mut **db_tx, &accrual).await?;
                accrued.push(accrual);
            }
        }
        Ok(accrued)
    }

    pub async fn list_spiff_accruals(
        &self,
        salesperson_id: Option<Uuid>,
        status: Option<String>,
    ) -> Result<Vec<SpiffAccrual>, EdgeError> {
        Ok(df_db::list_spiff_accruals(
            self.pool(),
            self.config().org_id,
            salesperson_id,
            status.as_deref(),
        )
        .await?)
    }

    // --- commission report + payment ------------------------------------------

    fn commission_row(
        rep: &Salesperson,
        net_sales: Decimal,
        spiffs_accrued: Decimal,
        spiffs_paid: Decimal,
        paid_total: Decimal,
        by_customer: Vec<CommissionByCustomer>,
    ) -> SalespersonCommission {
        let commission_due = round2(net_sales * rep.commission_rate_pct / Decimal::from(100));
        let total_due = commission_due + spiffs_accrued;
        let unpaid = (total_due - paid_total).max(Decimal::ZERO);
        SalespersonCommission {
            salesperson_id: rep.id,
            display_name: rep.display_name.clone(),
            commission_rate_pct: rep.commission_rate_pct,
            net_sales: round2(net_sales),
            commission_due,
            spiffs_accrued: round2(spiffs_accrued),
            spiffs_paid: round2(spiffs_paid),
            paid_total: round2(paid_total),
            unpaid: round2(unpaid),
            by_customer,
        }
    }

    async fn commission_row_for_rep(
        &self,
        rep: &Salesperson,
        store_id: Uuid,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<SalespersonCommission, EdgeError> {
        let pool = self.pool();
        let transactions = df_db::list_transactions_for_store(pool, store_id).await?;
        let mut net_sales = Decimal::ZERO;
        let mut by_customer: HashMap<Option<Uuid>, Decimal> = HashMap::new();
        for tx in &transactions {
            if tx.salesperson_id != Some(rep.id) {
                continue;
            }
            if tx.doc_type != "sale" && tx.doc_type != "return" {
                continue;
            }
            if tx.status != "completed" {
                continue;
            }
            let Some(completed_at) = tx.completed_at else {
                continue;
            };
            let date = completed_at.date_naive();
            if date < start || date > end {
                continue;
            }
            let lines = df_db::list_transaction_lines(pool, tx.id).await?;
            let total: Decimal = lines.iter().map(|l| l.line_total).sum();
            net_sales += total;
            *by_customer.entry(tx.customer_id).or_default() += total;
        }
        let mut by_customer_rows = Vec::with_capacity(by_customer.len());
        let mut name_cache: HashMap<Uuid, String> = HashMap::new();
        for (customer_id, total) in by_customer {
            let name = match customer_id {
                None => "Walk-in".to_string(),
                Some(id) => match name_cache.get(&id) {
                    Some(name) => name.clone(),
                    None => {
                        let name = df_db::get_customer(pool, id)
                            .await
                            .map(|c| display_name_for_customer(&c))
                            .unwrap_or_else(|_| id.to_string());
                        name_cache.insert(id, name.clone());
                        name
                    }
                },
            };
            by_customer_rows.push(CommissionByCustomer {
                customer_id,
                customer_name: name,
                net_sales: round2(total),
            });
        }
        by_customer_rows.sort_by_key(|a| std::cmp::Reverse(a.net_sales));
        let accruals =
            df_db::list_spiff_accruals(pool, self.config().org_id, Some(rep.id), None).await?;
        let mut spiffs_accrued = Decimal::ZERO;
        let mut spiffs_paid = Decimal::ZERO;
        for accrual in &accruals {
            let date = accrual.created_at.date_naive();
            if date < start || date > end {
                continue;
            }
            match accrual.status.as_str() {
                "accrued" => spiffs_accrued += accrual.amount,
                "paid" => {
                    spiffs_accrued += accrual.amount;
                    spiffs_paid += accrual.amount;
                }
                _ => {}
            }
        }
        let payments = df_db::list_commission_payments(pool, rep.id, start, end).await?;
        let paid_total: Decimal = payments.iter().map(|p| p.amount).sum();
        Ok(Self::commission_row(
            rep,
            net_sales,
            spiffs_accrued,
            spiffs_paid,
            paid_total,
            by_customer_rows,
        ))
    }

    /// Per-rep commission for `[start, end]` (UTC dates). Every rep
    /// in the org gets a row, including a zero row — the report is
    /// the payroll input, and a rep with no sales still shows up.
    pub async fn commission_report(
        &self,
        store_id: Uuid,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<CommissionReport, EdgeError> {
        if start > end {
            return Err(EdgeError::InvalidInput(format!(
                "commission report start {start} is after end {end}"
            )));
        }
        let reps = df_db::list_salespeople(self.pool(), self.config().org_id, true).await?;
        let mut rows = Vec::with_capacity(reps.len());
        for rep in &reps {
            rows.push(
                self.commission_row_for_rep(rep, store_id, start, end)
                    .await?,
            );
        }
        rows.sort_by_key(|a| std::cmp::Reverse(a.unpaid));
        Ok(CommissionReport { start, end, rows })
    }

    pub async fn pay_commission(
        &self,
        req: PayCommissionRequest,
    ) -> Result<PayCommissionResponse, EdgeError> {
        if req.period_start > req.period_end {
            return Err(EdgeError::InvalidInput(format!(
                "commission period start {} is after end {}",
                req.period_start, req.period_end
            )));
        }
        let rep = df_db::get_salesperson(self.pool(), req.salesperson_id).await?;
        let store_id = self.config().store_id;
        let row = self
            .commission_row_for_rep(&rep, store_id, req.period_start, req.period_end)
            .await?;
        let amount = req.amount.unwrap_or(row.unpaid);
        if amount <= Decimal::ZERO {
            return Err(EdgeError::InvalidInput(
                "commission payment amount must be greater than zero".to_string(),
            ));
        }
        if amount > row.unpaid {
            return Err(EdgeError::InvalidInput(format!(
                "commission payment {} exceeds the unpaid balance {} for {}",
                amount, row.unpaid, rep.display_name
            )));
        }
        let now = Utc::now();
        let payment = CommissionPayment {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            salesperson_id: rep.id,
            period_start: req.period_start,
            period_end: req.period_end,
            amount,
            note: req
                .note
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty()),
            paid_at: now,
            created_at: now,
        };
        let mut db_tx = self.pool().begin().await.map_err(df_db::DbError::Sqlx)?;
        df_db::insert_commission_payment(&mut *db_tx, &payment).await?;
        // Payments cover accrued spiffs first: once the period's
        // cumulative payments reach its accrued spiff total, those
        // accruals flip to `paid`.
        if row.spiffs_accrued > Decimal::ZERO && row.paid_total + amount >= row.spiffs_accrued {
            df_db::mark_accruals_paid_for_period(
                &mut *db_tx,
                self.config().org_id,
                rep.id,
                req.period_start,
                req.period_end,
                now,
            )
            .await?;
        }
        db_tx.commit().await.map_err(df_db::DbError::Sqlx)?;
        let row = self
            .commission_row_for_rep(&rep, store_id, req.period_start, req.period_end)
            .await?;
        Ok(PayCommissionResponse { payment, row })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn spiff_amounts_follow_the_old_app_formula() {
        // per_unit: qty x amount.
        assert_eq!(
            compute_spiff_amount("per_unit", dec("2"), dec("2"), dec("200"), dec("50")).unwrap(),
            dec("4.00")
        );
        // pct_extension: line extension x rate.
        assert_eq!(
            compute_spiff_amount(
                "pct_extension",
                dec("0.10"),
                dec("2"),
                dec("200"),
                dec("50")
            )
            .unwrap(),
            dec("20.00")
        );
        // pct_margin: (extension - qty x cost) x rate.
        assert_eq!(
            compute_spiff_amount("pct_margin", dec("0.10"), dec("2"), dec("200"), dec("50"))
                .unwrap(),
            dec("10.00")
        );
        // A below-cost sale earns no spiff, never a negative one.
        assert_eq!(
            compute_spiff_amount("pct_margin", dec("0.10"), dec("2"), dec("80"), dec("50"))
                .unwrap(),
            dec("0.00")
        );
        // Rounds to cents, like the old app's ROUND(..., 2).
        assert_eq!(
            compute_spiff_amount(
                "pct_extension",
                dec("0.10"),
                dec("1"),
                dec("33.33"),
                dec("0")
            )
            .unwrap(),
            dec("3.33")
        );
        assert!(compute_spiff_amount("per_case", dec("1"), dec("1"), dec("1"), dec("0")).is_err());
    }
}
