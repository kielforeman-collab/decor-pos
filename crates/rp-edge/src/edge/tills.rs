//! Till open/close and Z-report calculation.
//!
//! Extended Dec 2, 2026 (idea #4, real till close-out): the close
//! now nets payouts and petty cash into the expected cash, takes a
//! float count by denomination, keeps a retained float for
//! tomorrow, and records the bank deposit — one `till_closeouts`
//! row per closed till, written in the same transaction as the
//! till-session close so a close is never half-recorded.

use chrono::Utc;
use rp_db::TillCloseout;
use rp_db::models::TillSession;
use rp_domain::Money;
use uuid::Uuid;

use super::{Edge, money_add};
use crate::error::EdgeError;
use crate::till_closeout::{
    CloseoutInput, TillCloseoutView, closeout_view, denominations_total, till_tender_totals,
};
use crate::types::ZReport;

impl Edge {
    // --- tills --------------------------------------------------------------

    pub async fn open_till(
        &self,
        cashier_id: Uuid,
        opening_float: Money,
    ) -> Result<TillSession, EdgeError> {
        if opening_float.is_negative() {
            return Err(EdgeError::InvalidInput(
                "opening float must not be negative".to_string(),
            ));
        }
        if rp_db::open_till_for_store(&self.pool, self.config.store_id)
            .await?
            .is_some()
        {
            return Err(EdgeError::Till(
                "a till is already open for this store".to_string(),
            ));
        }
        let till = TillSession {
            id: Uuid::now_v7(),
            org_id: self.config.org_id,
            store_id: self.config.store_id,
            cashier_id,
            opened_at: Utc::now(),
            closed_at: None,
            opening_float: opening_float.amount(),
            counted_cash: None,
            expected_cash: None,
            status: "open".to_string(),
        };
        rp_db::insert_till_session(&self.pool, &till).await?;
        Ok(till)
    }

    /// Close a till with a counted-cash total only (the historic
    /// close path). The retained float defaults to the opening
    /// float (capped at the counted cash); the bank deposit is the
    /// counted cash less that float. Prefer
    /// [`Edge::close_till_detailed`] for the full close-out.
    pub async fn close_till(
        &self,
        till_id: Uuid,
        counted_cash: Money,
    ) -> Result<ZReport, EdgeError> {
        let view = self
            .close_till_detailed(
                till_id,
                CloseoutInput {
                    counted_cash,
                    denominations: Vec::new(),
                    retained_float: None,
                    notes: None,
                },
                None,
            )
            .await?;
        Ok(view.z)
    }

    /// The full close-out: float count by denomination, payouts
    /// and petty cash netted into the expected cash, a retained
    /// float for tomorrow, and the bank deposit. `closed_by` is
    /// the user closing the till; `None` records the till's
    /// cashier. The till-session close and the `till_closeouts`
    /// row commit in one transaction.
    pub async fn close_till_detailed(
        &self,
        till_id: Uuid,
        input: CloseoutInput,
        closed_by: Option<Uuid>,
    ) -> Result<TillCloseoutView, EdgeError> {
        let till = rp_db::get_till_session(&self.pool, till_id).await?;
        if till.status != "open" {
            return Err(EdgeError::Till(format!("till {till_id} is not open")));
        }
        if till.store_id != self.config.store_id {
            return Err(EdgeError::NotFound(format!("till {till_id}")));
        }
        let currency = self.currency();
        let zero = Money::zero(currency);
        if input.counted_cash.is_negative() {
            return Err(EdgeError::InvalidInput(
                "counted cash must not be negative".to_string(),
            ));
        }
        // A denomination breakdown, when given, must add up to the
        // counted total — the count is the counted cash.
        if !input.denominations.is_empty() {
            let denom_total = denominations_total(&input.denominations, currency)?;
            if denom_total.amount() != input.counted_cash.amount() {
                return Err(EdgeError::InvalidInput(format!(
                    "denomination total {} does not match counted cash {}",
                    denom_total.amount(),
                    input.counted_cash.amount()
                )));
            }
        }
        let totals = till_tender_totals(&self.pool, till_id, currency).await?;
        let payouts = rp_db::list_till_payouts(&self.pool, till_id).await?;
        let petty = rp_db::list_petty_cash_entries(&self.pool, till_id).await?;
        let mut total_payouts = zero;
        for payout in &payouts {
            total_payouts = money_add(total_payouts, Money::new(payout.amount, currency))?;
        }
        let mut total_petty_in = zero;
        let mut total_petty_out = zero;
        for entry in &petty {
            let amount = Money::new(entry.amount, currency);
            if entry.kind == "in" {
                total_petty_in = money_add(total_petty_in, amount)?;
            } else {
                total_petty_out = money_add(total_petty_out, amount)?;
            }
        }
        // Expected cash: opening float + cash sales + cash returns
        // (signed — a cash refund leaves the drawer) + petty-cash
        // ins, less payouts and petty-cash outs.
        let mut expected_cash = Money::new(till.opening_float, currency);
        expected_cash = money_add(expected_cash, totals.cash_sales)?;
        expected_cash = money_add(expected_cash, totals.cash_returns)?;
        expected_cash = money_add(expected_cash, total_petty_in)?;
        expected_cash = expected_cash.checked_sub(total_payouts)?;
        expected_cash = expected_cash.checked_sub(total_petty_out)?;
        let over_short = input.counted_cash.checked_sub(expected_cash)?;
        // Retained float: the caller's figure, else tomorrow's
        // float (the opening float, capped at what was counted —
        // a short drawer cannot retain cash it does not hold).
        let retained_float = match input.retained_float {
            Some(retained) => {
                if retained.is_negative() {
                    return Err(EdgeError::InvalidInput(
                        "retained float must not be negative".to_string(),
                    ));
                }
                if retained.amount() > input.counted_cash.amount() {
                    return Err(EdgeError::InvalidInput(
                        "retained float exceeds counted cash".to_string(),
                    ));
                }
                retained
            }
            None => {
                let opening = Money::new(till.opening_float, currency);
                if opening.amount() > input.counted_cash.amount() {
                    input.counted_cash
                } else {
                    opening
                }
            }
        };
        let bank_deposit = input.counted_cash.checked_sub(retained_float)?;
        let closed_at = Utc::now();
        let closed_by = closed_by.unwrap_or(till.cashier_id);
        let closeout = TillCloseout {
            id: Uuid::now_v7(),
            till_session_id: till_id,
            org_id: self.config.org_id,
            store_id: self.config.store_id,
            closed_by,
            opened_at: till.opened_at,
            closed_at,
            opening_float: till.opening_float,
            expected_cash: expected_cash.amount(),
            counted_cash: input.counted_cash.amount(),
            over_short: over_short.amount(),
            total_payouts: total_payouts.amount(),
            total_petty_cash_in: total_petty_in.amount(),
            total_petty_cash_out: total_petty_out.amount(),
            retained_float: retained_float.amount(),
            bank_deposit: bank_deposit.amount(),
            denominations_json: serde_json::to_value(&input.denominations)
                .expect("denomination counts serialize"),
            notes: input.notes.clone().filter(|n| !n.trim().is_empty()),
            created_at: closed_at,
        };
        let mut tx = self.pool.begin().await.map_err(rp_db::DbError::Sqlx)?;
        rp_db::close_till_session(
            &mut *tx,
            till_id,
            closed_at,
            input.counted_cash.amount(),
            expected_cash.amount(),
        )
        .await?;
        rp_db::insert_till_closeout(&mut *tx, &closeout).await?;
        tx.commit().await.map_err(rp_db::DbError::Sqlx)?;
        let payout_views = self.list_till_payouts(till_id).await?;
        Ok(closeout_view(
            &closeout,
            &totals,
            currency,
            input.denominations,
            payout_views,
            petty,
        ))
    }
}
