//! Slow-moving stock and inventory turns (decompile idea #13;
//! old app `FrmReportingSlowMovingStock` /
//! `FrmReportingInventoryTurns`).
//!
//! Two views of the same per-product facts, as of one date
//! (`as_of`, normally today):
//!
//! * **Slow-moving / dead stock** — every stocked line whose last
//!   sale is at least `slow_months` old ("slow") or at least
//!   `dead_months` old ("dead"). A line that never sold counts
//!   from the day it was first stocked. "Untouched" means no
//!   completed sale — a return puts stock back but does not make
//!   the line sell, so returns do not reset the clock. Only lines
//!   with stock on hand appear: a line with nothing on the shelf
//!   is not dead stock, it is just gone.
//! * **Inventory turns** — every stocked line's turn rate over the
//!   trailing 12 months ending `as_of`: COGS in the window
//!   divided by the average on-hand value in the window (value at
//!   the window start + value at `as_of`, halved — the same
//!   definition the KPI dashboard's overall turns use, applied
//!   per line). Sorted slowest first, so the lines tying up cash
//!   longest are on top. A stocked line that never sold turns
//!   `0`; a line with no average value has no turn rate (`None`).
//!
//! Everything is derived from the real ledgers — the append-only
//! inventory ledger for on-hand and value, completed sale / return
//! transactions for movement — never a stored balance, never
//! invented numbers. Empty sections come back as `[]` / zeros,
//! never `null`. All money is [`df_domain::Money`] — never floats.

use std::collections::BTreeMap;

use chrono::{Months, NaiveDate};
use df_domain::{Currency, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ReportError;

/// How long a stocked line has sat unsold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlowStockStatus {
    /// Sold within the slow threshold.
    Current,
    /// Last sale at least `slow_months` ago.
    Slow,
    /// Last sale at least `dead_months` ago.
    Dead,
}

/// One stocked line: dead-stock facts plus its 12-month turn rate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlowStockRow {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    /// On hand at `as_of` (ledger-derived, always > 0 here).
    pub on_hand: Decimal,
    /// On-hand value at `as_of` (ledger `delta_on_hand * unit_cost`).
    pub on_hand_value: Money,
    /// Date of the last completed sale, `None` when never sold.
    pub last_sale_date: Option<NaiveDate>,
    /// Days from the last sale (or first stocking, when never
    /// sold) to `as_of`. Always present for a stocked line.
    pub days_since_last_sale: Option<i64>,
    pub status: SlowStockStatus,
    /// Units sold in the trailing 12 months (returns subtract).
    pub qty_sold_12m: Decimal,
    /// Line revenue in the trailing 12 months.
    pub revenue_12m: Money,
    /// COGS in the trailing 12 months.
    pub cogs_12m: Money,
    /// Average on-hand value over the trailing 12 months.
    pub avg_value_12m: Money,
    /// `cogs_12m / avg_value_12m`, `None` when there is no
    /// average value to divide by.
    pub turns_12m: Option<Decimal>,
}

/// Headline numbers for the report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlowStockSummary {
    pub slow_count: u32,
    pub dead_count: u32,
    /// On-hand value of the slow lines.
    pub slow_value: Money,
    /// On-hand value of the dead lines.
    pub dead_value: Money,
    /// On-hand value of every stocked line.
    pub total_on_hand_value: Money,
    /// Overall turn rate over the trailing 12 months (total COGS
    /// / total average value), `None` when there is no average
    /// value.
    pub overall_turns_12m: Option<Decimal>,
}

/// Slow-moving stock + inventory turns for one store as of one date.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlowStockReport {
    pub store_id: Uuid,
    pub as_of: NaiveDate,
    pub slow_months: u32,
    pub dead_months: u32,
    /// Slow + dead lines only, longest-unsold first.
    pub slow_stock: Vec<SlowStockRow>,
    /// Every stocked line, slowest turn rate first.
    pub turns: Vec<SlowStockRow>,
    pub summary: SlowStockSummary,
}

impl SlowStockReport {
    /// Plain-text rendering.
    pub fn render_text(&self) -> String {
        let mut out = format!(
            "Slow-moving stock — store {} — as of {} (slow >= {} months, dead >= {} months)\n",
            self.store_id, self.as_of, self.slow_months, self.dead_months
        );
        out.push_str(&format!(
            "Summary: {} slow ({}), {} dead ({}), total on hand {}, overall turns {}\n",
            self.summary.slow_count,
            self.summary.slow_value.amount(),
            self.summary.dead_count,
            self.summary.dead_value.amount(),
            self.summary.total_on_hand_value.amount(),
            match self.summary.overall_turns_12m {
                Some(turns) => format!("{turns}x"),
                None => "—".to_string(),
            },
        ));
        out.push_str("Slow-moving / dead stock:\n");
        if self.slow_stock.is_empty() {
            out.push_str("  (none)\n");
        }
        for row in &self.slow_stock {
            out.push_str(&format!(
                "  {} ({}): {:?}, on hand {}, value {}, last sale {}, {} day(s) ago, turns {}\n",
                row.sku,
                row.name,
                row.status,
                row.on_hand,
                row.on_hand_value.amount(),
                match row.last_sale_date {
                    Some(date) => date.to_string(),
                    None => "never".to_string(),
                },
                row.days_since_last_sale.unwrap_or(0),
                match row.turns_12m {
                    Some(turns) => format!("{turns}x"),
                    None => "—".to_string(),
                },
            ));
        }
        out.push_str("Inventory turns (trailing 12 months, slowest first):\n");
        if self.turns.is_empty() {
            out.push_str("  (none)\n");
        }
        for row in &self.turns {
            out.push_str(&format!(
                "  {} ({}): on hand {}, value {}, sold {} ({}), COGS {}, turns {}\n",
                row.sku,
                row.name,
                row.on_hand,
                row.on_hand_value.amount(),
                row.qty_sold_12m,
                row.revenue_12m.amount(),
                row.cogs_12m.amount(),
                match row.turns_12m {
                    Some(turns) => format!("{turns}x"),
                    None => "—".to_string(),
                },
            ));
        }
        out
    }
}

/// One CSV field: quote when it contains a comma, quote, or newline.
fn csv_field(field: &str) -> String {
    if field.contains([',', '"', '\n']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// The slow-stock section as CSV (the actionable list: SKU, name,
/// on hand, value, last sale, days unsold, status, 12-month
/// movement and turns). The turns section is JSON-only.
pub fn render_slow_stock_csv(report: &SlowStockReport) -> String {
    let mut out = String::from(
        "sku,name,on_hand,on_hand_value,last_sale_date,days_since_last_sale,status,qty_sold_12m,revenue_12m,cogs_12m,avg_value_12m,turns_12m\n",
    );
    for row in &report.slow_stock {
        out.push_str(&format!(
            "{},{},{},{},{},{},{:?},{},{},{},{},{}\n",
            csv_field(&row.sku),
            csv_field(&row.name),
            row.on_hand,
            row.on_hand_value.amount(),
            match row.last_sale_date {
                Some(date) => date.to_string(),
                None => String::new(),
            },
            match row.days_since_last_sale {
                Some(days) => days.to_string(),
                None => String::new(),
            },
            row.status,
            row.qty_sold_12m,
            row.revenue_12m.amount(),
            row.cogs_12m.amount(),
            row.avg_value_12m.amount(),
            match row.turns_12m {
                Some(turns) => turns.to_string(),
                None => String::new(),
            },
        ));
    }
    out
}

/// Compute the slow-moving stock + inventory turns report for one
/// store as of `as_of`. Requires `1 <= slow_months < dead_months
/// <= 120`.
pub async fn slow_stock_report(
    pool: &df_db::AnyPool,
    org_id: Uuid,
    store_id: Uuid,
    as_of: NaiveDate,
    slow_months: u32,
    dead_months: u32,
    currency: Currency,
) -> Result<SlowStockReport, ReportError> {
    if slow_months < 1 || slow_months >= dead_months || dead_months > 120 {
        return Err(ReportError::InvalidInput(format!(
            "slow-moving stock needs 1 <= slow_months ({slow_months}) < dead_months ({dead_months}) <= 120"
        )));
    }
    // Calendar-month cutoffs: a sale on the cutoff date itself is
    // still within the threshold (only strictly older counts).
    let slow_cutoff = as_of
        .checked_sub_months(Months::new(slow_months))
        .unwrap_or(as_of);
    let dead_cutoff = as_of
        .checked_sub_months(Months::new(dead_months))
        .unwrap_or(as_of);
    let window_start = as_of.checked_sub_months(Months::new(12)).unwrap_or(as_of);
    let window_start_value_date = window_start.pred_opt().unwrap_or(window_start);

    let products = df_db::list_products_for_org(pool, org_id).await?;
    let entries = df_db::list_inventory_entries_for_store(pool, store_id).await?;

    // --- per-product ledger facts (entries on or before as_of) -------
    #[derive(Default)]
    struct LedgerFacts {
        on_hand: Decimal,
        first_stocked: Option<NaiveDate>,
        // value_at(as_of) and value_at(window start - 1 day).
        value_end: Decimal,
        value_start: Decimal,
    }
    let mut ledger: BTreeMap<Uuid, LedgerFacts> = BTreeMap::new();
    for entry in &entries {
        let date = entry.created_at.date_naive();
        if date > as_of {
            continue;
        }
        let facts = ledger.entry(entry.product_id).or_default();
        facts.on_hand += entry.delta_on_hand;
        facts.first_stocked = Some(match facts.first_stocked {
            Some(first) => first.min(date),
            None => date,
        });
        let value = entry.delta_on_hand * entry.unit_cost;
        facts.value_end += value;
        if date <= window_start_value_date {
            facts.value_start += value;
        }
    }

    // --- per-product sales facts ---------------------------------------
    #[derive(Default)]
    struct SalesFacts {
        last_sale_date: Option<NaiveDate>,
        qty_sold: Decimal,
        revenue: Decimal,
        cogs: Decimal,
    }
    let mut sales: BTreeMap<Uuid, SalesFacts> = BTreeMap::new();
    let transactions = df_db::list_transactions_for_store(pool, store_id).await?;
    for tx in &transactions {
        if tx.status != "completed" {
            continue;
        }
        let is_sale = tx.doc_type == "sale";
        let is_return = tx.doc_type == "return";
        if !is_sale && !is_return {
            continue;
        }
        let date = tx.created_at.date_naive();
        for line in df_db::list_transaction_lines(pool, tx.id).await? {
            let facts = sales.entry(line.product_id).or_default();
            if is_sale && date <= as_of {
                facts.last_sale_date = Some(match facts.last_sale_date {
                    Some(last) => last.max(date),
                    None => date,
                });
            }
            if date >= window_start && date <= as_of {
                let line_cogs = (line.base_unit_cost + line.tint_unit_cost) * line.qty;
                facts.qty_sold += line.qty;
                facts.revenue += line.line_total - line.discount_amount;
                facts.cogs += line_cogs;
            }
        }
    }

    // --- one row per stocked line --------------------------------------
    let mut rows: Vec<SlowStockRow> = Vec::new();
    for product in &products {
        let Some(facts) = ledger.get(&product.id) else {
            continue;
        };
        if facts.on_hand <= Decimal::ZERO {
            continue;
        }
        let sales_facts = sales.get(&product.id);
        let last_sale_date = sales_facts.and_then(|f| f.last_sale_date);
        let untouched_since = last_sale_date.or(facts.first_stocked);
        let days_since_last_sale = untouched_since.map(|since| (as_of - since).num_days());
        let status = match untouched_since {
            Some(since) if since <= dead_cutoff => SlowStockStatus::Dead,
            Some(since) if since <= slow_cutoff => SlowStockStatus::Slow,
            _ => SlowStockStatus::Current,
        };
        let qty_sold_12m = sales_facts.map(|f| f.qty_sold).unwrap_or_default();
        let revenue_12m = sales_facts.map(|f| f.revenue).unwrap_or_default();
        let cogs_12m = sales_facts.map(|f| f.cogs).unwrap_or_default();
        let avg_value_12m = (facts.value_start + facts.value_end) / Decimal::from(2);
        let turns_12m = if avg_value_12m > Decimal::ZERO {
            Some(
                cogs_12m
                    .checked_div(avg_value_12m)
                    .map(|ratio| ratio.normalize())
                    .unwrap_or(Decimal::ZERO),
            )
        } else {
            None
        };
        rows.push(SlowStockRow {
            product_id: product.id,
            sku: product.sku.clone(),
            name: product.name.clone(),
            on_hand: facts.on_hand,
            on_hand_value: Money::new(facts.value_end, currency),
            last_sale_date,
            days_since_last_sale,
            status,
            qty_sold_12m,
            revenue_12m: Money::new(revenue_12m, currency),
            cogs_12m: Money::new(cogs_12m, currency),
            avg_value_12m: Money::new(avg_value_12m, currency),
            turns_12m,
        });
    }

    // Slow + dead, longest-unsold first (then most value tied up).
    let mut slow_stock: Vec<SlowStockRow> = rows
        .iter()
        .filter(|row| row.status != SlowStockStatus::Current)
        .cloned()
        .collect();
    slow_stock.sort_by(|a, b| {
        b.days_since_last_sale
            .unwrap_or(0)
            .cmp(&a.days_since_last_sale.unwrap_or(0))
            .then(b.on_hand_value.amount().cmp(&a.on_hand_value.amount()))
            .then(a.sku.cmp(&b.sku))
    });

    // Every stocked line, slowest turn rate first (no rate sorts last).
    let mut turns: Vec<SlowStockRow> = rows;
    turns.sort_by(|a, b| {
        match (a.turns_12m, b.turns_12m) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then(a.sku.cmp(&b.sku))
    });

    let mut slow_count = 0u32;
    let mut dead_count = 0u32;
    let mut slow_value = Decimal::ZERO;
    let mut dead_value = Decimal::ZERO;
    let mut total_on_hand_value = Decimal::ZERO;
    let mut total_cogs = Decimal::ZERO;
    let mut total_avg_value = Decimal::ZERO;
    for row in &turns {
        total_on_hand_value += row.on_hand_value.amount();
        total_cogs += row.cogs_12m.amount();
        total_avg_value += row.avg_value_12m.amount();
    }
    for row in &slow_stock {
        match row.status {
            SlowStockStatus::Slow => {
                slow_count += 1;
                slow_value += row.on_hand_value.amount();
            }
            SlowStockStatus::Dead => {
                dead_count += 1;
                dead_value += row.on_hand_value.amount();
            }
            SlowStockStatus::Current => {}
        }
    }
    let overall_turns_12m = if total_avg_value > Decimal::ZERO {
        Some(
            total_cogs
                .checked_div(total_avg_value)
                .map(|ratio| ratio.normalize())
                .unwrap_or(Decimal::ZERO),
        )
    } else {
        None
    };

    Ok(SlowStockReport {
        store_id,
        as_of,
        slow_months,
        dead_months,
        slow_stock,
        turns,
        summary: SlowStockSummary {
            slow_count,
            dead_count,
            slow_value: Money::new(slow_value, currency),
            dead_value: Money::new(dead_value, currency),
            total_on_hand_value: Money::new(total_on_hand_value, currency),
            overall_turns_12m,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_pool;
    use chrono::{TimeZone, Utc};
    use df_db::models::{
        InventoryLedgerEntry, Organization, Product, Store, Transaction, TransactionLine,
    };
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn at(year: i32, month: u32, day: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, 12, 0, 0).unwrap()
    }

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    async fn seed_org_store(pool: &df_db::AnyPool) -> (Uuid, Uuid) {
        let org_id = Uuid::from_u128(0x2000);
        let store_id = Uuid::from_u128(0x1000);
        df_db::insert_organization(
            pool,
            &Organization {
                id: org_id,
                name: "Test Paint Co".to_string(),
                default_currency: "USD".to_string(),
                enabled_modules: serde_json::json!({}),
                settings_json: serde_json::json!({}),
                created_at: Utc::now(),
            },
        )
        .await
        .unwrap();
        df_db::insert_store(
            pool,
            &Store {
                id: store_id,
                org_id,
                code: "MAIN".to_string(),
                name: "Main Store".to_string(),
                country_code: "US".to_string(),
                region_code: "CA".to_string(),
                postal_code: "90210".to_string(),
                currency: "USD".to_string(),
                tax_zone_id: Uuid::now_v7(),
                timezone: "America/Los_Angeles".to_string(),
                is_warehouse: false,
            },
        )
        .await
        .unwrap();
        (org_id, store_id)
    }

    fn product(org_id: Uuid, id: Uuid, sku: &str) -> Product {
        Product {
            id,
            org_id,
            sku: sku.to_string(),
            manufacturer_code: None,
            name: sku.to_string(),
            department_id: Uuid::now_v7(),
            class_id: None,
            product_line_id: None,
            primary_vendor_id: None,
            product_type: "stock".to_string(),
            base_uom: "ea".to_string(),
            list_price: dec("100.0000"),
            standard_cost: dec("50.0000"),
            avg_cost: dec("50.0000"),
            min_margin_pct: None,
            sheen: None,
            paint_base_code: None,
            container_volume_ml: None,
            eco_fee_category: None,
            tax_class_id: Uuid::now_v7(),
            prompt_template_id: None,
            upc: None,
            category: None,
            line_code: None,
            color_name: None,
            size_code: None,
            source_metadata: None,
            is_active: true,
            map: None,
            msrp: None,
        }
    }

    async fn stock(
        pool: &df_db::AnyPool,
        org_id: Uuid,
        store_id: Uuid,
        product_id: Uuid,
        qty: &str,
        cost: &str,
        when: chrono::DateTime<Utc>,
    ) {
        df_db::insert_inventory_delta(
            pool,
            &InventoryLedgerEntry {
                id: Uuid::now_v7(),
                org_id,
                store_id,
                product_id,
                lot_number: None,
                delta_on_hand: dec(qty),
                delta_committed: Decimal::ZERO,
                delta_on_order: Decimal::ZERO,
                delta_in_transit: Decimal::ZERO,
                unit_cost: dec(cost),
                reason_type: "receipt".to_string(),
                reference_id: Uuid::now_v7(),
                created_at: when,
            },
        )
        .await
        .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    async fn sale(
        pool: &df_db::AnyPool,
        org_id: Uuid,
        store_id: Uuid,
        product_id: Uuid,
        qty: &str,
        price: &str,
        cost: &str,
        when: chrono::DateTime<Utc>,
    ) {
        let tx_id = Uuid::now_v7();
        let qty_dec = dec(qty);
        df_db::insert_transaction(
            pool,
            &Transaction {
                id: tx_id,
                org_id,
                store_id,
                till_session_id: None,
                doc_number: format!("TX-{}", Uuid::now_v7()),
                doc_type: "sale".to_string(),
                status: "completed".to_string(),
                customer_id: None,
                job_id: None,
                po_number: None,
                salesperson_id: None,
                cashier_id: None,
                currency: "USD".to_string(),
                subtotal: dec(price) * qty_dec,
                tax_total: Decimal::ZERO,
                eco_fee_total: Decimal::ZERO,
                pos_fee_total: Decimal::ZERO,
                grand_total: dec(price) * qty_dec,
                deposit_paid: Decimal::ZERO,
                fulfillment_mode: "counter".to_string(),
                scheduled_at: None,
                completed_at: Some(when),
                created_at: when,
                job_name: None,
            },
        )
        .await
        .unwrap();
        df_db::insert_transaction_line(
            pool,
            &TransactionLine {
                id: Uuid::now_v7(),
                transaction_id: tx_id,
                line_no: 1,
                product_id,
                description: "line".to_string(),
                qty: qty_dec,
                uom_code: "ea".to_string(),
                unit_price: dec(price),
                base_unit_cost: dec(cost),
                tint_unit_cost: Decimal::ZERO,
                discount_amount: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                eco_fee_amount: Decimal::ZERO,
                line_total: dec(price) * qty_dec,
                tint_formula_id: None,
                prompts_json: serde_json::json!({}),
                vertical_spec_json: serde_json::json!({}),
                linked_po_line_id: None,
                fulfilled_qty: qty_dec,
            },
        )
        .await
        .unwrap();
        // The sale itself moves stock out of the ledger.
        df_db::insert_inventory_delta(
            pool,
            &InventoryLedgerEntry {
                id: Uuid::now_v7(),
                org_id,
                store_id,
                product_id,
                lot_number: None,
                delta_on_hand: -qty_dec,
                delta_committed: Decimal::ZERO,
                delta_on_order: Decimal::ZERO,
                delta_in_transit: Decimal::ZERO,
                unit_cost: dec(cost),
                reason_type: "sale".to_string(),
                reference_id: tx_id,
                created_at: when,
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn slow_stock_classifies_dead_slow_and_current_and_computes_turns() {
        let pool = test_pool().await;
        let (org_id, store_id) = seed_org_store(&pool).await;
        let as_of = date(2026, 12, 2);
        let dead = Uuid::from_u128(0x3000);
        let slow = Uuid::from_u128(0x3001);
        let current = Uuid::from_u128(0x3002);
        let gone = Uuid::from_u128(0x3003);
        for (id, sku) in [
            (dead, "DEAD-1"),
            (slow, "SLOW-1"),
            (current, "CURR-1"),
            (gone, "GONE-1"),
        ] {
            df_db::insert_product(&pool, &product(org_id, id, sku))
                .await
                .unwrap();
        }
        // DEAD: stocked Jan 2025, never sold — 5 on hand @ 40.
        stock(
            &pool,
            org_id,
            store_id,
            dead,
            "5",
            "40.0000",
            at(2025, 1, 10),
        )
        .await;
        // SLOW: stocked Jun 2025 (5 @ 50), sold 2 @ 100 on Mar 1
        // 2026 — 3 on hand @ 50, last sale 9 months before as_of.
        stock(
            &pool,
            org_id,
            store_id,
            slow,
            "5",
            "50.0000",
            at(2025, 6, 1),
        )
        .await;
        sale(
            &pool,
            org_id,
            store_id,
            slow,
            "2",
            "100.0000",
            "50.0000",
            at(2026, 3, 1),
        )
        .await;
        // CURR: stocked Nov 2026 (14 @ 20), sold 4 @ 60 on Nov 20
        // 2026 — 10 on hand @ 20, last sale 12 days before as_of.
        stock(
            &pool,
            org_id,
            store_id,
            current,
            "14",
            "20.0000",
            at(2026, 11, 1),
        )
        .await;
        sale(
            &pool,
            org_id,
            store_id,
            current,
            "4",
            "60.0000",
            "20.0000",
            at(2026, 11, 20),
        )
        .await;
        // GONE: stocked and fully sold long ago — on hand 0, so it
        // must not appear in either section.
        stock(
            &pool,
            org_id,
            store_id,
            gone,
            "2",
            "30.0000",
            at(2025, 2, 1),
        )
        .await;
        sale(
            &pool,
            org_id,
            store_id,
            gone,
            "2",
            "90.0000",
            "30.0000",
            at(2025, 2, 15),
        )
        .await;

        let report = slow_stock_report(&pool, org_id, store_id, as_of, 6, 12, Currency::Usd)
            .await
            .unwrap();
        assert_eq!(report.as_of, as_of);
        assert_eq!(report.slow_months, 6);
        assert_eq!(report.dead_months, 12);

        // Slow section: dead first (longest unsold), then slow.
        assert_eq!(report.slow_stock.len(), 2);
        let dead_row = &report.slow_stock[0];
        assert_eq!(dead_row.sku, "DEAD-1");
        assert_eq!(dead_row.status, SlowStockStatus::Dead);
        assert_eq!(dead_row.last_sale_date, None);
        assert_eq!(dead_row.days_since_last_sale, Some(691));
        assert_eq!(dead_row.on_hand, dec("5"));
        assert_eq!(dead_row.on_hand_value.amount(), dec("200.0000"));
        assert_eq!(dead_row.qty_sold_12m, Decimal::ZERO);
        assert_eq!(dead_row.turns_12m, Some(dec("0")));
        let slow_row = &report.slow_stock[1];
        assert_eq!(slow_row.sku, "SLOW-1");
        assert_eq!(slow_row.status, SlowStockStatus::Slow);
        assert_eq!(slow_row.last_sale_date, Some(date(2026, 3, 1)));
        assert_eq!(slow_row.days_since_last_sale, Some(276));
        assert_eq!(slow_row.on_hand, dec("3"));
        assert_eq!(slow_row.on_hand_value.amount(), dec("150.0000"));
        assert_eq!(slow_row.qty_sold_12m, dec("2"));
        assert_eq!(slow_row.revenue_12m.amount(), dec("200.0000"));
        assert_eq!(slow_row.cogs_12m.amount(), dec("100.0000"));
        // avg value: (250 at Dec 1 2025 + 150 at as_of) / 2 = 200.
        assert_eq!(slow_row.avg_value_12m.amount(), dec("200.0000"));
        assert_eq!(slow_row.turns_12m, Some(dec("0.5")));

        // Turns section: every stocked line, slowest first.
        assert_eq!(report.turns.len(), 3);
        assert_eq!(report.turns[0].sku, "DEAD-1");
        assert_eq!(report.turns[1].sku, "SLOW-1");
        assert_eq!(report.turns[2].sku, "CURR-1");
        let curr_row = &report.turns[2];
        assert_eq!(curr_row.status, SlowStockStatus::Current);
        assert_eq!(curr_row.last_sale_date, Some(date(2026, 11, 20)));
        assert_eq!(curr_row.days_since_last_sale, Some(12));
        assert_eq!(curr_row.qty_sold_12m, dec("4"));
        assert_eq!(curr_row.revenue_12m.amount(), dec("240.0000"));
        assert_eq!(curr_row.cogs_12m.amount(), dec("80.0000"));
        // avg value: (0 at Dec 1 2025 + 200 at as_of) / 2 = 100.
        assert_eq!(curr_row.avg_value_12m.amount(), dec("100.0000"));
        assert_eq!(curr_row.turns_12m, Some(dec("0.8")));

        // Summary: 1 slow ($150), 1 dead ($200), $550 on hand.
        assert_eq!(report.summary.slow_count, 1);
        assert_eq!(report.summary.dead_count, 1);
        assert_eq!(report.summary.slow_value.amount(), dec("150.0000"));
        assert_eq!(report.summary.dead_value.amount(), dec("200.0000"));
        assert_eq!(report.summary.total_on_hand_value.amount(), dec("550.0000"));
        // Overall turns: COGS 180 / avg value 500 = 0.36.
        assert_eq!(report.summary.overall_turns_12m, Some(dec("0.36")));

        let text = report.render_text();
        assert!(text.contains("DEAD-1"));
        assert!(text.contains("SLOW-1"));
        assert!(text.contains("overall turns 0.36x"));
        let csv = render_slow_stock_csv(&report);
        assert!(csv.starts_with("sku,name,on_hand,"));
        assert!(csv.contains("DEAD-1"));
        assert!(csv.contains("SLOW-1"));
        assert!(!csv.contains("CURR-1"));
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["slow_stock"].as_array().unwrap().len(), 2);
        assert_eq!(json["turns"].as_array().unwrap().len(), 3);
        assert_eq!(json["slow_stock"][0]["status"], "dead");
    }

    #[tokio::test]
    async fn slow_stock_empty_store_is_empty_not_null() {
        let pool = test_pool().await;
        let (org_id, store_id) = seed_org_store(&pool).await;
        let report = slow_stock_report(
            &pool,
            org_id,
            store_id,
            date(2026, 12, 2),
            6,
            12,
            Currency::Usd,
        )
        .await
        .unwrap();
        assert!(report.slow_stock.is_empty());
        assert!(report.turns.is_empty());
        assert_eq!(report.summary.slow_count, 0);
        assert_eq!(report.summary.dead_count, 0);
        assert_eq!(report.summary.total_on_hand_value.amount(), Decimal::ZERO);
        assert_eq!(report.summary.overall_turns_12m, None);
    }

    #[tokio::test]
    async fn slow_stock_rejects_bad_thresholds() {
        let pool = test_pool().await;
        let (org_id, store_id) = seed_org_store(&pool).await;
        let as_of = date(2026, 12, 2);
        for (slow, dead) in [(0, 12), (6, 6), (12, 6), (6, 121)] {
            let err = slow_stock_report(&pool, org_id, store_id, as_of, slow, dead, Currency::Usd)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("slow_months"));
        }
    }
}
