//! Customer setup for the counter (`POST /pos/customers`,
//! `POST /pos/customers/{id}`): create and edit customer accounts.
//!
//! * [`Edge::create_customer`] — validates and inserts a customer.
//!   A blank account number is auto-assigned (`C-1001`, `C-1002`, …
//!   — one past the highest numeric `C-` account in this org).
//! * [`Edge::update_customer`] — replaces every editable field.
//!
//! Credit controls (charge account on/off, credit limit, terms,
//! finance rate, credit hold, portal access) are receivables
//! decisions: the HTTP layer passes `allow_credit = true` only for
//! roles holding `ArPayment` (Manager / Admin). A cashier can still
//! set up and edit contact, address, tax-exempt and price-level
//! details; a cashier request that tries to change a credit control
//! is rejected with [`EdgeError::Forbidden`] (403).
//!
//! All money is `Decimal` — never floats.

use chrono::NaiveDate;
use df_ar::{AgingSummary, Statement, StatementLine};
use df_db::models::{Customer, CustomerJob, StatementRow};
use df_domain::{Currency, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;

/// Customer types the setup form accepts.
pub const CUSTOMER_TYPES: &[&str] = &["retail", "contractor", "commercial"];

/// Default payment terms for a new customer.
pub const DEFAULT_PAYMENT_TERMS: &str = "NET30";

/// Body of `POST /pos/customers` (create) and `POST
/// /pos/customers/{id}` (full update). Every field is optional on
/// the wire; omitted fields take the defaults below. On update the
/// request **replaces** the stored values, so the form sends the
/// whole record (blank strings clear a field).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomerInput {
    /// Blank → auto-assigned on create; on update blank keeps the
    /// stored account number.
    pub account_number: Option<String>,
    /// `retail` (default), `contractor` or `commercial`.
    pub customer_type: Option<String>,
    pub company_name: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub address_line1: Option<String>,
    pub address_line2: Option<String>,
    pub city: Option<String>,
    pub province: Option<String>,
    pub postal_code: Option<String>,
    pub notes: Option<String>,
    pub price_level_id: Option<Uuid>,
    pub tax_exempt_cert: Option<String>,
    pub tax_exempt_expires: Option<NaiveDate>,
    pub require_po_number: bool,
    pub require_job_name: bool,
    // --- credit controls (Manager / Admin only) ---
    pub charge_enabled: bool,
    pub credit_limit: Option<Decimal>,
    pub payment_terms: Option<String>,
    pub terms_days: Option<i32>,
    pub finance_rate_pct_monthly: Option<Decimal>,
    pub credit_hold: bool,
    pub portal_enabled: bool,
}

fn clean(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Next free `C-NNNN` account number: one past the highest numeric
/// `C-` suffix in use (starting at `C-1001`).
fn next_account_number(existing: &[Customer]) -> String {
    let max = existing
        .iter()
        .filter_map(|c| c.account_number.strip_prefix("C-"))
        .filter_map(|n| n.parse::<u64>().ok())
        .max()
        .unwrap_or(1000);
    format!("C-{}", max.max(1000) + 1)
}

/// The credit-control fields of a customer, for comparing what a
/// request would change.
#[derive(PartialEq)]
struct CreditControls {
    charge_enabled: bool,
    credit_limit: Decimal,
    payment_terms: String,
    terms_days: Option<i32>,
    finance_rate_pct_monthly: Option<Decimal>,
    credit_hold: bool,
    portal_enabled: bool,
}

impl CreditControls {
    fn of(c: &Customer) -> Self {
        Self {
            charge_enabled: c.charge_enabled,
            credit_limit: c.credit_limit,
            payment_terms: c.payment_terms.clone(),
            terms_days: c.terms_days,
            finance_rate_pct_monthly: c.finance_rate_pct_monthly,
            credit_hold: c.credit_hold,
            portal_enabled: c.portal_enabled,
        }
    }
}

impl Edge {
    /// Validate `input` and apply it onto `customer` (a fresh
    /// record on create, the stored one on update).
    async fn apply_customer_input(
        &self,
        customer: &mut Customer,
        input: CustomerInput,
    ) -> Result<(), EdgeError> {
        let customer_type = clean(input.customer_type)
            .map(|t| t.to_lowercase())
            .unwrap_or_else(|| customer.customer_type.clone());
        let customer_type = if customer_type.is_empty() {
            "retail".to_string()
        } else {
            customer_type
        };
        if !CUSTOMER_TYPES.contains(&customer_type.as_str()) {
            return Err(EdgeError::InvalidInput(format!(
                "customer type must be one of {}",
                CUSTOMER_TYPES.join(", ")
            )));
        }
        let company_name = clean(input.company_name);
        let first_name = clean(input.first_name);
        let last_name = clean(input.last_name);
        if company_name.is_none() && first_name.is_none() && last_name.is_none() {
            return Err(EdgeError::InvalidInput(
                "a company name or a first/last name is required".to_string(),
            ));
        }
        let email = clean(input.email);
        if let Some(email) = &email {
            let valid = email
                .split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'));
            if !valid {
                return Err(EdgeError::InvalidInput(format!(
                    "{email} is not a valid email address"
                )));
            }
        }
        if let Some(level_id) = input.price_level_id {
            df_db::get_price_level(self.pool(), level_id)
                .await
                .map_err(|_| EdgeError::InvalidInput(format!("unknown price level {level_id}")))?;
        }
        let credit_limit = input.credit_limit.unwrap_or(Decimal::ZERO);
        if credit_limit < Decimal::ZERO {
            return Err(EdgeError::InvalidInput(
                "credit limit cannot be negative".to_string(),
            ));
        }
        if input.terms_days.is_some_and(|d| !(0..=365).contains(&d)) {
            return Err(EdgeError::InvalidInput(
                "terms days must be between 0 and 365".to_string(),
            ));
        }
        if input
            .finance_rate_pct_monthly
            .is_some_and(|r| r < Decimal::ZERO || r > Decimal::from(100))
        {
            return Err(EdgeError::InvalidInput(
                "finance rate must be between 0 and 100 percent per month".to_string(),
            ));
        }

        if let Some(account_number) = clean(input.account_number) {
            if account_number != customer.account_number {
                match df_db::get_customer_by_account(
                    self.pool(),
                    self.config().org_id,
                    &account_number,
                )
                .await
                {
                    Ok(other) if other.id != customer.id => {
                        return Err(EdgeError::InvalidInput(format!(
                            "account number {account_number} is already in use"
                        )));
                    }
                    Ok(_) | Err(df_db::DbError::NotFound(_)) => {}
                    Err(err) => return Err(err.into()),
                }
                customer.account_number = account_number;
            }
        }

        customer.customer_type = customer_type;
        customer.company_name = company_name;
        customer.first_name = first_name;
        customer.last_name = last_name;
        customer.email = email;
        customer.phone = clean(input.phone);
        customer.address_line1 = clean(input.address_line1);
        customer.address_line2 = clean(input.address_line2);
        customer.city = clean(input.city);
        customer.province = clean(input.province);
        customer.postal_code = clean(input.postal_code).map(|p| p.to_uppercase());
        customer.notes = clean(input.notes);
        customer.price_level_id = input.price_level_id;
        customer.tax_exempt_cert = clean(input.tax_exempt_cert);
        customer.tax_exempt_expires = input.tax_exempt_expires;
        customer.require_po_number = input.require_po_number;
        customer.require_job_name = input.require_job_name;
        customer.charge_enabled = input.charge_enabled;
        customer.credit_limit = credit_limit;
        customer.payment_terms = clean(input.payment_terms)
            .map(|t| t.to_uppercase())
            .unwrap_or_else(|| DEFAULT_PAYMENT_TERMS.to_string());
        customer.terms_days = input.terms_days;
        customer.finance_rate_pct_monthly = input.finance_rate_pct_monthly;
        customer.credit_hold = input.credit_hold;
        customer.portal_enabled = input.portal_enabled;
        Ok(())
    }

    /// Create a customer (`POST /pos/customers`). `allow_credit`
    /// must be `true` to set any credit control away from its
    /// default (no charge account, zero limit, `NET30`, no hold, no
    /// portal).
    pub async fn create_customer(
        &self,
        input: CustomerInput,
        allow_credit: bool,
    ) -> Result<Customer, EdgeError> {
        let mut customer = Customer {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            account_number: String::new(),
            customer_type: "retail".to_string(),
            company_name: None,
            first_name: None,
            last_name: None,
            email: None,
            phone: None,
            price_level_id: None,
            salesperson_id: None,
            tax_exempt_cert: None,
            tax_exempt_expires: None,
            charge_enabled: false,
            credit_limit: Decimal::ZERO,
            payment_terms: DEFAULT_PAYMENT_TERMS.to_string(),
            terms_days: None,
            finance_rate_pct_monthly: None,
            credit_hold: false,
            require_po_number: false,
            require_job_name: false,
            portal_enabled: false,
            address_line1: None,
            address_line2: None,
            city: None,
            province: None,
            postal_code: None,
            notes: None,
        };
        let defaults = CreditControls::of(&customer);
        self.apply_customer_input(&mut customer, input).await?;
        if !allow_credit && CreditControls::of(&customer) != defaults {
            return Err(EdgeError::Forbidden(
                "only a manager or admin can set charge-account / credit settings".to_string(),
            ));
        }
        if customer.account_number.is_empty() {
            let existing = df_db::list_customers_for_org(self.pool(), self.config().org_id).await?;
            customer.account_number = next_account_number(&existing);
        }
        df_db::insert_customer(self.pool(), &customer).await?;
        Ok(df_db::get_customer(self.pool(), customer.id).await?)
    }

    /// Replace a customer's editable fields (`POST
    /// /pos/customers/{id}`). An unknown id, or one from another
    /// org, is a 404. `allow_credit` must be `true` to change any
    /// credit control.
    pub async fn update_customer(
        &self,
        id: Uuid,
        input: CustomerInput,
        allow_credit: bool,
    ) -> Result<Customer, EdgeError> {
        let mut customer = df_db::get_customer(self.pool(), id).await?;
        if customer.org_id != self.config().org_id {
            return Err(EdgeError::NotFound(format!("customer {id}")));
        }
        let before = CreditControls::of(&customer);
        self.apply_customer_input(&mut customer, input).await?;
        if !allow_credit && CreditControls::of(&customer) != before {
            return Err(EdgeError::Forbidden(
                "only a manager or admin can change charge-account / credit settings".to_string(),
            ));
        }
        df_db::update_customer(self.pool(), &customer).await?;
        Ok(df_db::get_customer(self.pool(), id).await?)
    }
}

// --- customer jobs ----------------------------------------------------------

/// Body of `POST /pos/customers/{id}/jobs` (create). `job_code`
/// must be unique per customer (the `customer_jobs` table enforces
/// `UNIQUE (customer_id, job_code)`); `site_address_json` is any
/// JSON value — the counter sends the site address as a plain
/// string. `is_active` defaults to true.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomerJobInput {
    pub job_code: String,
    pub job_name: String,
    pub site_address_json: Option<serde_json::Value>,
    pub tax_zone_override: Option<Uuid>,
    pub is_active: bool,
}

impl Default for CustomerJobInput {
    fn default() -> Self {
        Self {
            job_code: String::new(),
            job_name: String::new(),
            site_address_json: None,
            tax_zone_override: None,
            is_active: true,
        }
    }
}

/// Body of `POST /pos/customers/jobs/{id}/update` (partial update).
/// Only the fields present are changed; `is_active: Some(false)`
/// deactivates a job (it stays on the sub-ledger, it just stops
/// being offered for new tickets).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomerJobUpdate {
    pub job_code: Option<String>,
    pub job_name: Option<String>,
    pub site_address_json: Option<serde_json::Value>,
    pub tax_zone_override: Option<Uuid>,
    pub is_active: Option<bool>,
}

/// One statement in a [`StatementRunSummary`]: the frozen figures
/// plus the PDF outcome. `pdf_bytes` / `pdf_sha256` are `None`
/// when the Typst render failed for that account (the statement
/// itself is still frozen — see `error`); a later run or a
/// per-statement download re-renders it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatementRunEntry {
    pub customer_id: Uuid,
    pub account_number: String,
    pub statement_id: Uuid,
    pub closing_balance: Money,
    pub pdf_bytes: Option<usize>,
    pub pdf_sha256: Option<String>,
    pub error: Option<String>,
}

/// Outcome of `POST /ar/statements/run`: one frozen statement per
/// charge account for the period, from [`Edge::generate_statements`]
/// (the `df-ar` batch — finance charges assessed idempotently,
/// rows persisted, re-runs a no-op), each with its rendered PDF
/// recorded on the row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatementRunSummary {
    pub period: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub statements: Vec<StatementRunEntry>,
}

/// Parse a `"YYYY-MM"` period into its first and last day.
/// A malformed period is a 400, not a silent default.
fn parse_statement_period(period: &str) -> Result<(NaiveDate, NaiveDate), EdgeError> {
    let invalid = || EdgeError::InvalidInput(format!("period must be YYYY-MM, got {period:?}"));
    let (year, month) = period.split_once('-').ok_or_else(invalid)?;
    if year.len() != 4 || month.len() != 2 {
        return Err(invalid());
    }
    let year: i32 = year.parse().map_err(|_| invalid())?;
    let month: u32 = month.parse().map_err(|_| invalid())?;
    let start = NaiveDate::from_ymd_opt(year, month, 1).ok_or_else(invalid)?;
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let end = NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .ok_or_else(invalid)?
        .pred_opt()
        .ok_or_else(invalid)?;
    Ok((start, end))
}

/// One aging bucket out of a stored `aging_json` value. Two
/// writers freeze statements: the edge batch stores plain decimal
/// strings (`{"current": "553.75", …}`), while `df-reports`'
/// `persist_statement` serialises `Money` objects
/// (`{"current": {"amount": "553.75", "currency": "Usd"}, …}`).
/// Both read back to the same figures.
fn aging_bucket(
    value: &serde_json::Value,
    key: &str,
    currency: Currency,
) -> Result<Money, EdgeError> {
    let bucket = value.get(key).ok_or_else(|| {
        EdgeError::InvalidInput(format!("statement aging_json is missing bucket {key}"))
    })?;
    match bucket {
        serde_json::Value::String(text) => {
            Money::from_str_amount(text, currency).map_err(EdgeError::Domain)
        }
        serde_json::Value::Object(map) => {
            let text = map.get("amount").and_then(|v| v.as_str()).ok_or_else(|| {
                EdgeError::InvalidInput(format!("statement aging_json bucket {key} has no amount"))
            })?;
            Money::from_str_amount(text, currency).map_err(EdgeError::Domain)
        }
        _ => Err(EdgeError::InvalidInput(format!(
            "statement aging_json bucket {key} is not a decimal"
        ))),
    }
}

fn aging_from_json(
    value: &serde_json::Value,
    currency: Currency,
) -> Result<AgingSummary, EdgeError> {
    Ok(AgingSummary {
        current: aging_bucket(value, "current", currency)?,
        days_31_60: aging_bucket(value, "31-60", currency)?,
        days_61_90: aging_bucket(value, "61-90", currency)?,
        days_91_120: aging_bucket(value, "91-120", currency)?,
        over_120: aging_bucket(value, "120+", currency)?,
    })
}

/// Ledger lines for a frozen statement: entries dated inside the
/// period, oldest first, with the ledger's signed amounts.
fn frozen_statement_lines(
    entries: &[df_db::models::ArLedgerEntry],
    period_start: NaiveDate,
    period_end: NaiveDate,
    currency: Currency,
) -> Vec<StatementLine> {
    let mut lines: Vec<StatementLine> = entries
        .iter()
        .filter(|e| {
            let day = e.created_at.date_naive();
            day >= period_start && day <= period_end
        })
        .map(|e| StatementLine {
            entry_id: e.id,
            entry_date: e.created_at.date_naive(),
            entry_type: e.entry_type.clone(),
            reference: e.reference_id.to_string(),
            amount: Money::new(e.amount, currency),
            due_date: e.due_date,
        })
        .collect();
    lines.sort_by_key(|l| l.entry_date);
    lines
}

impl Edge {
    /// The customer row for a job operation, or 404 when the id is
    /// unknown or belongs to another org (this edge serves one org).
    async fn customer_in_org(&self, id: Uuid) -> Result<Customer, EdgeError> {
        let customer = df_db::get_customer(self.pool(), id).await?;
        if customer.org_id != self.config().org_id {
            return Err(EdgeError::NotFound(format!("customer {id}")));
        }
        Ok(customer)
    }

    /// The job row for an update/delete, with its owning customer
    /// checked against this org.
    async fn job_in_org(&self, id: Uuid) -> Result<CustomerJob, EdgeError> {
        let job = df_db::get_customer_job(self.pool(), id).await?;
        self.customer_in_org(job.customer_id).await?;
        Ok(job)
    }

    /// Jobs for one charge account, by job code
    /// (`GET /pos/customers/{id}/jobs`). An unknown customer, or
    /// one from another org, is a 404.
    pub async fn list_customer_jobs(
        &self,
        customer_id: Uuid,
    ) -> Result<Vec<CustomerJob>, EdgeError> {
        self.customer_in_org(customer_id).await?;
        Ok(df_db::list_jobs_for_customer(self.pool(), customer_id).await?)
    }

    /// Create a job under a charge account
    /// (`POST /pos/customers/{id}/jobs`). The code must be
    /// non-blank and unique for this customer; the name must be
    /// non-blank. `site_address_json` defaults to JSON null.
    pub async fn create_customer_job(
        &self,
        customer_id: Uuid,
        input: CustomerJobInput,
    ) -> Result<CustomerJob, EdgeError> {
        self.customer_in_org(customer_id).await?;
        let job_code = input.job_code.trim().to_string();
        let job_name = input.job_name.trim().to_string();
        if job_code.is_empty() {
            return Err(EdgeError::InvalidInput("job code is required".to_string()));
        }
        if job_name.is_empty() {
            return Err(EdgeError::InvalidInput("job name is required".to_string()));
        }
        let existing = df_db::list_jobs_for_customer(self.pool(), customer_id).await?;
        if existing.iter().any(|j| j.job_code == job_code) {
            return Err(EdgeError::InvalidInput(format!(
                "job code {job_code} already exists for this customer"
            )));
        }
        let job = CustomerJob {
            id: Uuid::now_v7(),
            customer_id,
            job_code,
            job_name,
            site_address_json: input.site_address_json.unwrap_or(serde_json::Value::Null),
            tax_zone_override: input.tax_zone_override,
            is_active: input.is_active,
        };
        df_db::insert_customer_job(self.pool(), &job).await?;
        Ok(df_db::get_customer_job(self.pool(), job.id).await?)
    }

    /// Partially update a job (`POST /pos/customers/jobs/{id}/update`).
    /// A changed code must stay unique for the customer.
    pub async fn update_customer_job(
        &self,
        id: Uuid,
        input: CustomerJobUpdate,
    ) -> Result<CustomerJob, EdgeError> {
        let mut job = self.job_in_org(id).await?;
        if let Some(code) = input.job_code {
            let code = code.trim().to_string();
            if code.is_empty() {
                return Err(EdgeError::InvalidInput(
                    "job code cannot be blank".to_string(),
                ));
            }
            if code != job.job_code {
                let siblings = df_db::list_jobs_for_customer(self.pool(), job.customer_id).await?;
                if siblings.iter().any(|j| j.id != id && j.job_code == code) {
                    return Err(EdgeError::InvalidInput(format!(
                        "job code {code} already exists for this customer"
                    )));
                }
                job.job_code = code;
            }
        }
        if let Some(name) = input.job_name {
            let name = name.trim().to_string();
            if name.is_empty() {
                return Err(EdgeError::InvalidInput(
                    "job name cannot be blank".to_string(),
                ));
            }
            job.job_name = name;
        }
        if let Some(site) = input.site_address_json {
            job.site_address_json = site;
        }
        if let Some(tax_zone) = input.tax_zone_override {
            job.tax_zone_override = Some(tax_zone);
        }
        if let Some(active) = input.is_active {
            job.is_active = active;
        }
        df_db::update_customer_job(self.pool(), &job).await?;
        Ok(df_db::get_customer_job(self.pool(), id).await?)
    }

    /// Delete a job (`POST /pos/customers/jobs/{id}/delete`). A job
    /// the AR ledger references still carries sub-ledger history
    /// and cannot be deleted — deactivate it instead. (Pricing
    /// rules may also reference a job; they are left untouched —
    /// deleting a job with live pricing rules leaves those rules
    /// pointing at a missing job, so prefer deactivation there too.)
    pub async fn delete_customer_job(&self, id: Uuid) -> Result<(), EdgeError> {
        let job = self.job_in_org(id).await?;
        if df_db::job_has_ar_entries(self.pool(), job.id).await? {
            return Err(EdgeError::InvalidInput(format!(
                "job {} has AR ledger entries — deactivate it instead of deleting it",
                job.job_code
            )));
        }
        df_db::delete_customer_job(self.pool(), id).await?;
        Ok(())
    }

    // --- month-end AR statement runs -------------------------------------

    /// Frozen statement rows for one customer, newest period first
    /// (`GET /ar/statements?customer_id=`). The rows carry the
    /// figures; the line detail comes from
    /// [`Edge::statement_preview`].
    pub async fn list_statements_for_customer(
        &self,
        customer_id: Uuid,
    ) -> Result<Vec<StatementRow>, EdgeError> {
        self.customer_in_org(customer_id).await?;
        Ok(df_db::list_statements_for_customer(self.pool(), customer_id).await?)
    }

    /// Rebuild a frozen [`Statement`] from its stored row plus the
    /// append-only ledger (the lines are stable — the ledger is
    /// never rewritten). 404 when the batch has not run for this
    /// account + period yet.
    pub async fn statement_preview(
        &self,
        customer_id: Uuid,
        period: &str,
    ) -> Result<Statement, EdgeError> {
        let customer = self.customer_in_org(customer_id).await?;
        let (start, end) = parse_statement_period(period)?;
        let row = df_db::get_statement(self.pool(), customer_id, start, end)
            .await?
            .ok_or_else(|| {
                EdgeError::NotFound(format!(
                    "no statement for customer {customer_id} in period {period} — run the batch first"
                ))
            })?;
        let currency = self.currency();
        let entries = df_db::list_ar_entries_for_customer(self.pool(), customer_id).await?;
        Ok(Statement {
            id: row.id,
            customer_id: row.customer_id,
            account_number: customer.account_number.clone(),
            currency,
            period_start: row.period_start,
            period_end: row.period_end,
            opening_balance: Money::new(row.opening_balance, currency),
            charges_total: Money::new(row.charges_total, currency),
            payments_total: Money::new(row.payments_total, currency),
            finance_charge_total: Money::new(row.finance_charge_total, currency),
            closing_balance: Money::new(row.closing_balance, currency),
            aging: aging_from_json(&row.aging_json, currency)?,
            lines: frozen_statement_lines(&entries, start, end, currency),
        })
    }

    /// Render a frozen statement to real Typst PDF bytes
    /// (`GET /ar/statements/pdf`). Returns the bytes, their SHA-256
    /// (also recorded on the frozen row), and the download file
    /// name. 404 when the batch has not run for the period yet;
    /// fails — never a fake PDF — when no Typst binary resolves.
    pub async fn statement_pdf(
        &self,
        customer_id: Uuid,
        period: &str,
    ) -> Result<(Vec<u8>, String, String), EdgeError> {
        let customer = self.customer_in_org(customer_id).await?;
        let statement = self.statement_preview(customer_id, period).await?;
        let org_name = df_db::get_organization(self.pool(), self.config().org_id)
            .await
            .map(|org| org.name)
            .unwrap_or_else(|_| self.config().store_name.clone());
        let store_name = df_db::get_store(self.pool(), self.config().store_id)
            .await
            .map(|store| store.name)
            .unwrap_or_else(|_| self.config().store_name.clone());
        let header =
            df_reports::header_for(&customer, &org_name, &store_name, statement.period_end);
        let pdf = df_reports::render_statement_pdf(&statement, &header, None)?;
        let sha256 = df_reports::statement_pdf_sha256(&pdf);
        df_db::set_statement_pdf_sha256(self.pool(), statement.id, &sha256).await?;
        let safe_account: String = customer
            .account_number
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        Ok((pdf, sha256, format!("{safe_account}-{period}.pdf")))
    }

    /// Run the month-end statement batch for a period
    /// (`POST /ar/statements/run`, `{"period": "YYYY-MM"}`).
    /// Reuses [`Edge::generate_statements`] — the `df-ar` batch:
    /// finance charges assessed idempotently at each account's own
    /// rate, one frozen statement per charge account, persisted in
    /// `statements`; re-running the same period returns the frozen
    /// statements and posts nothing new. Each statement is then
    /// rendered to a real Typst PDF and its hash recorded on the
    /// row; a render failure for one account is reported on that
    /// account's entry and does not stop the rest of the batch.
    pub async fn run_statement_batch(
        &self,
        period: &str,
    ) -> Result<StatementRunSummary, EdgeError> {
        let (start, end) = parse_statement_period(period)?;
        let statements = self.generate_statements(start, end).await?;
        let org_name = df_db::get_organization(self.pool(), self.config().org_id)
            .await
            .map(|org| org.name)
            .unwrap_or_else(|_| self.config().store_name.clone());
        let store_name = df_db::get_store(self.pool(), self.config().store_id)
            .await
            .map(|store| store.name)
            .unwrap_or_else(|_| self.config().store_name.clone());
        let mut entries = Vec::with_capacity(statements.len());
        for statement in &statements {
            let customer = df_db::get_customer(self.pool(), statement.customer_id).await?;
            let header =
                df_reports::header_for(&customer, &org_name, &store_name, statement.period_end);
            let (pdf_bytes, pdf_sha256, error) =
                match df_reports::render_statement_pdf(statement, &header, None) {
                    Ok(pdf) => {
                        let sha256 = df_reports::statement_pdf_sha256(&pdf);
                        let recorded =
                            df_db::set_statement_pdf_sha256(self.pool(), statement.id, &sha256)
                                .await;
                        match recorded {
                            Ok(()) => (Some(pdf.len()), Some(sha256), None),
                            Err(err) => (Some(pdf.len()), Some(sha256), Some(err.to_string())),
                        }
                    }
                    Err(err) => (None, None, Some(err.to_string())),
                };
            entries.push(StatementRunEntry {
                customer_id: statement.customer_id,
                account_number: statement.account_number.clone(),
                statement_id: statement.id,
                closing_balance: statement.closing_balance,
                pdf_bytes,
                pdf_sha256,
                error,
            });
        }
        Ok(StatementRunSummary {
            period: period.to_string(),
            period_start: start,
            period_end: end,
            statements: entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_account(n: &str) -> Customer {
        Customer {
            id: Uuid::now_v7(),
            org_id: Uuid::nil(),
            account_number: n.to_string(),
            customer_type: "retail".to_string(),
            company_name: None,
            first_name: None,
            last_name: None,
            email: None,
            phone: None,
            price_level_id: None,
            salesperson_id: None,
            tax_exempt_cert: None,
            tax_exempt_expires: None,
            charge_enabled: false,
            credit_limit: Decimal::ZERO,
            payment_terms: DEFAULT_PAYMENT_TERMS.to_string(),
            terms_days: None,
            finance_rate_pct_monthly: None,
            credit_hold: false,
            require_po_number: false,
            require_job_name: false,
            portal_enabled: false,
            address_line1: None,
            address_line2: None,
            city: None,
            province: None,
            postal_code: None,
            notes: None,
        }
    }

    #[test]
    fn next_account_number_starts_at_1001_and_skips_non_numeric() {
        assert_eq!(next_account_number(&[]), "C-1001");
        let existing = vec![
            with_account("C-1001"),
            with_account("C-1042"),
            with_account("C-A"),
            with_account("WALKIN"),
        ];
        assert_eq!(next_account_number(&existing), "C-1043");
    }
}
