//! Order deposits (decompile feature idea #3,
//! `FrmReportingOrderDeposit` / `FrmReportingOrderDepositReconciliation`).
//!
//! Pure domain logic, no I/O: the deposit position of one special
//! order, the guard on taking a new deposit, and the
//! deposits-vs-orders reconciliation. Persistence lives in `rp-db`
//! (`order_deposits` module, migration `0029`); the edge wires it
//! into the counter in `rp-edge` (`order_deposits`).
//!
//! Statuses: `held` (money in hand, order still open — the store
//! owes the customer either the goods or the money back),
//! `applied` (consumed against the completed order — no longer a
//! liability, still counts toward the order total), `refunded`
//! (returned; counts for nothing). A deposit is never negative:
//! a refund is a status change plus a negative `payments` row, so
//! the ledger stays append-only. All money is [`Decimal`], never
//! floats.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One deposit's lifecycle state. Unknown strings (a hand-edited
/// row, a future status) parse to `None` and count for nothing —
/// a bad row must never inflate a balance due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepositStatus {
    Held,
    Applied,
    Refunded,
}

impl DepositStatus {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "held" => Some(Self::Held),
            "applied" => Some(Self::Applied),
            "refunded" => Some(Self::Refunded),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Applied => "applied",
            Self::Refunded => "refunded",
        }
    }

    /// Counts toward the order total (and reduces the balance due).
    pub fn counts_toward_order(self) -> bool {
        matches!(self, Self::Held | Self::Applied)
    }
}

/// One deposit, reduced to what the totals need.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DepositLine {
    pub amount: Decimal,
    pub status: DepositStatus,
}

/// The deposit position of one special order.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DepositTotals {
    /// Money in hand on an open order — the store's deposit
    /// liability for this order.
    pub held: Decimal,
    /// Consumed against the completed order.
    pub applied: Decimal,
    /// Returned to the customer.
    pub refunded: Decimal,
    /// `held + applied`: what the customer has paid toward the
    /// order total so far.
    pub deposited: Decimal,
    /// `order_total - deposited`, floored at zero (never negative:
    /// deposits are capped at the total on the way in).
    pub balance_due: Decimal,
    /// The order is fully paid by deposits alone.
    pub fully_deposited: bool,
}

/// Totals for one order from its deposits. Unknown-status rows are
/// ignored (see [`DepositStatus::from_str_opt`]).
pub fn deposit_totals(order_total: Decimal, deposits: &[DepositLine]) -> DepositTotals {
    let mut held = Decimal::ZERO;
    let mut applied = Decimal::ZERO;
    let mut refunded = Decimal::ZERO;
    for line in deposits {
        match line.status {
            DepositStatus::Held => held += line.amount,
            DepositStatus::Applied => applied += line.amount,
            DepositStatus::Refunded => refunded += line.amount,
        }
    }
    let deposited = held + applied;
    let balance_due = (order_total - deposited).max(Decimal::ZERO);
    DepositTotals {
        held,
        applied,
        refunded,
        deposited,
        balance_due,
        fully_deposited: deposited >= order_total && order_total > Decimal::ZERO,
    }
}

/// The guard on taking a new deposit: it must be positive and may
/// not exceed what the order still owes. Over-depositing would
/// leave a negative balance due and an unreconcilable ledger.
pub fn validate_new_deposit(
    order_total: Decimal,
    totals: &DepositTotals,
    amount: Decimal,
) -> Result<(), String> {
    if amount <= Decimal::ZERO {
        return Err("deposit amount must be positive".to_string());
    }
    if amount > totals.balance_due {
        return Err(format!(
            "deposit {amount} exceeds the balance due {balance} on an order totalling {order_total}",
            balance = totals.balance_due,
        ));
    }
    Ok(())
}

/// One special order, reduced to what reconciliation needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconOrder {
    pub order_id: Uuid,
    pub doc_number: String,
    pub customer_id: Option<Uuid>,
    pub order_total: Decimal,
    pub order_status: String,
}

/// One deposit, reduced to what reconciliation needs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReconDeposit {
    pub order_id: Uuid,
    pub amount: Decimal,
    pub status: DepositStatus,
}

/// One row of the deposits-vs-orders reconciliation
/// (`FrmReportingOrderDepositReconciliation`): the order, what was
/// taken against it, and what it still owes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderReconRow {
    pub order_id: Uuid,
    pub doc_number: String,
    pub customer_id: Option<Uuid>,
    pub order_status: String,
    pub order_total: Decimal,
    pub held: Decimal,
    pub applied: Decimal,
    pub refunded: Decimal,
    pub deposited: Decimal,
    pub balance_due: Decimal,
    pub has_deposit: bool,
    pub fully_deposited: bool,
}

/// The whole reconciliation: one row per open order plus the
/// store-wide totals. Orders with no deposit still get a row
/// (balance due = full total) — that is the point of the report:
/// which orders are still waiting on money.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DepositReconciliation {
    pub rows: Vec<OrderReconRow>,
    pub order_count: usize,
    pub orders_with_deposits: usize,
    pub orders_without_deposits: usize,
    pub fully_deposited_orders: usize,
    pub total_order_value: Decimal,
    /// Money in hand on open orders — the store's outstanding
    /// deposit liability.
    pub total_held: Decimal,
    pub total_applied: Decimal,
    pub total_refunded: Decimal,
    pub total_deposited: Decimal,
    pub total_balance_due: Decimal,
}

pub fn reconcile_orders(orders: &[ReconOrder], deposits: &[ReconDeposit]) -> DepositReconciliation {
    let mut rows = Vec::with_capacity(orders.len());
    let mut total_order_value = Decimal::ZERO;
    let mut total_held = Decimal::ZERO;
    let mut total_applied = Decimal::ZERO;
    let mut total_refunded = Decimal::ZERO;
    let mut total_deposited = Decimal::ZERO;
    let mut total_balance_due = Decimal::ZERO;
    let mut orders_with_deposits = 0usize;
    let mut fully_deposited_orders = 0usize;

    for order in orders {
        let lines: Vec<DepositLine> = deposits
            .iter()
            .filter(|d| d.order_id == order.order_id)
            .map(|d| DepositLine {
                amount: d.amount,
                status: d.status,
            })
            .collect();
        let totals = deposit_totals(order.order_total, &lines);
        let has_deposit = !lines.is_empty();
        if has_deposit {
            orders_with_deposits += 1;
        }
        if totals.fully_deposited {
            fully_deposited_orders += 1;
        }
        total_order_value += order.order_total;
        total_held += totals.held;
        total_applied += totals.applied;
        total_refunded += totals.refunded;
        total_deposited += totals.deposited;
        total_balance_due += totals.balance_due;
        rows.push(OrderReconRow {
            order_id: order.order_id,
            doc_number: order.doc_number.clone(),
            customer_id: order.customer_id,
            order_status: order.order_status.clone(),
            order_total: order.order_total,
            held: totals.held,
            applied: totals.applied,
            refunded: totals.refunded,
            deposited: totals.deposited,
            balance_due: totals.balance_due,
            has_deposit,
            fully_deposited: totals.fully_deposited,
        });
    }

    DepositReconciliation {
        order_count: rows.len(),
        orders_with_deposits,
        orders_without_deposits: rows.len() - orders_with_deposits,
        fully_deposited_orders,
        total_order_value,
        total_held,
        total_applied,
        total_refunded,
        total_deposited,
        total_balance_due,
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn line(amount: &str, status: DepositStatus) -> DepositLine {
        DepositLine {
            amount: dec(amount),
            status,
        }
    }

    #[test]
    fn totals_split_held_applied_refunded() {
        let totals = deposit_totals(
            dec("500"),
            &[
                line("100", DepositStatus::Held),
                line("150", DepositStatus::Applied),
                line("50", DepositStatus::Refunded),
            ],
        );
        assert_eq!(totals.held, dec("100"));
        assert_eq!(totals.applied, dec("150"));
        assert_eq!(totals.refunded, dec("50"));
        // Refunded money is out: only held + applied count toward
        // the order.
        assert_eq!(totals.deposited, dec("250"));
        assert_eq!(totals.balance_due, dec("250"));
        assert!(!totals.fully_deposited);
    }

    #[test]
    fn totals_fully_deposited_and_balance_floored() {
        let totals = deposit_totals(dec("200"), &[line("200", DepositStatus::Held)]);
        assert_eq!(totals.balance_due, dec("0"));
        assert!(totals.fully_deposited);
        // An over-total legacy row can never drive the balance
        // negative.
        let totals = deposit_totals(dec("200"), &[line("250", DepositStatus::Held)]);
        assert_eq!(totals.balance_due, dec("0"));
        assert!(totals.fully_deposited);
    }

    #[test]
    fn validate_rejects_non_positive_and_over_deposit() {
        let totals = deposit_totals(dec("500"), &[line("100", DepositStatus::Held)]);
        assert!(validate_new_deposit(dec("500"), &totals, dec("0")).is_err());
        assert!(validate_new_deposit(dec("500"), &totals, dec("-5")).is_err());
        assert!(validate_new_deposit(dec("500"), &totals, dec("400.0001")).is_err());
        assert!(validate_new_deposit(dec("500"), &totals, dec("400")).is_ok());
    }

    #[test]
    fn reconciliation_covers_orders_without_deposits() {
        let order_a = Uuid::from_u128(1);
        let order_b = Uuid::from_u128(2);
        let recon = reconcile_orders(
            &[
                ReconOrder {
                    order_id: order_a,
                    doc_number: "TX-000001".to_string(),
                    customer_id: None,
                    order_total: dec("500"),
                    order_status: "open".to_string(),
                },
                ReconOrder {
                    order_id: order_b,
                    doc_number: "TX-000002".to_string(),
                    customer_id: None,
                    order_total: dec("80"),
                    order_status: "open".to_string(),
                },
            ],
            &[ReconDeposit {
                order_id: order_a,
                amount: dec("500"),
                status: DepositStatus::Held,
            }],
        );
        assert_eq!(recon.order_count, 2);
        assert_eq!(recon.orders_with_deposits, 1);
        assert_eq!(recon.orders_without_deposits, 1);
        assert_eq!(recon.fully_deposited_orders, 1);
        assert_eq!(recon.total_order_value, dec("580"));
        assert_eq!(recon.total_held, dec("500"));
        assert_eq!(recon.total_balance_due, dec("80"));
        // The order with no deposit still appears, owing everything.
        assert_eq!(recon.rows[1].balance_due, dec("80"));
        assert!(!recon.rows[1].has_deposit);
    }

    #[test]
    fn unknown_status_parses_to_none() {
        assert_eq!(
            DepositStatus::from_str_opt("held"),
            Some(DepositStatus::Held)
        );
        assert_eq!(DepositStatus::from_str_opt("bogus"), None);
    }
}
