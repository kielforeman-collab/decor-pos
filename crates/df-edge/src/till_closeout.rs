//! Real till close-out (idea #4, Dec 2, 2026; migration
//! `0028_till_closeout`).
//!
//! The old Decor Enterprise app closed the day with a float count,
//! a cash-out, payouts from the till, a petty-cash ledger and a
//! bank deposit report (`frmDailyTillFloatCount`,
//! `frmDailyTillCashOut`, `frmPayOut`,
//! `FrmMiscellaneousPayoutCodes`, `FrmReportingPettyCash`,
//! `FrmReportingDailyBankDeposit`). Decor-pos had only the till
//! open/close + Z-report: the close totalled denominations in a
//! demo mockup and closed nothing. This module is the wiring half
//! over the `df-db::till_closeout` repositories:
//!
//! * [`Edge::list_payout_codes`] / [`Edge::create_payout_code`] /
//!   [`Edge::set_payout_code_active`] — the payout-code directory.
//!   The first list for a store seeds the six standard codes
//!   (postage, supplies, bank charges, fuel, cash refund,
//!   miscellaneous); a store with codes already keeps its own.
//! * [`Edge::record_payout`] / [`Edge::list_till_payouts`] — cash
//!   payouts from an open till. A payout never exceeds the cash
//!   actually in the drawer (opening float + cash sales + cash
//!   returns + petty-cash ins, less payouts + petty-cash outs so
//!   far).
//! * [`Edge::record_petty_cash`] / [`Edge::list_petty_cash`] — the
//!   petty-cash ledger. `in` tops the float up from the safe, `out`
//!   is a small cash spend; an `out` never exceeds the cash in the
//!   drawer either.
//! * [`Edge::close_till_detailed`] — the full close-out (see
//!   `edge/tills.rs`, which owns the till open/close): float count
//!   by denomination, payouts + petty cash netted into the
//!   expected cash, retained float for tomorrow, and the bank
//!   deposit. Every close writes a `till_closeouts` row.
//! * [`Edge::bank_deposit_report`] — the deposit report for a
//!   closed till: what goes to the bank, broken down by
//!   denomination, payout code, and petty-cash line.
//!
//! All money is `Money` (scale 4) — never floats. Denominations
//! are Canadian bills and coins.

use std::collections::HashMap;
use std::str::FromStr;

use chrono::Utc;
use df_db::{PayoutCode, PettyCashEntry, TillCloseout, TillPayout, TillSession};
use df_domain::{Currency, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;
use crate::types::ZReport;

/// Canadian till denominations, largest first: bills $100–$5,
/// coins $2–$0.05.
pub const CAD_DENOMINATIONS: [&str; 10] = [
    "100", "50", "20", "10", "5", "2", "1", "0.25", "0.10", "0.05",
];

/// The six standard payout codes, seeded on first use for a store
/// that has none yet.
pub const DEFAULT_PAYOUT_CODES: [(&str, &str); 6] = [
    ("POSTAGE", "Postage & courier"),
    ("SUPPLIES", "Store supplies"),
    ("BANK", "Bank charges & fees"),
    ("FUEL", "Delivery fuel"),
    ("REFUND", "Cash refund (non-sale)"),
    ("MISC", "Miscellaneous"),
];

/// One denomination line of a float count: how many of one bill
/// or coin were counted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DenominationCount {
    pub denomination: Decimal,
    pub count: u32,
}

/// The cash-tender totals for one till, shared by the Z-report,
/// the cash-on-hand check, and the close-out view so the three can
/// never disagree.
#[derive(Debug, Clone, PartialEq)]
pub struct TillTenderTotals {
    pub sale_count: u32,
    pub gross_sales: Money,
    pub tax_total: Money,
    pub cash_sales: Money,
    pub card_sales: Money,
    pub charge_sales: Money,
    pub return_count: u32,
    pub return_total: Money,
    /// Signed cash payments on completed return transactions
    /// (negative for a cash refund).
    pub cash_returns: Money,
}

/// Sum one till's completed transactions into tender totals.
/// Cash returns are counted separately from cash sales so the
/// expected cash nets a cash refund out of the drawer.
pub(crate) async fn till_tender_totals(
    pool: &df_db::AnyPool,
    till_id: Uuid,
    currency: Currency,
) -> Result<TillTenderTotals, EdgeError> {
    let zero = Money::zero(currency);
    let mut totals = TillTenderTotals {
        sale_count: 0,
        gross_sales: zero,
        tax_total: zero,
        cash_sales: zero,
        card_sales: zero,
        charge_sales: zero,
        return_count: 0,
        return_total: zero,
        cash_returns: zero,
    };
    let transactions = df_db::list_transactions_for_till(pool, till_id).await?;
    for tx in &transactions {
        if tx.status != "completed" {
            continue;
        }
        match tx.doc_type.as_str() {
            "sale" => {
                totals.sale_count += 1;
                totals.gross_sales = totals
                    .gross_sales
                    .checked_add(Money::new(tx.grand_total, currency))?;
                totals.tax_total = totals
                    .tax_total
                    .checked_add(Money::new(tx.tax_total, currency))?;
                for payment in df_db::list_payments_for_transaction(pool, tx.id).await? {
                    let amount = Money::new(payment.amount, currency);
                    match payment.tender.as_str() {
                        "cash" => totals.cash_sales = totals.cash_sales.checked_add(amount)?,
                        // Generic card + every branded card kind.
                        "card" | "visa" | "mastercard" | "amex" | "debit" => {
                            totals.card_sales = totals.card_sales.checked_add(amount)?
                        }
                        "charge_account" => {
                            totals.charge_sales = totals.charge_sales.checked_add(amount)?
                        }
                        _ => {}
                    }
                }
            }
            "return" => {
                totals.return_count += 1;
                totals.return_total = totals
                    .return_total
                    .checked_add(Money::new(tx.grand_total, currency))?;
                for payment in df_db::list_payments_for_transaction(pool, tx.id).await? {
                    if payment.tender == "cash" {
                        totals.cash_returns = totals
                            .cash_returns
                            .checked_add(Money::new(payment.amount, currency))?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(totals)
}

/// Validate a denomination breakdown and total it. Every
/// denomination must be a Canadian till denomination, no
/// denomination may repeat, and counts are capped so a typo
/// cannot overflow the total.
pub fn denominations_total(
    counts: &[DenominationCount],
    currency: Currency,
) -> Result<Money, EdgeError> {
    let allowed: Vec<Decimal> = CAD_DENOMINATIONS
        .iter()
        .map(|d| Decimal::from_str(d).expect("CAD denomination literal is a valid decimal"))
        .collect();
    let mut seen: Vec<Decimal> = Vec::new();
    let mut total = Money::zero(currency);
    for line in counts {
        if !allowed.contains(&line.denomination) {
            return Err(EdgeError::InvalidInput(format!(
                "{} is not a Canadian till denomination",
                line.denomination
            )));
        }
        if seen.contains(&line.denomination) {
            return Err(EdgeError::InvalidInput(format!(
                "denomination {} counted twice",
                line.denomination
            )));
        }
        seen.push(line.denomination);
        if line.count > 10_000 {
            return Err(EdgeError::InvalidInput(format!(
                "denomination {} count {} is implausible",
                line.denomination, line.count
            )));
        }
        let line_total = Money::new(line.denomination * Decimal::from(line.count), currency);
        total = total.checked_add(line_total)?;
    }
    Ok(total)
}

fn money_add(a: Money, b: Money) -> Result<Money, EdgeError> {
    Ok(a.checked_add(b)?)
}

fn money_sub(a: Money, b: Money) -> Result<Money, EdgeError> {
    Ok(a.checked_sub(b)?)
}

/// Sum a list of `Decimal` amounts into `Money`.
fn sum_decimals(amounts: impl Iterator<Item = Decimal>, currency: Currency) -> Money {
    amounts.fold(Money::zero(currency), |acc, amount| {
        // Decimal addition of exact money strings cannot fail; a
        // failure here would mean the stored data is corrupt.
        acc.checked_add(Money::new(amount, currency))
            .expect("stored money amounts sum without overflow")
    })
}

fn payout_total(payouts: &[TillPayout], currency: Currency) -> Money {
    sum_decimals(payouts.iter().map(|p| p.amount), currency)
}

fn petty_totals(entries: &[PettyCashEntry], currency: Currency) -> (Money, Money) {
    (
        sum_decimals(
            entries.iter().filter(|e| e.kind == "in").map(|e| e.amount),
            currency,
        ),
        sum_decimals(
            entries.iter().filter(|e| e.kind == "out").map(|e| e.amount),
            currency,
        ),
    )
}

/// Expected cash in the drawer right now: opening float + cash
/// sales + cash returns (signed) + petty-cash ins, less payouts
/// and petty-cash outs.
async fn expected_cash_on_hand(
    pool: &df_db::AnyPool,
    till: &TillSession,
    currency: Currency,
) -> Result<Money, EdgeError> {
    let totals = till_tender_totals(pool, till.id, currency).await?;
    let payouts = df_db::list_till_payouts(pool, till.id).await?;
    let petty = df_db::list_petty_cash_entries(pool, till.id).await?;
    let (petty_in, petty_out) = petty_totals(&petty, currency);
    let mut expected = Money::new(till.opening_float, currency);
    expected = money_add(expected, totals.cash_sales)?;
    expected = money_add(expected, totals.cash_returns)?;
    expected = money_add(expected, petty_in)?;
    expected = money_sub(expected, payout_total(&payouts, currency))?;
    expected = money_sub(expected, petty_out)?;
    Ok(expected)
}

/// One payout with its code label attached, for the close-out
/// screen and the deposit report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TillPayoutView {
    #[serde(flatten)]
    pub payout: TillPayout,
    pub code: String,
    pub code_description: String,
}

/// The full close-out view for one till: the Z-report figures
/// (flattened, so the existing close response shape is unchanged)
/// plus the closeout row, the denomination breakdown, and the
/// payouts + petty-cash lines behind the totals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TillCloseoutView {
    #[serde(flatten)]
    pub z: ZReport,
    pub id: Uuid,
    pub denominations: Vec<DenominationCount>,
    pub notes: Option<String>,
    pub payouts: Vec<TillPayoutView>,
    pub petty_cash: Vec<PettyCashEntry>,
}

/// The bank deposit report for a closed till: what goes to the
/// bank, and how it is made up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BankDepositReport {
    pub till_id: Uuid,
    pub opened_at: chrono::DateTime<Utc>,
    pub closed_at: chrono::DateTime<Utc>,
    pub opening_float: Money,
    pub cash_sales: Money,
    pub cash_returns: Money,
    pub total_payouts: Money,
    pub payouts_by_code: Vec<PayoutCodeTotal>,
    pub total_petty_cash_in: Money,
    pub total_petty_cash_out: Money,
    pub expected_cash: Money,
    pub counted_cash: Money,
    pub over_short: Money,
    pub retained_float: Money,
    pub bank_deposit: Money,
    pub denominations: Vec<DenominationCount>,
}

/// One payout-code subtotal on the deposit report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PayoutCodeTotal {
    pub code: String,
    pub description: String,
    pub count: u32,
    pub total: Money,
}

/// Input to [`Edge::close_till_detailed`]. `denominations` is the
/// float count; when given, its total must equal `counted_cash`.
/// `retained_float` is tomorrow's float kept in the drawer and
/// defaults to the opening float (capped at the counted cash).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloseoutInput {
    pub counted_cash: Money,
    #[serde(default)]
    pub denominations: Vec<DenominationCount>,
    #[serde(default)]
    pub retained_float: Option<Money>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl Edge {
    // --- payout codes -------------------------------------------------------

    /// Seed the six standard payout codes for this store when it
    /// has none yet, then return the store's codes. A store with
    /// codes already keeps its own — seeding never overwrites.
    pub async fn ensure_default_payout_codes(&self) -> Result<Vec<PayoutCode>, EdgeError> {
        let existing = df_db::list_payout_codes(self.pool(), self.config().store_id, true).await?;
        if !existing.is_empty() {
            return Ok(existing);
        }
        let now = Utc::now();
        for (code, description) in DEFAULT_PAYOUT_CODES {
            let row = PayoutCode {
                id: Uuid::now_v7(),
                org_id: self.config().org_id,
                store_id: self.config().store_id,
                code: code.to_string(),
                description: description.to_string(),
                is_active: true,
                created_at: now,
            };
            df_db::insert_payout_code(self.pool(), &row).await?;
        }
        Ok(df_db::list_payout_codes(self.pool(), self.config().store_id, true).await?)
    }

    pub async fn list_payout_codes(
        &self,
        include_inactive: bool,
    ) -> Result<Vec<PayoutCode>, EdgeError> {
        self.ensure_default_payout_codes().await?;
        Ok(df_db::list_payout_codes(self.pool(), self.config().store_id, include_inactive).await?)
    }

    pub async fn create_payout_code(
        &self,
        code: String,
        description: String,
    ) -> Result<PayoutCode, EdgeError> {
        let code = code.trim().to_uppercase();
        if code.is_empty() || code.len() > 16 {
            return Err(EdgeError::InvalidInput(
                "payout code must be 1-16 characters".to_string(),
            ));
        }
        if !code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(EdgeError::InvalidInput(
                "payout code may only contain letters, digits, '-' and '_'".to_string(),
            ));
        }
        if description.trim().is_empty() {
            return Err(EdgeError::InvalidInput(
                "payout code description must not be empty".to_string(),
            ));
        }
        let row = PayoutCode {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            store_id: self.config().store_id,
            code,
            description: description.trim().to_string(),
            is_active: true,
            created_at: Utc::now(),
        };
        df_db::insert_payout_code(self.pool(), &row).await?;
        Ok(row)
    }

    pub async fn set_payout_code_active(
        &self,
        id: Uuid,
        is_active: bool,
    ) -> Result<PayoutCode, EdgeError> {
        let code = df_db::get_payout_code(self.pool(), id).await?;
        if code.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("payout code {id}")));
        }
        df_db::set_payout_code_active(self.pool(), id, is_active).await?;
        Ok(df_db::get_payout_code(self.pool(), id).await?)
    }

    // --- payouts + petty cash ----------------------------------------------

    /// The cash actually in the drawer's till right now:
    /// opening float plus cash sales, cash returns and petty-cash
    /// ins, less payouts and petty-cash outs. Payouts and
    /// petty-cash outs are capped at this figure.
    pub async fn cash_on_hand(&self, till_id: Uuid) -> Result<Money, EdgeError> {
        let till = df_db::get_till_session(self.pool(), till_id).await?;
        expected_cash_on_hand(self.pool(), &till, self.currency()).await
    }

    /// Record a cash payout from an open till. The till must be
    /// open, the code must exist and be active, the amount must be
    /// positive and no more than the cash in the drawer.
    pub async fn record_payout(
        &self,
        till_id: Uuid,
        payout_code_id: Uuid,
        amount: Money,
        payee: String,
        note: Option<String>,
        user_id: Uuid,
    ) -> Result<TillPayout, EdgeError> {
        let till = df_db::get_till_session(self.pool(), till_id).await?;
        if till.status != "open" {
            return Err(EdgeError::Till(format!("till {till_id} is not open")));
        }
        if till.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("till {till_id}")));
        }
        let code = df_db::get_payout_code(self.pool(), payout_code_id).await?;
        if code.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("payout code {payout_code_id}")));
        }
        if !code.is_active {
            return Err(EdgeError::InvalidInput(format!(
                "payout code {} is inactive",
                code.code
            )));
        }
        if amount.is_negative() || amount.is_zero() {
            return Err(EdgeError::InvalidInput(
                "payout amount must be positive".to_string(),
            ));
        }
        let on_hand = expected_cash_on_hand(self.pool(), &till, self.currency()).await?;
        if amount.amount() > on_hand.amount() {
            return Err(EdgeError::InvalidInput(format!(
                "payout {} exceeds cash on hand {}",
                amount.amount(),
                on_hand.amount()
            )));
        }
        let payee = payee.trim().to_string();
        if payee.is_empty() {
            return Err(EdgeError::InvalidInput(
                "payout payee must not be empty".to_string(),
            ));
        }
        let payout = TillPayout {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            store_id: self.config().store_id,
            till_session_id: till_id,
            payout_code_id,
            amount: amount.amount(),
            payee,
            note: note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
            created_by: user_id,
            created_at: Utc::now(),
        };
        df_db::insert_till_payout(self.pool(), &payout).await?;
        Ok(payout)
    }

    pub async fn list_till_payouts(&self, till_id: Uuid) -> Result<Vec<TillPayoutView>, EdgeError> {
        let till = df_db::get_till_session(self.pool(), till_id).await?;
        if till.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("till {till_id}")));
        }
        let payouts = df_db::list_till_payouts(self.pool(), till_id).await?;
        let codes = df_db::list_payout_codes(self.pool(), self.config().store_id, true).await?;
        let by_id: HashMap<Uuid, &PayoutCode> = codes.iter().map(|c| (c.id, c)).collect();
        Ok(payouts
            .into_iter()
            .map(|payout| {
                let code = by_id.get(&payout.payout_code_id);
                TillPayoutView {
                    code: code.map(|c| c.code.clone()).unwrap_or_default(),
                    code_description: code.map(|c| c.description.clone()).unwrap_or_default(),
                    payout,
                }
            })
            .collect())
    }

    /// Record a petty-cash entry against an open till. `kind` is
    /// `in` (float top-up from the safe) or `out` (small cash
    /// spend); an `out` never exceeds the cash in the drawer.
    pub async fn record_petty_cash(
        &self,
        till_id: Uuid,
        kind: String,
        amount: Money,
        description: String,
        user_id: Uuid,
    ) -> Result<PettyCashEntry, EdgeError> {
        let kind = kind.trim().to_lowercase();
        if kind != "in" && kind != "out" {
            return Err(EdgeError::InvalidInput(
                "petty cash kind must be 'in' or 'out'".to_string(),
            ));
        }
        let till = df_db::get_till_session(self.pool(), till_id).await?;
        if till.status != "open" {
            return Err(EdgeError::Till(format!("till {till_id} is not open")));
        }
        if till.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("till {till_id}")));
        }
        if amount.is_negative() || amount.is_zero() {
            return Err(EdgeError::InvalidInput(
                "petty cash amount must be positive".to_string(),
            ));
        }
        if kind == "out" {
            let on_hand = expected_cash_on_hand(self.pool(), &till, self.currency()).await?;
            if amount.amount() > on_hand.amount() {
                return Err(EdgeError::InvalidInput(format!(
                    "petty cash out {} exceeds cash on hand {}",
                    amount.amount(),
                    on_hand.amount()
                )));
            }
        }
        let description = description.trim().to_string();
        if description.is_empty() {
            return Err(EdgeError::InvalidInput(
                "petty cash description must not be empty".to_string(),
            ));
        }
        let entry = PettyCashEntry {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            store_id: self.config().store_id,
            till_session_id: till_id,
            kind,
            amount: amount.amount(),
            description,
            created_by: user_id,
            created_at: Utc::now(),
        };
        df_db::insert_petty_cash_entry(self.pool(), &entry).await?;
        Ok(entry)
    }

    pub async fn list_petty_cash(&self, till_id: Uuid) -> Result<Vec<PettyCashEntry>, EdgeError> {
        let till = df_db::get_till_session(self.pool(), till_id).await?;
        if till.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("till {till_id}")));
        }
        Ok(df_db::list_petty_cash_entries(self.pool(), till_id).await?)
    }

    // --- close-out views + deposit report -----------------------------------

    /// Build the full close-out view for a closed till from its
    /// stored row plus the live tender totals and payout/petty
    /// lines behind it.
    pub async fn get_closeout_view(&self, till_id: Uuid) -> Result<TillCloseoutView, EdgeError> {
        let currency = self.currency();
        let closeout = df_db::get_till_closeout(self.pool(), till_id).await?;
        if closeout.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("till {till_id}")));
        }
        let totals = till_tender_totals(self.pool(), till_id, currency).await?;
        let payouts = self.list_till_payouts(till_id).await?;
        let petty = self.list_petty_cash(till_id).await?;
        let denominations: Vec<DenominationCount> =
            serde_json::from_value(closeout.denominations_json.clone()).unwrap_or_default();
        Ok(closeout_view(
            &closeout,
            &totals,
            currency,
            denominations,
            payouts,
            petty,
        ))
    }

    /// Recent close-outs for this store, newest first.
    pub async fn list_closeout_views(
        &self,
        limit: i64,
    ) -> Result<Vec<TillCloseoutView>, EdgeError> {
        let limit = limit.clamp(1, 100);
        let closeouts =
            df_db::list_till_closeouts(self.pool(), self.config().store_id, limit).await?;
        let mut views = Vec::new();
        for closeout in closeouts {
            views.push(self.get_closeout_view(closeout.till_session_id).await?);
        }
        Ok(views)
    }

    /// The bank deposit report for a closed till.
    pub async fn bank_deposit_report(&self, till_id: Uuid) -> Result<BankDepositReport, EdgeError> {
        let currency = self.currency();
        let closeout = df_db::get_till_closeout(self.pool(), till_id).await?;
        if closeout.store_id != self.config().store_id {
            return Err(EdgeError::NotFound(format!("till {till_id}")));
        }
        let view = self.get_closeout_view(till_id).await?;
        let mut by_code: HashMap<String, (String, u32, Decimal)> = HashMap::new();
        for payout in &view.payouts {
            let entry = by_code
                .entry(payout.code.clone())
                .or_insert_with(|| (payout.code_description.clone(), 0, Decimal::ZERO));
            entry.1 += 1;
            entry.2 += payout.payout.amount;
        }
        let mut payouts_by_code: Vec<PayoutCodeTotal> = by_code
            .into_iter()
            .map(|(code, (description, count, total))| PayoutCodeTotal {
                code,
                description,
                count,
                total: Money::new(total, currency),
            })
            .collect();
        payouts_by_code.sort_by(|a, b| a.code.cmp(&b.code));
        Ok(BankDepositReport {
            till_id,
            opened_at: view.z.opened_at,
            closed_at: view.z.closed_at,
            opening_float: Money::new(closeout.opening_float, currency),
            cash_sales: view.z.cash_sales,
            cash_returns: view.z.cash_returns,
            total_payouts: view.z.total_payouts,
            payouts_by_code,
            total_petty_cash_in: view.z.total_petty_cash_in,
            total_petty_cash_out: view.z.total_petty_cash_out,
            expected_cash: view.z.expected_cash,
            counted_cash: view.z.counted_cash,
            over_short: view.z.over_short,
            retained_float: view.z.retained_float,
            bank_deposit: view.z.bank_deposit,
            denominations: view.denominations,
        })
    }
}

/// Assemble a [`TillCloseoutView`] from a stored closeout row and
/// the tender totals + lines behind it.
pub(crate) fn closeout_view(
    closeout: &TillCloseout,
    totals: &TillTenderTotals,
    currency: Currency,
    denominations: Vec<DenominationCount>,
    payouts: Vec<TillPayoutView>,
    petty: Vec<PettyCashEntry>,
) -> TillCloseoutView {
    TillCloseoutView {
        z: ZReport {
            till_id: closeout.till_session_id,
            opened_at: closeout.opened_at,
            closed_at: closeout.closed_at,
            expected_cash: Money::new(closeout.expected_cash, currency),
            counted_cash: Money::new(closeout.counted_cash, currency),
            over_short: Money::new(closeout.over_short, currency),
            sale_count: totals.sale_count,
            gross_sales: totals.gross_sales,
            tax_total: totals.tax_total,
            cash_sales: totals.cash_sales,
            card_sales: totals.card_sales,
            charge_sales: totals.charge_sales,
            return_count: totals.return_count,
            return_total: totals.return_total,
            cash_returns: totals.cash_returns,
            total_payouts: Money::new(closeout.total_payouts, currency),
            total_petty_cash_in: Money::new(closeout.total_petty_cash_in, currency),
            total_petty_cash_out: Money::new(closeout.total_petty_cash_out, currency),
            retained_float: Money::new(closeout.retained_float, currency),
            bank_deposit: Money::new(closeout.bank_deposit, currency),
        },
        id: closeout.id,
        denominations,
        notes: closeout.notes.clone(),
        payouts,
        petty_cash: petty,
    }
}
