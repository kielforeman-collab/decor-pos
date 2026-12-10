//! Order deposits on special orders (decompile feature idea #3,
//! `FrmReportingOrderDeposit` / `FrmReportingOrderDepositReconciliation`).
//!
//! A special order is a `transactions` row with
//! `doc_type = 'order'` (BOPIS pickup orders and portal reorders
//! today). A deposit is money taken now against that order's total,
//! tracked in `order_deposits` (migration `0029`) until it is
//! applied to the completed order or refunded. The pure math —
//! totals, the over-deposit guard, the reconciliation — lives in
//! `rp-ar` ([`rp_ar::deposit_totals`],
//! [`rp_ar::validate_new_deposit`], [`rp_ar::reconcile_orders`]);
//! This module is the edge wiring over it.
//!
//! * [`Edge::list_open_orders_with_deposits`] — open special orders
//!   with their deposit position (the take-deposit screen).
//! * [`Edge::order_deposit_ledger`] — one order's deposits.
//! * [`Edge::take_order_deposit`] — take a deposit: card tenders
//!   authorize through the edge's default provider first (auto-void
//!   on a failed local commit, mirroring layaways); cash /
//!   e-transfer / gift-card record the tender and reference with
//!   no provider call. No surcharge is added — the deposit is a
//!   straight amount against the order total, so the amount
//!   collected, the `payments` row and the credit toward the order
//!   are the same number; any card surcharge is settled at the
//!   final sale, not on the deposit.
//! * [`Edge::refund_order_deposit`] — refund a held deposit: card
//!   deposits go back through the provider first (mirroring
//!   returns), then the row flips to `refunded` and a negative
//!   `payments` row returns the money to the till.
//! * [`Edge::apply_order_deposit`] — mark a held deposit consumed
//!   against the (completed) order.
//! * [`Edge::order_deposit_reconciliation`] — deposits vs orders.
//!
//! Every write keeps `transactions.deposit_paid` in sync as the
//! sum of the order's `held` + `applied` deposits, and enqueues an
//! `order_deposit` outbox entry so HQ sync picks the deposit up.

use crate::payments::{PaymentProvider, PaymentRequest, PaymentResult, PaymentStatus, TenderKind};
use chrono::Utc;
use rp_ar::{
    DepositLine, DepositReconciliation, DepositStatus, ReconDeposit, ReconOrder, deposit_totals,
    reconcile_orders, validate_new_deposit,
};
use rp_db::DbError;
use rp_db::models::{OrderDeposit, PaymentRow};
use rp_domain::Money;
use rp_sync::{Outbox, OutboxEntry};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Edge;
use super::checkout::void_authorized_cards;
use crate::error::EdgeError;

/// One open special order with its deposit position — the row the
/// take-deposit screen lists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderDepositSummary {
    pub order_id: Uuid,
    pub doc_number: String,
    pub customer_id: Option<Uuid>,
    pub status: String,
    pub order_total: Money,
    pub held: Money,
    pub applied: Money,
    pub refunded: Money,
    pub deposited: Money,
    pub balance_due: Money,
    pub fully_deposited: bool,
}

/// One order's deposit ledger: the order header, every deposit on
/// it (oldest first), and the totals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderDepositLedger {
    pub order: rp_db::models::Transaction,
    pub deposits: Vec<OrderDeposit>,
    pub held: Money,
    pub applied: Money,
    pub refunded: Money,
    pub deposited: Money,
    pub balance_due: Money,
    pub fully_deposited: bool,
}

/// A `rp-db` deposit row reduced to what `rp-ar` totals need.
/// Unknown statuses are dropped: a bad row must never inflate a
/// balance due.
fn deposit_lines(deposits: &[OrderDeposit], order_id: Uuid) -> Vec<DepositLine> {
    deposits
        .iter()
        .filter(|d| d.order_id == order_id)
        .filter_map(|d| {
            DepositStatus::from_str_opt(&d.status).map(|status| DepositLine {
                amount: d.amount,
                status,
            })
        })
        .collect()
}

/// The arguments for [`Edge::take_order_deposit_as`], bundled so
/// the function stays under the argument-count lint (see
/// `OrderTxParams` in `portal.rs`).
struct TakeDepositParams {
    order_id: Uuid,
    amount: Decimal,
    tender: TenderKind,
    reference: Option<String>,
    note: Option<String>,
    cashier_id: Option<Uuid>,
}

fn not_found(what: String) -> impl FnOnce(DbError) -> EdgeError {
    move |e| match e {
        DbError::NotFound(_) => EdgeError::NotFound(what),
        other => EdgeError::Db(other),
    }
}

impl Edge {
    /// Open special orders (`doc_type = 'order'`, status `open`)
    /// with their deposit position, newest first. Orders with no
    /// deposit still appear (balance due = full total) — that is
    /// the point of the take-deposit screen.
    pub async fn list_open_orders_with_deposits(
        &self,
        store_id: Uuid,
    ) -> Result<Vec<OrderDepositSummary>, EdgeError> {
        let currency = self.currency();
        let transactions = rp_db::list_transactions_for_store(&self.pool, store_id).await?;
        let deposits = rp_db::list_deposits_for_store(&self.pool, store_id).await?;
        let mut out: Vec<OrderDepositSummary> = transactions
            .iter()
            .filter(|tx| tx.doc_type == "order" && tx.status == "open")
            .map(|tx| {
                let totals = deposit_totals(tx.grand_total, &deposit_lines(&deposits, tx.id));
                OrderDepositSummary {
                    order_id: tx.id,
                    doc_number: tx.doc_number.clone(),
                    customer_id: tx.customer_id,
                    status: tx.status.clone(),
                    order_total: Money::new(tx.grand_total, currency),
                    held: Money::new(totals.held, currency),
                    applied: Money::new(totals.applied, currency),
                    refunded: Money::new(totals.refunded, currency),
                    deposited: Money::new(totals.deposited, currency),
                    balance_due: Money::new(totals.balance_due, currency),
                    fully_deposited: totals.fully_deposited,
                }
            })
            .collect();
        out.reverse();
        Ok(out)
    }

    /// One order's deposit ledger (oldest first) with its totals.
    pub async fn order_deposit_ledger(
        &self,
        order_id: Uuid,
    ) -> Result<OrderDepositLedger, EdgeError> {
        let currency = self.currency();
        let order = rp_db::get_transaction(&self.pool, order_id)
            .await
            .map_err(not_found(format!("order {order_id}")))?;
        let deposits = rp_db::list_deposits_for_order(&self.pool, order_id).await?;
        let totals = deposit_totals(order.grand_total, &deposit_lines(&deposits, order_id));
        Ok(OrderDepositLedger {
            order,
            deposits,
            held: Money::new(totals.held, currency),
            applied: Money::new(totals.applied, currency),
            refunded: Money::new(totals.refunded, currency),
            deposited: Money::new(totals.deposited, currency),
            balance_due: Money::new(totals.balance_due, currency),
            fully_deposited: totals.fully_deposited,
        })
    }

    /// Every deposit at a store, newest first — the
    /// `FrmReportingOrderDeposit` list.
    pub async fn list_order_deposits_for_store(
        &self,
        store_id: Uuid,
    ) -> Result<Vec<OrderDeposit>, EdgeError> {
        Ok(rp_db::list_deposits_for_store(&self.pool, store_id).await?)
    }

    /// Deposits vs orders for a store
    /// (`FrmReportingOrderDepositReconciliation`): one row per open
    /// or completed special order (voided orders are out of scope —
    /// their deposits must be refunded at void time), plus the
    /// store-wide totals. `total_held` is the outstanding deposit
    /// liability: money in hand on orders not yet fulfilled.
    pub async fn order_deposit_reconciliation(
        &self,
        store_id: Uuid,
    ) -> Result<DepositReconciliation, EdgeError> {
        let transactions = rp_db::list_transactions_for_store(&self.pool, store_id).await?;
        let deposits = rp_db::list_deposits_for_store(&self.pool, store_id).await?;
        let orders: Vec<ReconOrder> = transactions
            .iter()
            .filter(|tx| tx.doc_type == "order" && tx.status != "voided")
            .map(|tx| ReconOrder {
                order_id: tx.id,
                doc_number: tx.doc_number.clone(),
                customer_id: tx.customer_id,
                order_total: tx.grand_total,
                order_status: tx.status.clone(),
            })
            .collect();
        let recon_deposits: Vec<ReconDeposit> = deposits
            .iter()
            .filter_map(|d| {
                DepositStatus::from_str_opt(&d.status).map(|status| ReconDeposit {
                    order_id: d.order_id,
                    amount: d.amount,
                    status,
                })
            })
            .collect();
        Ok(reconcile_orders(&orders, &recon_deposits))
    }

    /// Take a deposit on an open special order, authorizing card
    /// tenders through `provider` first (auto-void on a failed
    /// local commit, mirroring layaways). `cashier_id` is the
    /// signed-in user taking the money.
    async fn take_order_deposit_as(
        &self,
        params: TakeDepositParams,
        provider: &dyn PaymentProvider,
    ) -> Result<OrderDeposit, EdgeError> {
        let TakeDepositParams {
            order_id,
            amount,
            tender,
            reference,
            note,
            cashier_id,
        } = params;
        if tender == TenderKind::ChargeAccount {
            return Err(EdgeError::InvalidInput(
                "a deposit cannot be charged to an account — it is money taken now".to_string(),
            ));
        }
        let order = rp_db::get_transaction(&self.pool, order_id)
            .await
            .map_err(not_found(format!("order {order_id}")))?;
        if order.doc_type != "order" {
            return Err(EdgeError::InvalidInput(format!(
                "transaction {} is a {} — deposits are only taken on special orders",
                order.doc_number, order.doc_type
            )));
        }
        if order.status != "open" {
            return Err(EdgeError::InvalidInput(format!(
                "order {} is {} — deposits are only taken on open orders",
                order.doc_number, order.status
            )));
        }
        let currency = self.currency();
        let existing = rp_db::list_deposits_for_order(&self.pool, order_id).await?;
        let totals = deposit_totals(order.grand_total, &deposit_lines(&existing, order_id));
        validate_new_deposit(order.grand_total, &totals, amount)
            .map_err(EdgeError::InvalidInput)?;

        let money = Money::new(amount, currency);
        let mut authorized_card_refs: Vec<String> = Vec::new();
        let payment = if tender.is_card() {
            let result = provider
                .authorize(&PaymentRequest {
                    amount: money,
                    idempotency_key: Uuid::now_v7(),
                    tender,
                    surcharge: Money::zero(currency),
                })
                .await?;
            if result.status != PaymentStatus::Approved {
                return Err(EdgeError::PaymentDeclined(format!(
                    "card authorization declined (ref {})",
                    result.reference
                )));
            }
            authorized_card_refs.push(result.reference.clone());
            result
        } else {
            PaymentResult {
                status: PaymentStatus::Approved,
                authorization: None,
                reference: match tender {
                    TenderKind::Cash => "CASH".to_string(),
                    TenderKind::ETransfer => reference
                        .clone()
                        .filter(|r| !r.trim().is_empty())
                        .unwrap_or_else(|| "ETRANSFER".to_string()),
                    TenderKind::GiftCard => "GIFT-CARD".to_string(),
                    _ => reference
                        .clone()
                        .filter(|r| !r.trim().is_empty())
                        .unwrap_or_else(|| tender.as_str().to_uppercase()),
                },
                amount: money,
                surcharge: Money::zero(currency),
                tender,
            }
        };

        let persist_result: Result<OrderDeposit, EdgeError> = async {
            let deposit_id = Uuid::now_v7();
            let now = Utc::now();
            let mut db_tx = self.pool.begin().await.map_err(DbError::Sqlx)?;
            let deposit = OrderDeposit {
                id: deposit_id,
                org_id: self.config.org_id,
                store_id: self.config.store_id,
                order_id,
                customer_id: order.customer_id,
                amount,
                tender: tender.as_str().to_string(),
                reference: Some(payment.reference.clone()),
                note,
                status: "held".to_string(),
                received_by: cashier_id,
                created_at: now,
                resolved_at: None,
            };
            rp_db::insert_order_deposit(&mut *db_tx, &deposit).await?;
            rp_db::insert_payment(
                &mut *db_tx,
                &PaymentRow {
                    id: Uuid::now_v7(),
                    transaction_id: order_id,
                    tender: payment.tender.as_str().to_string(),
                    amount: payment.amount.amount(),
                    reference: payment.reference.clone(),
                    authorization: payment.authorization.clone(),
                    created_at: now,
                },
            )
            .await?;
            let mut all = existing.clone();
            all.push(deposit.clone());
            rp_db::set_transaction_deposit_paid(
                &mut *db_tx,
                order_id,
                rp_db::deposited_total(&all),
            )
            .await?;
            Outbox::enqueue_exec(
                &mut *db_tx,
                &OutboxEntry::new(
                    self.config.store_id,
                    "order_deposit",
                    deposit_id,
                    serde_json::json!({
                        "id": deposit_id.to_string(),
                        "order_id": order_id.to_string(),
                        "customer_id": order.customer_id.map(|id| id.to_string()),
                        "amount": amount.to_string(),
                        "tender": tender.as_str(),
                        "reference": payment.reference,
                        "status": "held",
                        "received_by": cashier_id.map(|id| id.to_string()),
                        "created_at": now.to_rfc3339(),
                    }),
                ),
            )
            .await?;
            db_tx.commit().await.map_err(DbError::Sqlx)?;
            Ok(deposit)
        }
        .await;

        match persist_result {
            Ok(deposit) => Ok(deposit),
            Err(err) => {
                void_authorized_cards(provider, &authorized_card_refs).await;
                Err(err)
            }
        }
    }

    /// Same as [`Edge::take_order_deposit_as`], resolving the
    /// provider the HTTP way: the configured default provider, or a
    /// local mock when no card tender is involved (a card tender
    /// with no provider configured is an error).
    pub async fn take_order_deposit(
        &self,
        order_id: Uuid,
        amount: Decimal,
        tender: TenderKind,
        reference: Option<String>,
        note: Option<String>,
        cashier_id: Option<Uuid>,
    ) -> Result<OrderDeposit, EdgeError> {
        let provider = self.http_provider(tender.is_card())?;
        self.take_order_deposit_as(
            TakeDepositParams {
                order_id,
                amount,
                tender,
                reference,
                note,
                cashier_id,
            },
            provider.as_ref(),
        )
        .await
    }

    /// Refund a held deposit. Card deposits go back through
    /// `provider` first (mirroring returns); a card refund with no
    /// provider configured is an error. The row flips to
    /// `refunded`, a negative `payments` row returns the money to
    /// the till, and `deposit_paid` drops by the refunded amount.
    /// `cashier_id` is the signed-in user refunding, recorded on
    /// the outbox entry.
    pub async fn refund_order_deposit_as(
        &self,
        order_id: Uuid,
        deposit_id: Uuid,
        provider: Option<&dyn PaymentProvider>,
        cashier_id: Option<Uuid>,
    ) -> Result<OrderDeposit, EdgeError> {
        let deposit = rp_db::get_order_deposit(&self.pool, deposit_id)
            .await
            .map_err(not_found(format!("order deposit {deposit_id}")))?;
        if deposit.order_id != order_id {
            return Err(EdgeError::NotFound(format!(
                "deposit {deposit_id} is not on order {order_id}"
            )));
        }
        if deposit.status != "held" {
            return Err(EdgeError::InvalidInput(format!(
                "deposit {deposit_id} is {} — only a held deposit can be refunded",
                deposit.status
            )));
        }
        let currency = self.currency();
        let mut refund_payment: Option<PaymentResult> = None;
        if TenderKind::from_str_opt(&deposit.tender).is_some_and(TenderKind::is_card) {
            let Some(provider) = provider else {
                return Err(EdgeError::NoPaymentProvider(
                    "no payment provider configured for card refund (call Edge::set_payment_provider)"
                        .to_string(),
                ));
            };
            let result = provider
                .refund(
                    deposit.reference.as_deref().unwrap_or_default(),
                    Money::new(deposit.amount, currency),
                )
                .await?;
            if result.status != PaymentStatus::Approved {
                return Err(EdgeError::PaymentDeclined(format!(
                    "card refund declined (ref {})",
                    result.reference
                )));
            }
            refund_payment = Some(result);
        }

        let now = Utc::now();
        let mut db_tx = self.pool.begin().await.map_err(DbError::Sqlx)?;
        rp_db::set_order_deposit_status(&mut *db_tx, deposit_id, "refunded", now).await?;
        let (tender_str, reference, authorization) = match &refund_payment {
            Some(result) => (
                result.tender.as_str().to_string(),
                result.reference.clone(),
                result.authorization.clone(),
            ),
            None => (
                deposit.tender.clone(),
                deposit.reference.clone().unwrap_or_default(),
                None,
            ),
        };
        rp_db::insert_payment(
            &mut *db_tx,
            &PaymentRow {
                id: Uuid::now_v7(),
                transaction_id: order_id,
                tender: tender_str,
                amount: -deposit.amount,
                reference,
                authorization,
                created_at: now,
            },
        )
        .await?;
        // The in-transaction read sees the status flip above, so
        // the refunded deposit drops out of the total.
        let remaining = rp_db::list_deposits_for_order_exec(&mut *db_tx, order_id).await?;
        rp_db::set_transaction_deposit_paid(
            &mut *db_tx,
            order_id,
            rp_db::deposited_total(&remaining),
        )
        .await?;
        Outbox::enqueue_exec(
            &mut *db_tx,
            &OutboxEntry::new(
                self.config.store_id,
                "order_deposit",
                deposit_id,
                serde_json::json!({
                    "id": deposit_id.to_string(),
                    "order_id": order_id.to_string(),
                    "status": "refunded",
                    "refunded_by": cashier_id.map(|id| id.to_string()),
                    "resolved_at": now.to_rfc3339(),
                }),
            ),
        )
        .await?;
        db_tx.commit().await.map_err(DbError::Sqlx)?;

        let mut deposit = deposit;
        deposit.status = "refunded".to_string();
        deposit.resolved_at = Some(now);
        Ok(deposit)
    }

    /// Same as [`Edge::refund_order_deposit_as`], with the edge's
    /// configured default provider (if any) for card refunds.
    pub async fn refund_order_deposit(
        &self,
        order_id: Uuid,
        deposit_id: Uuid,
        cashier_id: Option<Uuid>,
    ) -> Result<OrderDeposit, EdgeError> {
        let provider = self.default_provider();
        self.refund_order_deposit_as(order_id, deposit_id, provider.as_deref(), cashier_id)
            .await
    }

    /// Mark a held deposit consumed against its order — the
    /// deposit is no longer a liability, but it still counts
    /// toward the order total, so `deposit_paid` does not move.
    /// Only a held deposit can be applied.
    pub async fn apply_order_deposit(
        &self,
        order_id: Uuid,
        deposit_id: Uuid,
    ) -> Result<OrderDeposit, EdgeError> {
        let deposit = rp_db::get_order_deposit(&self.pool, deposit_id)
            .await
            .map_err(not_found(format!("order deposit {deposit_id}")))?;
        if deposit.order_id != order_id {
            return Err(EdgeError::NotFound(format!(
                "deposit {deposit_id} is not on order {order_id}"
            )));
        }
        if deposit.status != "held" {
            return Err(EdgeError::InvalidInput(format!(
                "deposit {deposit_id} is {} — only a held deposit can be applied",
                deposit.status
            )));
        }
        let now = Utc::now();
        let mut db_tx = self.pool.begin().await.map_err(DbError::Sqlx)?;
        rp_db::set_order_deposit_status(&mut *db_tx, deposit_id, "applied", now).await?;
        Outbox::enqueue_exec(
            &mut *db_tx,
            &OutboxEntry::new(
                self.config.store_id,
                "order_deposit",
                deposit_id,
                serde_json::json!({
                    "id": deposit_id.to_string(),
                    "order_id": order_id.to_string(),
                    "status": "applied",
                    "resolved_at": now.to_rfc3339(),
                }),
            ),
        )
        .await?;
        db_tx.commit().await.map_err(DbError::Sqlx)?;

        let mut deposit = deposit;
        deposit.status = "applied".to_string();
        deposit.resolved_at = Some(now);
        Ok(deposit)
    }
}
