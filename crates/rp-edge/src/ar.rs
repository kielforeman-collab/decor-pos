//! Contractor AR on the edge (Phase 3, v0.4; spec §5.4/§7).
//!
//! The Rust API Worker C's HTTP endpoints call — no HTTP here.
//! Checkout calls [`Edge::check_charge_credit`] (wired in
//! `edge.rs`); the month-end and collections flows are the `pub`
//! methods below.
//!
//! * [`Edge::post_ar_payment`] — take a payment on a charge
//!   account, allocated FIFO (oldest charge first).
//! * [`Edge::assess_finance_charges`] — monthly finance charges
//!   on overdue balances, idempotent per statement period.
//! * [`Edge::run_finance_charges`] / [`Edge::preview_finance_charges`]
//!   — the same assessment on demand under the store policy, plus
//!   the [`Edge::finance_charge_journal`] for a month.
//! * [`Edge::collections_queue`] — overdue accounts ranked by
//!   oldest bucket, then amount.
//! * [`Edge::generate_statements`] — the month-end batch: one
//!   frozen [`Statement`] per charge account, persisted in the
//!   `statements` table. Re-running a period returns the frozen
//!   statements and posts nothing new.
//!
//! All money is [`Money`] — never floats. Finance-charge
//! idempotency keys on the deterministic period UUID from
//! `rp-ar` ([`rp_ar::statement_period_key`]).
//!
//! Transaction note: a finance-charge assessment commits in its
//! own transaction *before* the statement that includes it is
//! computed, so the statement builder reads it from the pool. If
//! the statement insert then fails, a re-run finds the charge
//! already posted (same period key) and the statement missing,
//! and computes the correct statement — the batch is safe to
//! retry. Statements are frozen at generation: a finance charge
//! assessed after a statement was generated belongs to the next
//! period's opening balance, not to the frozen statement.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use rp_ar::{
    AgingSummary, ChargeAccount, CollectionsEntry, FinanceChargePolicy, FinanceChargePosted,
    Statement, StatementLine, account_from_row, allocate_payment, allocate_payment_to,
    collections_queue, finance_charge_amount, open_charges, overdue_balance_with_grace, period_for,
    statement_period_key,
};
use rp_db::DbError;
use rp_db::models::{ArAllocation, ArLedgerEntry, FinanceChargeSettings, StatementRow};
use rp_domain::{Currency, Money};
use rp_sync::{Outbox, OutboxEntry};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;

/// What [`Edge::post_ar_payment`] recorded: the payment ledger
/// entry plus the FIFO allocations it made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PostedArPayment {
    pub payment_entry_id: Uuid,
    pub customer_id: Uuid,
    pub amount: Money,
    pub method: String,
    /// (charge entry id, allocated amount), oldest charge first.
    pub allocations: Vec<(Uuid, Decimal)>,
    /// The customer's open balance after this payment posted.
    pub customer_open_balance: Money,
    /// The targeted invoice's open balance after posting, when the
    /// payment was applied to one specific invoice. `None` for the
    /// FIFO path (the payment may have touched several invoices).
    pub charge_open_balance: Option<Money>,
}

/// One still-open invoice (charge) for the Apply Payment screen:
/// the charge entry, the sale it came from, and what is still
/// owed. `transaction_id` is the sale's id when the charge came
/// from a checkout (`reference_type = 'transaction'`); the UI maps
/// it to the invoice number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenInvoiceCharge {
    pub charge_entry_id: Uuid,
    pub transaction_id: Option<Uuid>,
    pub job_id: Option<Uuid>,
    pub due_date: NaiveDate,
    pub created_at: DateTime<Utc>,
    pub open_amount: Money,
}

/// One row of a finance-charge preview: what an assessment run
/// *would* post for one charge account, or why it would skip it.
/// Pure read — previewing never writes to the ledger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FinanceChargePreview {
    pub customer_id: Uuid,
    pub account_number: String,
    pub overdue_balance: Money,
    pub rate_pct: Decimal,
    pub amount: Money,
    /// `None` when the run would post `amount`; otherwise the
    /// reason the account is skipped (already assessed, no overdue
    /// balance, below a minimum, no rate).
    pub skipped_reason: Option<String>,
}

/// One posted finance charge in the journal: the ledger entry plus
/// the account it belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FinanceChargeJournalEntry {
    pub entry_id: Uuid,
    pub customer_id: Uuid,
    pub account_number: String,
    pub amount: Money,
    pub assessed_on: NaiveDate,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
}

/// The result of a finance-charge run: what posted, in which
/// statement period, and how many accounts were skipped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FinanceChargeRunSummary {
    pub as_of: NaiveDate,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub posted: Vec<FinanceChargePosted>,
    pub skipped: usize,
}

impl Edge {
    /// Map a customer row to its charge-account view.
    fn charge_account_for(&self, customer: &rp_db::models::Customer) -> ChargeAccount {
        account_from_row(
            rp_ar::AccountRow {
                id: customer.id,
                org_id: customer.org_id,
                account_number: &customer.account_number,
                charge_enabled: customer.charge_enabled,
                credit_limit: customer.credit_limit,
                payment_terms: &customer.payment_terms,
                terms_days: customer.terms_days,
                finance_rate_pct_monthly: customer.finance_rate_pct_monthly,
                on_credit_hold: customer.credit_hold,
            },
            self.currency(),
        )
    }

    /// Open charges for a customer (oldest first), derived from the
    /// ledger + allocations.
    pub async fn open_charges_for(
        &self,
        customer_id: Uuid,
    ) -> Result<Vec<rp_ar::OpenCharge>, EdgeError> {
        let entries = rp_db::list_ar_entries_for_customer(self.pool(), customer_id).await?;
        let allocations = rp_db::list_allocations_for_customer(self.pool(), customer_id).await?;
        Ok(open_charges(
            &entries
                .iter()
                .map(rp_db::ledger_entry_to_domain)
                .collect::<Vec<_>>(),
            &allocations
                .iter()
                .map(rp_db::allocation_to_domain)
                .collect::<Vec<_>>(),
        ))
    }

    /// Open AR balance for a customer, derived from the ledger.
    pub async fn open_balance_for(&self, customer_id: Uuid) -> Result<Money, EdgeError> {
        let open = self.open_charges_for(customer_id).await?;
        let total = open
            .iter()
            .map(|c| c.open_amount)
            .fold(Decimal::ZERO, |acc, amount| acc + amount);
        Ok(Money::new(total, self.currency()))
    }

    /// Open invoices for a customer, oldest first, with the sale
    /// each charge came from. Backs the Apply Payment screen's
    /// invoice list (the oldest entry is the default target).
    pub async fn open_invoice_charges(
        &self,
        customer_id: Uuid,
    ) -> Result<Vec<OpenInvoiceCharge>, EdgeError> {
        let entries = rp_db::list_ar_entries_for_customer(self.pool(), customer_id).await?;
        let open = self.open_charges_for(customer_id).await?;
        let by_id: HashMap<Uuid, &rp_db::models::ArLedgerEntry> =
            entries.iter().map(|e| (e.id, e)).collect();
        Ok(open
            .iter()
            .map(|c| {
                let entry = by_id.get(&c.id);
                OpenInvoiceCharge {
                    charge_entry_id: c.id,
                    transaction_id: entry
                        .filter(|e| e.reference_type == "transaction")
                        .map(|e| e.reference_id),
                    job_id: c.job_id,
                    due_date: c.due_date,
                    created_at: c.created_at,
                    open_amount: Money::new(c.open_amount, self.currency()),
                }
            })
            .collect())
    }

    /// The checkout credit check (called from [`Edge::checkout`]
    /// before any authorization or write). Returns the due date for
    /// the new charge, or `None` when no charge is being made or no
    /// credit record has synced to this edge yet.
    ///
    /// A customer with no row on this edge (reference data not
    /// synced down) is **not** blocked — the edge keeps selling
    /// and HQ enforces credit on sync (see `rp-db` lib docs).
    /// A known account is enforced strictly: not charge-enabled,
    /// on credit hold, or at/over its credit limit all reject with
    /// [`EdgeError::CreditBlocked`] (HTTP 409).
    pub(crate) async fn check_charge_credit(
        &self,
        customer_id: Option<Uuid>,
        charge_total: Money,
    ) -> Result<Option<NaiveDate>, EdgeError> {
        if charge_total.is_zero() {
            return Ok(None);
        }
        let Some(customer_id) = customer_id else {
            return Ok(None);
        };
        let customer = match rp_db::get_customer(self.pool(), customer_id).await {
            Ok(customer) => customer,
            Err(DbError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let account = self.charge_account_for(&customer);
        let open = self.open_balance_for(customer_id).await?;
        account
            .check_charge(open, charge_total)
            .map_err(|e| EdgeError::CreditBlocked(e.to_string()))?;
        Ok(Some(account.due_date(Utc::now().date_naive())))
    }

    /// Take a payment on a charge account and allocate it FIFO
    /// (oldest charge first). The payment ledger entry (negative
    /// amount) and its `ar_allocations` rows are written in one
    /// local transaction, plus one sync-outbox entry for the
    /// payment. A payment larger than the open balance allocates
    /// only up to the balance; the remainder is an unallocated
    /// credit on the account. Returns the allocations made.
    pub async fn post_ar_payment(
        &self,
        customer_id: Uuid,
        amount: Money,
        method: &str,
    ) -> Result<PostedArPayment, EdgeError> {
        self.post_ar_payment_inner(customer_id, amount, method, None)
            .await
    }

    /// Take a payment on ONE open invoice (the Apply Payment
    /// flow's specific-invoice choice, and its oldest-invoice
    /// choice with the oldest charge's id). A partial payment is
    /// fine; a payment larger than that invoice's open balance is
    /// rejected — the Enterprise Payment Entry grid never lets a
    /// Payment cell exceed Remaining, and its proof blocks posting
    /// until the payment is fully distributed, so the applied
    /// amount must equal the entered amount.
    pub async fn post_ar_payment_to_invoice(
        &self,
        customer_id: Uuid,
        charge_entry_id: Uuid,
        amount: Money,
        method: &str,
    ) -> Result<PostedArPayment, EdgeError> {
        self.post_ar_payment_inner(customer_id, amount, method, Some(charge_entry_id))
            .await
    }

    async fn post_ar_payment_inner(
        &self,
        customer_id: Uuid,
        amount: Money,
        method: &str,
        charge_entry_id: Option<Uuid>,
    ) -> Result<PostedArPayment, EdgeError> {
        if amount.is_negative() || amount.is_zero() {
            return Err(EdgeError::InvalidInput(format!(
                "AR payment must be positive: {}",
                amount.amount()
            )));
        }
        if amount.currency() != self.currency() {
            return Err(EdgeError::InvalidInput(
                "AR payment must use the store currency".to_string(),
            ));
        }
        // A payment needs an account; unlike checkout there is no
        // sale to keep moving without one.
        rp_db::get_customer(self.pool(), customer_id).await?;
        let open = self.open_charges_for(customer_id).await?;
        let payment_id = Uuid::now_v7();
        let now = Utc::now();
        let allocations = match charge_entry_id {
            Some(target) => {
                let Some(charge) = open.iter().find(|c| c.id == target) else {
                    return Err(EdgeError::InvalidInput(format!(
                        "invoice {target} is not an open charge for this customer"
                    )));
                };
                if amount.amount() > charge.open_amount {
                    return Err(EdgeError::InvalidInput(format!(
                        "payment {} exceeds the open balance {} of invoice {target}",
                        amount.amount(),
                        charge.open_amount
                    )));
                }
                allocate_payment_to(&open, payment_id, target, amount.amount())
            }
            None => allocate_payment(&open, payment_id, amount.amount()),
        };
        let mut db_tx = self.pool().begin().await.map_err(DbError::Sqlx)?;
        rp_db::insert_ar_entry_exec(
            &mut *db_tx,
            &ArLedgerEntry {
                id: payment_id,
                org_id: self.config().org_id,
                store_id: self.config().store_id,
                customer_id,
                job_id: None,
                entry_type: "payment".to_string(),
                reference_type: "payment".to_string(),
                reference_id: payment_id,
                amount: -amount.amount(),
                due_date: None,
                statement_id: None,
                created_at: now,
            },
        )
        .await?;
        for alloc in &allocations {
            rp_db::insert_ar_allocation(
                &mut *db_tx,
                &ArAllocation {
                    id: Uuid::now_v7(),
                    payment_entry_id: alloc.payment_entry_id,
                    charge_entry_id: alloc.charge_entry_id,
                    allocated_amount: alloc.allocated_amount,
                    created_at: now,
                },
            )
            .await?;
        }
        Outbox::enqueue_exec(
            &mut *db_tx,
            &OutboxEntry::new(
                self.config().store_id,
                "ar_ledger",
                payment_id,
                serde_json::json!({
                    "customer_id": customer_id.to_string(),
                    "amount": (-amount.amount()).to_string(),
                    "entry_type": "payment",
                    "method": method,
                    "reference_type": "payment",
                    "reference_id": payment_id.to_string(),
                    "due_date": null,
                    "job_id": null,
                    "created_at": now.to_rfc3339(),
                    "allocations": allocations.iter().map(|a| serde_json::json!({
                        "charge_entry_id": a.charge_entry_id.to_string(),
                        "allocated_amount": a.allocated_amount.to_string(),
                    })).collect::<Vec<_>>(),
                }),
            ),
        )
        .await?;
        db_tx.commit().await.map_err(DbError::Sqlx)?;
        // After-balances, for the proof confirmation: the
        // customer's open balance and, for a targeted payment, the
        // invoice's remaining balance.
        let customer_open_balance = self.open_balance_for(customer_id).await?;
        let charge_open_balance = match charge_entry_id {
            Some(target) => self
                .open_charges_for(customer_id)
                .await?
                .into_iter()
                .find(|c| c.id == target)
                .map(|c| Money::new(c.open_amount, self.currency())),
            None => None,
        };
        Ok(PostedArPayment {
            payment_entry_id: payment_id,
            customer_id,
            amount,
            method: method.to_string(),
            allocations: allocations
                .iter()
                .map(|a| (a.charge_entry_id, a.allocated_amount))
                .collect(),
            customer_open_balance,
            charge_open_balance,
        })
    }

    /// Assess one customer's finance charge for the statement
    /// period containing `as_of`. Commits in its own transaction.
    /// Returns the posted entry, or `None` when nothing was posted
    /// (no overdue balance, zero rate, or this period already
    /// assessed — the existing `finance_charge` entry is found by
    /// its deterministic reference id).
    async fn assess_finance_charge_for_customer(
        &self,
        customer: &rp_db::models::Customer,
        account: &ChargeAccount,
        as_of: NaiveDate,
        default_rate_pct: Decimal,
    ) -> Result<Option<FinanceChargePosted>, EdgeError> {
        // The statement batch calls this with a zero default rate:
        // accounts with no own rate get no charge from the batch
        // itself (see `generate_statement_for`).
        let policy = FinanceChargePolicy {
            default_rate_pct,
            ..FinanceChargePolicy::default()
        };
        self.assess_finance_charge_for_customer_with_policy(customer, account, as_of, &policy)
            .await
    }

    /// The same assessment under a store policy: the account's own
    /// rate wins, else the policy default; grace days push the
    /// overdue line out and the policy minimums skip small
    /// balances / charges. Commits in its own transaction.
    async fn assess_finance_charge_for_customer_with_policy(
        &self,
        customer: &rp_db::models::Customer,
        account: &ChargeAccount,
        as_of: NaiveDate,
        policy: &FinanceChargePolicy,
    ) -> Result<Option<FinanceChargePosted>, EdgeError> {
        let rate = account
            .finance_rate_pct_monthly
            .unwrap_or(policy.default_rate_pct);
        if rate <= Decimal::ZERO {
            return Ok(None);
        }
        let (period_start, period_end) = period_for(as_of);
        let period_key = statement_period_key(customer.id, period_start);
        if rp_db::find_ar_entry_by_reference(
            self.pool(),
            customer.id,
            "finance_charge",
            "statement_run",
            period_key,
        )
        .await?
        .is_some()
        {
            return Ok(None);
        }
        let open = self.open_charges_for(customer.id).await?;
        let overdue = overdue_balance_with_grace(&open, as_of, policy.grace_days, self.currency());
        if overdue.is_zero() {
            return Ok(None);
        }
        let amount = match finance_charge_amount(overdue, rate, policy) {
            Some(amount) => amount,
            None => return Ok(None),
        };
        let entry_id = Uuid::now_v7();
        // The charge is dated the assessment date (`as_of`), not
        // the wall-clock run time: it accrues over the period, so a
        // month-end run executed a few days late still books the
        // charge inside its statement period (and the statement
        // identity holds). The outbox entry keeps the real run
        // time — that is sync metadata, not accounting.
        let assessed_at = as_of
            .and_hms_opt(0, 0, 0)
            .expect("midnight of a valid date")
            .and_utc();
        let mut db_tx = self.pool().begin().await.map_err(DbError::Sqlx)?;
        rp_db::insert_ar_entry_exec(
            &mut *db_tx,
            &ArLedgerEntry {
                id: entry_id,
                org_id: self.config().org_id,
                store_id: self.config().store_id,
                customer_id: customer.id,
                job_id: None,
                entry_type: "finance_charge".to_string(),
                reference_type: "statement_run".to_string(),
                reference_id: period_key,
                amount: amount.amount(),
                due_date: Some(as_of),
                statement_id: None,
                created_at: assessed_at,
            },
        )
        .await?;
        Outbox::enqueue_exec(
            &mut *db_tx,
            &OutboxEntry::new(
                self.config().store_id,
                "ar_ledger",
                entry_id,
                serde_json::json!({
                    "customer_id": customer.id.to_string(),
                    "amount": amount.amount().to_string(),
                    "entry_type": "finance_charge",
                    "reference_type": "statement_run",
                    "reference_id": period_key.to_string(),
                    "due_date": as_of.to_string(),
                    "job_id": null,
                    "created_at": assessed_at.to_rfc3339(),
                }),
            ),
        )
        .await?;
        db_tx.commit().await.map_err(DbError::Sqlx)?;
        Ok(Some(FinanceChargePosted {
            customer_id: customer.id,
            entry_id,
            period_start,
            period_end,
            overdue_balance: overdue,
            rate_pct: rate,
            amount,
        }))
    }

    /// Assess monthly finance charges for every charge account, as
    /// of `as_of`. Only overdue balances (31+ days past due) are
    /// charged, at each account's own rate when set, else
    /// `monthly_rate_pct`. Idempotent per statement period: the
    /// period is the calendar month of `as_of`, and re-running the
    /// same month posts nothing. Returns the charges actually
    /// posted.
    pub async fn assess_finance_charges(
        &self,
        as_of: NaiveDate,
        monthly_rate_pct: Decimal,
    ) -> Result<Vec<FinanceChargePosted>, EdgeError> {
        let policy = FinanceChargePolicy {
            default_rate_pct: monthly_rate_pct,
            ..FinanceChargePolicy::default()
        };
        Ok(self.run_finance_charges(as_of, &policy).await?.posted)
    }

    /// The store's saved finance-charge settings, or a blank row
    /// (all `None` = built-in defaults) when nothing is saved yet.
    pub async fn finance_charge_settings(&self) -> Result<FinanceChargeSettings, EdgeError> {
        Ok(
            rp_db::get_finance_charge_settings(self.pool(), self.config().store_id)
                .await?
                .unwrap_or_else(|| FinanceChargeSettings::blank(self.config().store_id)),
        )
    }

    /// The effective finance-charge policy: saved store settings
    /// with the built-in defaults filling every unset field. An
    /// explicit `rate_override` replaces the resolved default rate
    /// only — grace days and minimums still come from the store.
    /// Stored values are clamped, never trusted blindly: a negative
    /// grace or minimum saved by another writer behaves as 0.
    pub async fn finance_charge_policy(
        &self,
        rate_override: Option<Decimal>,
    ) -> Result<FinanceChargePolicy, EdgeError> {
        let settings = self.finance_charge_settings().await?;
        let mut policy = FinanceChargePolicy::default();
        if let Some(rate) = settings.default_rate_pct_monthly {
            policy.default_rate_pct = rate;
        }
        if let Some(grace) = settings.grace_days {
            policy.grace_days = grace.max(0) as u32;
        }
        if let Some(min) = settings.min_balance {
            policy.min_balance = min.max(Decimal::ZERO);
        }
        if let Some(min) = settings.min_assessment {
            policy.min_assessment = min.max(Decimal::ZERO);
        }
        if let Some(rate) = rate_override {
            policy.default_rate_pct = rate;
        }
        Ok(policy)
    }

    /// Assess monthly finance charges for every charge account
    /// under a store policy, as of `as_of`. Same idempotency as
    /// [`Edge::assess_finance_charges`]: the period is the calendar
    /// month of `as_of`, and re-running the same month posts
    /// nothing. Returns the run summary: what posted, in which
    /// statement period, and how many accounts were skipped.
    pub async fn run_finance_charges(
        &self,
        as_of: NaiveDate,
        policy: &FinanceChargePolicy,
    ) -> Result<FinanceChargeRunSummary, EdgeError> {
        let (period_start, period_end) = period_for(as_of);
        let customers = rp_db::list_charge_customers(self.pool(), self.config().org_id).await?;
        let mut posted = Vec::new();
        let mut skipped = 0usize;
        for customer in &customers {
            let account = self.charge_account_for(customer);
            match self
                .assess_finance_charge_for_customer_with_policy(customer, &account, as_of, policy)
                .await?
            {
                Some(entry) => posted.push(entry),
                None => skipped += 1,
            }
        }
        Ok(FinanceChargeRunSummary {
            as_of,
            period_start,
            period_end,
            posted,
            skipped,
        })
    }

    /// Dry-run an assessment: per-account overdue balance, rate,
    /// would-be charge, and the reason nothing would post when the
    /// account is skipped. Reads only — previewing never writes
    /// to the ledger.
    pub async fn preview_finance_charges(
        &self,
        as_of: NaiveDate,
        policy: &FinanceChargePolicy,
    ) -> Result<Vec<FinanceChargePreview>, EdgeError> {
        let (period_start, _period_end) = period_for(as_of);
        let customers = rp_db::list_charge_customers(self.pool(), self.config().org_id).await?;
        let mut preview = Vec::with_capacity(customers.len());
        for customer in &customers {
            let account = self.charge_account_for(customer);
            let rate = account
                .finance_rate_pct_monthly
                .unwrap_or(policy.default_rate_pct);
            let mut row = FinanceChargePreview {
                customer_id: customer.id,
                account_number: customer.account_number.clone(),
                overdue_balance: Money::zero(self.currency()),
                rate_pct: rate,
                amount: Money::zero(self.currency()),
                skipped_reason: None,
            };
            if rate <= Decimal::ZERO {
                row.skipped_reason =
                    Some("no finance rate (account rate and store default are both 0)".to_string());
                preview.push(row);
                continue;
            }
            let period_key = statement_period_key(customer.id, period_start);
            if rp_db::find_ar_entry_by_reference(
                self.pool(),
                customer.id,
                "finance_charge",
                "statement_run",
                period_key,
            )
            .await?
            .is_some()
            {
                row.skipped_reason = Some("already assessed for this period".to_string());
                preview.push(row);
                continue;
            }
            let open = self.open_charges_for(customer.id).await?;
            let overdue =
                overdue_balance_with_grace(&open, as_of, policy.grace_days, self.currency());
            row.overdue_balance = overdue;
            if overdue.is_zero() {
                row.skipped_reason = Some("no overdue balance".to_string());
                preview.push(row);
                continue;
            }
            if overdue.amount() < policy.min_balance {
                row.skipped_reason = Some("overdue balance below minimum balance".to_string());
                preview.push(row);
                continue;
            }
            match finance_charge_amount(overdue, rate, policy) {
                Some(amount) => row.amount = amount,
                None => {
                    row.skipped_reason = Some("charge below minimum assessment".to_string());
                }
            }
            preview.push(row);
        }
        Ok(preview)
    }

    /// The finance-charge journal for `[period_start, period_end]`:
    /// every `finance_charge` ledger entry posted in the month,
    /// with the account it belongs to. The entry's own
    /// `created_at` (the assessment date) decides the month.
    pub async fn finance_charge_journal(
        &self,
        period_start: NaiveDate,
        period_end: NaiveDate,
    ) -> Result<Vec<FinanceChargeJournalEntry>, EdgeError> {
        let from = period_start
            .and_hms_opt(0, 0, 0)
            .expect("midnight of a valid date")
            .and_utc();
        let to = (period_end + chrono::Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .expect("midnight of a valid date")
            .and_utc();
        let entries =
            rp_db::list_finance_charge_entries(self.pool(), self.config().store_id, from, to)
                .await?;
        let mut journal = Vec::with_capacity(entries.len());
        for entry in &entries {
            let account_number = rp_db::get_customer(self.pool(), entry.customer_id)
                .await
                .map(|c| c.account_number)
                .unwrap_or_else(|_| entry.customer_id.to_string());
            let (entry_period_start, entry_period_end) = period_for(entry.created_at.date_naive());
            journal.push(FinanceChargeJournalEntry {
                entry_id: entry.id,
                customer_id: entry.customer_id,
                account_number,
                amount: Money::new(entry.amount, self.currency()),
                assessed_on: entry.created_at.date_naive(),
                period_start: entry_period_start,
                period_end: entry_period_end,
            });
        }
        Ok(journal)
    }

    /// The collections queue as of `as_of`: overdue charge
    /// accounts ranked by oldest bucket then amount, with the
    /// suggested next action per account.
    pub async fn collections_queue(
        &self,
        as_of: NaiveDate,
    ) -> Result<Vec<CollectionsEntry>, EdgeError> {
        let customers = rp_db::list_charge_customers(self.pool(), self.config().org_id).await?;
        let mut accounts = Vec::with_capacity(customers.len());
        for customer in &customers {
            let open = self.open_charges_for(customer.id).await?;
            accounts.push((customer.id, customer.account_number.clone(), open));
        }
        Ok(collections_queue(&accounts, as_of, self.currency()))
    }

    /// Generate the month-end statement batch for
    /// `[period_start, period_end]` (inclusive dates). One frozen
    /// [`Statement`] per charge account, computed from the
    /// `ar_ledger` and persisted in `statements`.
    ///
    /// * The finance charge for the period is assessed first
    ///   (idempotent — see [`Edge::assess_finance_charges`]), so it
    ///   lands in `finance_charge_total`. Accounts with no
    ///   `finance_rate_pct_monthly` set get no finance charge from
    ///   the batch itself (their rate is unset); a later
    ///   [`Edge::assess_finance_charges`] run with an explicit rate
    ///   still posts for the period.
    /// * `payments_total` counts payments **and credit memos** in
    ///   the period, as a positive magnitude.
    /// * Re-running the same period returns the frozen statements
    ///   and posts nothing: balances do not change and finance
    ///   charges are not double-posted.
    pub async fn generate_statements(
        &self,
        period_start: NaiveDate,
        period_end: NaiveDate,
    ) -> Result<Vec<Statement>, EdgeError> {
        if period_end < period_start {
            return Err(EdgeError::InvalidInput(format!(
                "statement period end {period_end} is before start {period_start}"
            )));
        }
        let customers = rp_db::list_charge_customers(self.pool(), self.config().org_id).await?;
        let mut statements = Vec::with_capacity(customers.len());
        for customer in &customers {
            statements.push(
                self.generate_statement_for(customer, period_start, period_end)
                    .await?,
            );
        }
        Ok(statements)
    }

    /// One account's statement for a period: return the frozen row
    /// when the batch already ran, else assess the finance charge,
    /// compute from the ledger and persist.
    async fn generate_statement_for(
        &self,
        customer: &rp_db::models::Customer,
        period_start: NaiveDate,
        period_end: NaiveDate,
    ) -> Result<Statement, EdgeError> {
        if let Some(row) =
            rp_db::get_statement(self.pool(), customer.id, period_start, period_end).await?
        {
            return self.statement_from_row(customer, &row).await;
        }
        let account = self.charge_account_for(customer);
        // The batch assesses at each account's own rate only
        // (default rate 0 = no charge when the account sets none).
        self.assess_finance_charge_for_customer(customer, &account, period_end, Decimal::ZERO)
            .await?;
        let entries = rp_db::list_ar_entries_for_customer(self.pool(), customer.id).await?;
        let allocations = rp_db::list_allocations_for_customer(self.pool(), customer.id).await?;
        let statement =
            self.build_statement(customer, &entries, &allocations, period_start, period_end);
        rp_db::insert_statement(self.pool(), &statement_row_from(&statement)).await?;
        Ok(statement)
    }

    /// Rebuild a [`Statement`] from a frozen row plus the ledger
    /// (the ledger is append-only, so the lines are stable).
    async fn statement_from_row(
        &self,
        customer: &rp_db::models::Customer,
        row: &StatementRow,
    ) -> Result<Statement, EdgeError> {
        let entries = rp_db::list_ar_entries_for_customer(self.pool(), customer.id).await?;
        let currency = self.currency();
        let aging = aging_from_json(&row.aging_json, currency)?;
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
            aging,
            lines: statement_lines(&entries, row.period_start, row.period_end, currency),
        })
    }

    /// Compute a statement from ledger entries + allocations (the
    /// finance charge for the period must already be posted).
    fn build_statement(
        &self,
        customer: &rp_db::models::Customer,
        entries: &[ArLedgerEntry],
        allocations: &[ArAllocation],
        period_start: NaiveDate,
        period_end: NaiveDate,
    ) -> Statement {
        let currency = self.currency();
        let zero = Money::zero(currency);
        let mut opening = zero;
        let mut charges = zero;
        let mut payments = zero;
        let mut finance = zero;
        for entry in entries {
            let day = entry.created_at.date_naive();
            let amount = Money::new(entry.amount, currency);
            if day < period_start {
                opening = opening.checked_add(amount).unwrap_or(opening);
            } else if day <= period_end {
                match entry.entry_type.as_str() {
                    "charge" => charges = charges.checked_add(amount).unwrap_or(charges),
                    // Stored negative; totals are magnitudes.
                    "payment" | "credit_memo" => {
                        payments = payments.checked_sub(amount).unwrap_or(payments);
                    }
                    "finance_charge" => {
                        finance = finance.checked_add(amount).unwrap_or(finance);
                    }
                    _ => {}
                }
            }
        }
        let closing = opening
            .checked_add(charges)
            .and_then(|v| v.checked_sub(payments))
            .and_then(|v| v.checked_add(finance))
            .unwrap_or(opening);
        // Aging as of the period end, from the open charges (after
        // the finance charge was posted, so the charge itself, due
        // at period end, sits in the current bucket).
        let domain_entries: Vec<rp_ar::LedgerEntry> =
            entries.iter().map(rp_db::ledger_entry_to_domain).collect();
        let domain_allocations: Vec<rp_ar::Allocation> = allocations
            .iter()
            .map(rp_db::allocation_to_domain)
            .collect();
        let open = open_charges(&domain_entries, &domain_allocations);
        let aging = AgingSummary::from_open(&open, period_end, currency);
        Statement {
            id: Uuid::now_v7(),
            customer_id: customer.id,
            account_number: customer.account_number.clone(),
            currency,
            period_start,
            period_end,
            opening_balance: opening,
            charges_total: charges,
            payments_total: payments,
            finance_charge_total: finance,
            closing_balance: closing,
            aging,
            lines: statement_lines(entries, period_start, period_end, currency),
        }
    }
}

/// Statement lines: ledger entries dated inside the period, oldest
/// first, with the ledger's signed amounts.
fn statement_lines(
    entries: &[ArLedgerEntry],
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

/// Rebuild the aging summary from a stored `aging_json` value
/// (`{"current": "…", "31-60": "…", …}` with decimal strings).
fn aging_from_json(
    value: &serde_json::Value,
    currency: Currency,
) -> Result<AgingSummary, EdgeError> {
    fn bucket(
        value: &serde_json::Value,
        key: &str,
        currency: Currency,
    ) -> Result<Money, EdgeError> {
        let text = value.get(key).and_then(|v| v.as_str()).ok_or_else(|| {
            EdgeError::InvalidInput(format!("statement aging_json is missing bucket {key}"))
        })?;
        Money::from_str_amount(text, currency).map_err(EdgeError::Domain)
    }
    Ok(AgingSummary {
        current: bucket(value, "current", currency)?,
        days_31_60: bucket(value, "31-60", currency)?,
        days_61_90: bucket(value, "61-90", currency)?,
        days_91_120: bucket(value, "91-120", currency)?,
        over_120: bucket(value, "120+", currency)?,
    })
}

/// Serialize an aging summary for the `statements.aging_json`
/// column (decimal strings, same keys `aging_from_json` reads).
fn aging_to_json(aging: &AgingSummary) -> serde_json::Value {
    serde_json::json!({
        "current": aging.current.amount().to_string(),
        "31-60": aging.days_31_60.amount().to_string(),
        "61-90": aging.days_61_90.amount().to_string(),
        "91-120": aging.days_91_120.amount().to_string(),
        "120+": aging.over_120.amount().to_string(),
    })
}

/// Map a [`Statement`] to its persistable row.
fn statement_row_from(statement: &Statement) -> StatementRow {
    StatementRow {
        id: statement.id,
        customer_id: statement.customer_id,
        period_start: statement.period_start,
        period_end: statement.period_end,
        opening_balance: statement.opening_balance.amount(),
        charges_total: statement.charges_total.amount(),
        payments_total: statement.payments_total.amount(),
        finance_charge_total: statement.finance_charge_total.amount(),
        closing_balance: statement.closing_balance.amount(),
        aging_json: aging_to_json(&statement.aging),
        pdf_sha256: None,
        created_at: Utc::now(),
    }
}
