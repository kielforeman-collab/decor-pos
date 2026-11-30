//! Balanced journal exports (post-v1.3.0 roadmap item 2).
//!
//! The Phase 3 exporters ([`crate::csv`] / [`crate::iif`]) export
//! ledger rows as they stand. A journal is the accountant's view:
//! one balanced entry per day, debit lines positive and credit
//! lines negative, so the lines always sum to zero and the IIF
//! form parses back through [`crate::parse_iif_transactions`]
//! (which validates the balance).
//!
//! Four journals, all built from data the POS already records:
//!
//! * **daily sales** — per day, debit `Undeposited Funds` (paid
//!   sales) and `Accounts Receivable` (charge-account sales),
//!   credit `Sales Income`, `Tax Payable`, `Eco Fee Payable` and
//!   `POS Fee Income`. Balanced by construction: the checkout
//!   computes `grand = subtotal + tax + eco + POS fee` exactly, so
//!   the debit total equals the credit total to the cent.
//! * **tax** — per day, the tax-collected slice of the same sales:
//!   debit `Undeposited Funds` / `Accounts Receivable`, credit
//!   `Tax Payable`. The split between paid and charge follows the
//!   day's tender split, allocated per transaction in proportion
//!   to its charge-account tender (rounded to 4dp on the charge
//!   leg, the paid leg taking the remainder, so the split stays
//!   exact). This is a *collected-tax* journal for the remittance
//!   worksheet — it is not an additional posting on top of the
//!   daily-sales journal, which already carries the same tax
//!   lines; post one or the other, never both.
//! * **AR payments** — the existing AR ledger exporters, filtered
//!   to `payment` entries ([`crate::load::load_ar_payments`]).
//! * **COGS** — per day, debit `Cost of Goods Sold`, credit
//!   `Inventory Asset`, from inventory-ledger `sale` / `return`
//!   entries valued at `−delta_on_hand × unit_cost`
//!   ([`crate::load::load_cogs_entries`]).
//!
//! All money is `rust_decimal::Decimal` — never floats.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use df_db::models::{InventoryLedgerEntry, Transaction};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::error::AccountingError;
use crate::iif::IifAccounts;

/// One line of a balanced journal entry. Debits are positive,
/// credits negative; an entry balances when its lines sum to zero.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalLine {
    pub account: String,
    pub name: String,
    pub amount: Decimal,
}

/// One balanced journal entry: the first line is the IIF `TRNS`
/// row, the rest are `SPLNS` rows.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalEntry {
    pub date: NaiveDate,
    pub docnum: String,
    pub memo: String,
    pub lines: Vec<JournalLine>,
}

impl JournalEntry {
    /// True when the lines sum to exactly zero.
    pub fn is_balanced(&self) -> bool {
        self.lines
            .iter()
            .map(|line| line.amount)
            .fold(Decimal::ZERO, |acc, amount| acc + amount)
            == Decimal::ZERO
    }
}

/// One day's completed sales, split by how they were paid.
/// Built by [`aggregate_daily_sales`]; the journal builders below
/// turn it into balanced entries.
#[derive(Debug, Clone, PartialEq)]
pub struct DailySalesAggregate {
    pub date: NaiveDate,
    /// Grand total of sales paid by cash/card/etc. (not on account).
    pub paid_grand: Decimal,
    /// Grand total of sales charged to contractor accounts.
    pub charge_grand: Decimal,
    pub subtotal: Decimal,
    pub tax_total: Decimal,
    pub eco_fee_total: Decimal,
    pub pos_fee_total: Decimal,
    /// Tax on the paid leg (see [`aggregate_daily_sales`]).
    pub paid_tax: Decimal,
    /// Tax on the charge leg (see [`aggregate_daily_sales`]).
    pub charge_tax: Decimal,
}

fn zero_line(account: &str, name: &str, amount: Decimal) -> Option<JournalLine> {
    if amount == Decimal::ZERO {
        None
    } else {
        Some(JournalLine {
            account: account.to_string(),
            name: name.to_string(),
            amount,
        })
    }
}

/// Aggregate completed `sale` / `return` transactions into one
/// [`DailySalesAggregate`] per day (UTC date of `created_at`).
///
/// `charge_grand_by_txn` maps a transaction id to the amount of
/// it tendered on a charge account (`payments.tender =
/// "charge_account"` — [`df_payments::TenderKind::ChargeAccount`]);
/// a transaction absent from the map was paid in full. Returns
/// contribute their (negative) totals, so the day's aggregates are
/// net. Draft / voided / quoted transactions are ignored — only
/// `completed` sales and returns ever hit the books.
pub fn aggregate_daily_sales(
    transactions: &[Transaction],
    charge_grand_by_txn: &HashMap<Uuid, Decimal>,
) -> Vec<DailySalesAggregate> {
    let mut by_day: BTreeMap<NaiveDate, DailySalesAggregate> = BTreeMap::new();
    for tx in transactions {
        if tx.status != "completed" || (tx.doc_type != "sale" && tx.doc_type != "return") {
            continue;
        }
        let date = tx.created_at.date_naive();
        let charge = charge_grand_by_txn
            .get(&tx.id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let paid = tx.grand_total - charge;
        // Tax follows the tender split, per transaction: the
        // charge leg takes its proportional share rounded to 4dp,
        // the paid leg takes the remainder, so the two always sum
        // to the transaction's tax exactly.
        let charge_tax = if tx.grand_total == Decimal::ZERO {
            Decimal::ZERO
        } else {
            (tx.tax_total * charge / tx.grand_total).round_dp(4)
        };
        let paid_tax = tx.tax_total - charge_tax;
        let agg = by_day.entry(date).or_insert_with(|| DailySalesAggregate {
            date,
            paid_grand: Decimal::ZERO,
            charge_grand: Decimal::ZERO,
            subtotal: Decimal::ZERO,
            tax_total: Decimal::ZERO,
            eco_fee_total: Decimal::ZERO,
            pos_fee_total: Decimal::ZERO,
            paid_tax: Decimal::ZERO,
            charge_tax: Decimal::ZERO,
        });
        agg.paid_grand += paid;
        agg.charge_grand += charge;
        agg.subtotal += tx.subtotal;
        agg.tax_total += tx.tax_total;
        agg.eco_fee_total += tx.eco_fee_total;
        agg.pos_fee_total += tx.pos_fee_total;
        agg.paid_tax += paid_tax;
        agg.charge_tax += charge_tax;
    }
    by_day.into_values().collect()
}

/// The daily-sales journal entry for one aggregate: debit
/// `Undeposited Funds` (paid) + `Accounts Receivable` (charge),
/// credit `Sales Income` / `Tax Payable` / `Eco Fee Payable` /
/// `POS Fee Income`. Returns `None` when the day nets to zero.
/// The entry balances by construction (see the module docs); an
/// imbalance — which would mean the stored totals violate the
/// checkout invariant — is an error, never a silently unbalanced
/// export.
pub fn daily_sales_journal_entry(
    agg: &DailySalesAggregate,
    accounts: &IifAccounts,
    name: &str,
) -> Result<Option<JournalEntry>, AccountingError> {
    let mut lines = Vec::new();
    lines.extend(zero_line(&accounts.undeposited_funds, name, agg.paid_grand));
    lines.extend(zero_line(
        &accounts.accounts_receivable,
        name,
        agg.charge_grand,
    ));
    lines.extend(zero_line(&accounts.sales_income, name, -agg.subtotal));
    lines.extend(zero_line(&accounts.tax_payable, name, -agg.tax_total));
    lines.extend(zero_line(
        &accounts.eco_fee_payable,
        name,
        -agg.eco_fee_total,
    ));
    lines.extend(zero_line(
        &accounts.pos_fee_income,
        name,
        -agg.pos_fee_total,
    ));
    if lines.is_empty() {
        return Ok(None);
    }
    let entry = JournalEntry {
        date: agg.date,
        docnum: agg.date.to_string(),
        memo: format!("Daily sales {}", agg.date),
        lines,
    };
    if !entry.is_balanced() {
        return Err(AccountingError::InvalidInput(format!(
            "daily sales journal for {} does not balance (debits != credits) — stored totals violate grand = subtotal + tax + eco + POS fee",
            agg.date
        )));
    }
    Ok(Some(entry))
}

/// The tax-collected journal entry for one aggregate: debit
/// `Undeposited Funds` (paid tax) + `Accounts Receivable`
/// (charge tax), credit `Tax Payable`. Returns `None` when the
/// day's tax nets to zero. See the module docs: post this or the
/// daily-sales journal, never both.
pub fn tax_journal_entry(
    agg: &DailySalesAggregate,
    accounts: &IifAccounts,
    name: &str,
) -> Result<Option<JournalEntry>, AccountingError> {
    let mut lines = Vec::new();
    lines.extend(zero_line(&accounts.undeposited_funds, name, agg.paid_tax));
    lines.extend(zero_line(
        &accounts.accounts_receivable,
        name,
        agg.charge_tax,
    ));
    lines.extend(zero_line(&accounts.tax_payable, name, -agg.tax_total));
    if lines.is_empty() {
        return Ok(None);
    }
    let entry = JournalEntry {
        date: agg.date,
        docnum: agg.date.to_string(),
        memo: format!("Tax collected {}", agg.date),
        lines,
    };
    if !entry.is_balanced() {
        return Err(AccountingError::InvalidInput(format!(
            "tax journal for {} does not balance",
            agg.date
        )));
    }
    Ok(Some(entry))
}

/// The COGS journal entry for one day's inventory `sale` /
/// `return` entries: debit `Cost of Goods Sold`, credit
/// `Inventory Asset`, valued at `−delta_on_hand × unit_cost`
/// (a sale removes stock, so its COGS is positive; a return
/// restores stock, so its COGS is negative). Returns `None` when
/// the day's COGS nets to zero.
pub fn cogs_journal_entry(
    date: NaiveDate,
    entries: &[InventoryLedgerEntry],
    accounts: &IifAccounts,
    name: &str,
) -> Result<Option<JournalEntry>, AccountingError> {
    let cogs = entries
        .iter()
        .filter(|entry| entry.created_at.date_naive() == date)
        .filter(|entry| entry.reason_type == "sale" || entry.reason_type == "return")
        .map(|entry| -entry.delta_on_hand * entry.unit_cost)
        .fold(Decimal::ZERO, |acc, amount| acc + amount);
    let mut lines = Vec::new();
    lines.extend(zero_line(&accounts.cogs, name, cogs));
    lines.extend(zero_line(&accounts.inventory_asset, name, -cogs));
    if lines.is_empty() {
        return Ok(None);
    }
    let entry = JournalEntry {
        date,
        docnum: date.to_string(),
        memo: format!("Cost of goods sold {}", date),
        lines,
    };
    if !entry.is_balanced() {
        return Err(AccountingError::InvalidInput(format!(
            "COGS journal for {date} does not balance"
        )));
    }
    Ok(Some(entry))
}

/// All distinct UTC dates in `entries`, oldest first.
pub fn entry_dates(entries: &[InventoryLedgerEntry]) -> Vec<NaiveDate> {
    let mut dates: Vec<NaiveDate> = entries
        .iter()
        .map(|entry| entry.created_at.date_naive())
        .collect();
    dates.sort();
    dates.dedup();
    dates
}

/// CSV header for [`crate::csv::export_journal_csv`].
pub const JOURNAL_CSV_HEADER: &str = "date,docnum,memo,account,name,amount";

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, TimeZone, Utc};
    use std::str::FromStr;

    /// Spec for one [`tx`] helper transaction; unspecified money
    /// fields default to zero, `doc_type` to `"sale"`, `status` to
    /// `"completed"`, `day` to 5.
    #[derive(Debug, Clone, Copy)]
    struct TxSpec {
        id: u128,
        doc_type: &'static str,
        status: &'static str,
        day: u32,
        subtotal: &'static str,
        tax: &'static str,
        eco: &'static str,
        pos_fee: &'static str,
        grand: &'static str,
    }

    impl Default for TxSpec {
        fn default() -> Self {
            TxSpec {
                id: 0,
                doc_type: "sale",
                status: "completed",
                day: 5,
                subtotal: "0",
                tax: "0",
                eco: "0",
                pos_fee: "0",
                grand: "0",
            }
        }
    }

    fn tx(spec: TxSpec) -> Transaction {
        Transaction {
            id: Uuid::from_u128(spec.id),
            org_id: Uuid::from_u128(0x2000),
            store_id: Uuid::from_u128(0x1000),
            till_session_id: None,
            doc_number: format!("TX-{}", spec.day),
            doc_type: spec.doc_type.to_string(),
            status: spec.status.to_string(),
            customer_id: None,
            job_id: None,
            po_number: None,
            salesperson_id: None,
            cashier_id: None,
            currency: "USD".to_string(),
            subtotal: Decimal::from_str(spec.subtotal).unwrap(),
            tax_total: Decimal::from_str(spec.tax).unwrap(),
            eco_fee_total: Decimal::from_str(spec.eco).unwrap(),
            pos_fee_total: Decimal::from_str(spec.pos_fee).unwrap(),
            grand_total: Decimal::from_str(spec.grand).unwrap(),
            deposit_paid: Decimal::ZERO,
            fulfillment_mode: "counter".to_string(),
            scheduled_at: None,
            completed_at: None,
            created_at: Utc.with_ymd_and_hms(2026, 11, 5, 10, 0, 0).unwrap()
                + chrono::Duration::days(i64::from(spec.day) - 5),
            job_name: None,
        }
    }

    fn inventory_entry(
        id: u128,
        reason: &str,
        delta_on_hand: &str,
        unit_cost: &str,
        day: u32,
    ) -> InventoryLedgerEntry {
        InventoryLedgerEntry {
            id: Uuid::from_u128(id),
            org_id: Uuid::from_u128(0x2000),
            store_id: Uuid::from_u128(0x1000),
            product_id: Uuid::from_u128(0x3000),
            lot_number: None,
            delta_on_hand: Decimal::from_str(delta_on_hand).unwrap(),
            delta_committed: Decimal::ZERO,
            delta_on_order: Decimal::ZERO,
            delta_in_transit: Decimal::ZERO,
            unit_cost: Decimal::from_str(unit_cost).unwrap(),
            reason_type: reason.to_string(),
            reference_id: Uuid::from_u128(0x5000),
            created_at: DateTime::parse_from_rfc3339(&format!("2026-11-{day:02}T10:00:00Z"))
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    #[test]
    fn daily_sales_journal_balances_and_splits_charge() {
        // Day 5: a $200 cash sale (tax 14.6088, eco 1.50) and a
        // $100 charge sale (tax 7.25, eco 0.75); day 6: a $50
        // cash return. A draft sale on day 5 is ignored.
        let txns = vec![
            tx(TxSpec {
                id: 1,
                subtotal: "200.0000",
                tax: "14.6088",
                eco: "1.5000",
                grand: "216.1088",
                ..Default::default()
            }),
            tx(TxSpec {
                id: 2,
                subtotal: "100.0000",
                tax: "7.2500",
                eco: "0.7500",
                grand: "108.0000",
                ..Default::default()
            }),
            tx(TxSpec {
                id: 3,
                status: "draft",
                subtotal: "999.0000",
                grand: "999.0000",
                ..Default::default()
            }),
            tx(TxSpec {
                id: 4,
                doc_type: "return",
                day: 6,
                subtotal: "-50.0000",
                tax: "-3.6250",
                grand: "-53.6250",
                ..Default::default()
            }),
        ];
        let mut charge = HashMap::new();
        charge.insert(Uuid::from_u128(2), Decimal::from_str("108.0000").unwrap());
        let aggs = aggregate_daily_sales(&txns, &charge);
        assert_eq!(aggs.len(), 2);
        assert_eq!(aggs[0].date, NaiveDate::from_ymd_opt(2026, 11, 5).unwrap());
        assert_eq!(aggs[0].paid_grand, Decimal::from_str("216.1088").unwrap());
        assert_eq!(aggs[0].charge_grand, Decimal::from_str("108.0000").unwrap());
        assert_eq!(aggs[0].subtotal, Decimal::from_str("300.0000").unwrap());
        assert_eq!(aggs[0].tax_total, Decimal::from_str("21.8588").unwrap());
        assert_eq!(aggs[0].paid_tax, Decimal::from_str("14.6088").unwrap());
        assert_eq!(aggs[0].charge_tax, Decimal::from_str("7.2500").unwrap());
        assert_eq!(aggs[1].paid_grand, Decimal::from_str("-53.6250").unwrap());

        let accounts = IifAccounts::default();
        let entry = daily_sales_journal_entry(&aggs[0], &accounts, "MAIN")
            .unwrap()
            .unwrap();
        assert!(entry.is_balanced());
        // Debits: undeposited 216.1088 + AR 108.0000 = 324.1088;
        // credits: sales 300 + tax 21.8588 + eco 2.25 = 324.1088.
        let total: Decimal = entry.lines.iter().map(|l| l.amount).sum();
        assert_eq!(total, Decimal::ZERO);
        assert!(entry.lines.iter().any(|l| l.account == "Undeposited Funds"
            && l.amount == Decimal::from_str("216.1088").unwrap()));
        assert!(
            entry
                .lines
                .iter()
                .any(|l| l.account == "Accounts Receivable"
                    && l.amount == Decimal::from_str("108.0000").unwrap())
        );
        assert!(
            entry.lines.iter().any(|l| l.account == "Tax Payable"
                && l.amount == Decimal::from_str("-21.8588").unwrap())
        );

        let tax = tax_journal_entry(&aggs[0], &accounts, "MAIN")
            .unwrap()
            .unwrap();
        assert!(tax.is_balanced());
        assert!(
            tax.lines.iter().any(|l| l.account == "Tax Payable"
                && l.amount == Decimal::from_str("-21.8588").unwrap())
        );

        // The return day balances too, with negative amounts.
        let ret = daily_sales_journal_entry(&aggs[1], &accounts, "MAIN")
            .unwrap()
            .unwrap();
        assert!(ret.is_balanced());
    }

    #[test]
    fn daily_sales_journal_errors_when_totals_do_not_balance() {
        // grand 100 but components sum to 90: violates the
        // checkout invariant, so the builder refuses rather than
        // exporting an unbalanced journal.
        let txns = vec![tx(TxSpec {
            id: 1,
            subtotal: "80.0000",
            tax: "10.0000",
            grand: "100.0000",
            ..Default::default()
        })];
        let aggs = aggregate_daily_sales(&txns, &HashMap::new());
        assert_eq!(aggs.len(), 1);
        let err = daily_sales_journal_entry(&aggs[0], &IifAccounts::default(), "MAIN").unwrap_err();
        assert!(err.to_string().contains("does not balance"));
    }

    #[test]
    fn split_tender_tax_allocates_proportionally_and_exactly() {
        // One $100 sale (tax 7.25), half charged: charge tax is
        // 3.6250, paid tax takes the remainder 3.6250.
        let txns = vec![tx(TxSpec {
            id: 1,
            subtotal: "100.0000",
            tax: "7.2500",
            grand: "107.2500",
            ..Default::default()
        })];
        let mut charge = HashMap::new();
        charge.insert(Uuid::from_u128(1), Decimal::from_str("53.6250").unwrap());
        let aggs = aggregate_daily_sales(&txns, &charge);
        assert_eq!(aggs[0].charge_tax, Decimal::from_str("3.6250").unwrap());
        assert_eq!(aggs[0].paid_tax, Decimal::from_str("3.6250").unwrap());
        assert_eq!(
            aggs[0].paid_tax + aggs[0].charge_tax,
            Decimal::from_str("7.2500").unwrap()
        );
    }

    #[test]
    fn cogs_journal_values_sales_and_reverses_returns() {
        let entries = vec![
            inventory_entry(1, "sale", "-2.0000", "50.0000", 5),
            inventory_entry(2, "sale", "-1.0000", "50.0000", 5),
            inventory_entry(3, "return", "1.0000", "50.0000", 5),
            inventory_entry(4, "po_receive", "10.0000", "50.0000", 5),
        ];
        let accounts = IifAccounts::default();
        let entry = cogs_journal_entry(
            NaiveDate::from_ymd_opt(2026, 11, 5).unwrap(),
            &entries,
            &accounts,
            "MAIN",
        )
        .unwrap()
        .unwrap();
        assert!(entry.is_balanced());
        // COGS: 2×50 + 1×50 − 1×50 = 100.
        assert!(entry.lines.iter().any(|l| l.account == "Cost of Goods Sold"
            && l.amount == Decimal::from_str("100.0000").unwrap()));
        assert!(entry.lines.iter().any(|l| l.account == "Inventory Asset"
            && l.amount == Decimal::from_str("-100.0000").unwrap()));
        // A day with only a PO receive nets to zero COGS: no entry.
        assert!(
            cogs_journal_entry(
                NaiveDate::from_ymd_opt(2026, 11, 6).unwrap(),
                &entries,
                &accounts,
                "MAIN",
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn journal_csv_round_trips_and_iif_parses_balanced() {
        let txns = vec![tx(TxSpec {
            id: 1,
            subtotal: "200.0000",
            tax: "14.6088",
            eco: "1.5000",
            grand: "216.1088",
            ..Default::default()
        })];
        let aggs = aggregate_daily_sales(&txns, &HashMap::new());
        let accounts = IifAccounts::default();
        let entry = daily_sales_journal_entry(&aggs[0], &accounts, "MAIN")
            .unwrap()
            .unwrap();
        let entries = vec![entry.clone()];

        let csv = crate::csv::export_journal_csv(&entries);
        let back = crate::csv::parse_journal_csv(&csv).unwrap();
        assert_eq!(back, entries);

        let iif = crate::iif::export_journal_iif(&entries);
        let parsed = crate::parse_iif_transactions(&iif).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].trns_type, "GENERAL JOURNAL");
        assert_eq!(parsed[0].amount, entry.lines[0].amount);
        assert_eq!(parsed[0].splits.len(), entry.lines.len() - 1);
        let split_sum: Decimal = parsed[0].splits.iter().map(|s| s.amount).sum();
        assert_eq!(split_sum, -parsed[0].amount);
    }
}
