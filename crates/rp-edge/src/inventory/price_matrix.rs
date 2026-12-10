//! Price-list matrix (decompile idea #17) + bulk cost/price
//! updates (idea #11, folded in per Kiel).
//!
//! The matrix is products × the four seeded price levels. Level
//! prices are computed through the existing engine
//! ([`rp_domain::pricing::evaluate_price`]) — the matrix never
//! prices anything itself — so the till and the matrix can never
//! disagree about what a level costs.
//!
//! # Price Basis
//!
//! The old app stored a Price Basis per level. The engine has no
//! stored basis concept: a level's price comes from the winning
//! matrix rule for that level, so the basis is *derived* from that
//! rule and shown as such — `"List price"` when no rule matches
//! (Retail), `"20% off list"` for the seeded Gold rule, and so on.
//! No new table or column is invented for a basis the engine
//! would ignore.
//!
//! # Min-margin guardrail
//!
//! Inline edits and bulk updates reuse the bulk-rule guardrail
//! ([`super::pricing::price_below_floor`]): a level's *pre-floor*
//! price (before the engine clamps it to a floor) must not fall
//! below its floor — the winning rule's `min_margin_floor`, or
//! the product's own `min_margin_pct`, which applies to every
//! level. One exception keeps the guardrail usable on a catalog
//! whose baseline already sits below a floor (a discounted level
//! often does): an edit is allowed when the level was already
//! below its floor, as long as it does not make the margin worse.
//! The till price shown is always the engine's (possibly clamped)
//! price, flagged with `floor_applied`.

use chrono::Utc;
use rp_db::models::{PriceLevel, Product};
use rp_db::{ProductPageFilter, SingleProductUpdate};
use rp_domain::pricing::{PricingInput, PricingRule, evaluate_price, winning_rule};
use rp_domain::{Currency, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;
use crate::inventory::pricing::price_below_floor;

/// Filters for one matrix page. `page` is 1-based; `page_size`
/// clamps to 1..=100 (default 25) so one page can never dump the
/// whole catalog into the browser.
#[derive(Debug, Clone, PartialEq)]
pub struct MatrixFilter {
    pub q: Option<String>,
    pub category: Option<String>,
    pub line_code: Option<String>,
    pub manufacturer_code: Option<String>,
    pub page: i64,
    pub page_size: i64,
}

impl MatrixFilter {
    pub fn normalised(&self) -> Self {
        Self {
            q: self.q.clone(),
            category: self.category.clone(),
            line_code: self.line_code.clone(),
            manufacturer_code: self.manufacturer_code.clone(),
            page: self.page.max(1),
            page_size: self.page_size.clamp(1, 100),
        }
    }

    fn to_page_filter(&self) -> ProductPageFilter {
        ProductPageFilter {
            q: self.q.clone(),
            category: self.category.clone(),
            line_code: self.line_code.clone(),
            manufacturer_code: self.manufacturer_code.clone(),
        }
    }
}

/// One level's computed price for one product.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LevelPrice {
    pub price_level_id: Uuid,
    pub code: String,
    pub name: String,
    /// Derived from the winning rule (see the module docs) —
    /// `"List price"`, `"20% off list"`, `"Cost + 50%"`, ...
    pub price_basis: String,
    /// The price the till charges (the engine outcome — clamped
    /// to the floor when `floor_applied` is set).
    pub price: Decimal,
    /// Gross margin percent of `price` against standard cost.
    pub margin_pct: Option<Decimal>,
    /// The winning rule, or `None` when list price is used.
    pub rule_id: Option<Uuid>,
    /// True when the engine clamped the price up to a floor.
    pub floor_applied: bool,
    /// The winning rule's floor, when it has one.
    pub min_margin_floor: Option<Decimal>,
}

/// One matrix row: a product with its cost, list price and one
/// computed price per level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceMatrixRow {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    pub category: Option<String>,
    pub line_code: Option<String>,
    pub manufacturer_code: Option<String>,
    pub base_uom: String,
    pub list_price: Decimal,
    pub standard_cost: Decimal,
    pub min_margin_pct: Option<Decimal>,
    pub levels: Vec<LevelPrice>,
}

/// One page of matrix rows plus the total matching row count
/// (before paging).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceMatrixPage {
    pub rows: Vec<PriceMatrixRow>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

/// Inline edit of one product's list price / standard cost.
/// At least one field must be present; absent fields keep their
/// stored value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatrixProductUpdate {
    #[serde(default)]
    pub list_price: Option<Decimal>,
    #[serde(default)]
    pub standard_cost: Option<Decimal>,
}

/// One `%` / fixed-amount change, applied to cost and/or list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceChange {
    /// `"percent"` (`value` is percent points, e.g. `5` = +5%)
    /// or `"amount"` (a fixed money delta, e.g. `1.50`).
    pub kind: String,
    pub value: Decimal,
}

/// A bulk cost/price update (idea #11): the same filters as the
/// matrix page, or an explicit `product_ids` list, plus a change
/// to cost and/or list. At least one change is required. At most
/// 10,000 products (the GUI import cap) — narrow the filters
/// when the set is larger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BulkMatrixUpdateRequest {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub line_code: Option<String>,
    #[serde(default)]
    pub manufacturer_code: Option<String>,
    #[serde(default)]
    pub product_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub cost_change: Option<PriceChange>,
    #[serde(default)]
    pub list_change: Option<PriceChange>,
}

/// One preview sample: the row before and after the bulk change.
/// `skip_reason` is set when the row would be skipped on apply
/// (negative result or the min-margin guardrail).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BulkMatrixSample {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    pub old_cost: Decimal,
    pub new_cost: Decimal,
    pub old_list: Decimal,
    pub new_list: Decimal,
    pub levels_before: Vec<LevelPrice>,
    pub levels_after: Vec<LevelPrice>,
    pub skip_reason: Option<String>,
}

/// A bulk-update preview: how many rows the filters match, plus
/// up to 5 samples. Nothing is written by a preview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BulkMatrixPreview {
    pub affected_count: usize,
    pub samples: Vec<BulkMatrixSample>,
}

/// One row the bulk apply skipped, with its reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BulkMatrixSkipped {
    pub product_id: Uuid,
    pub sku: String,
    pub reason: String,
}

/// A bulk-update result: rows updated, rows skipped (one bad row
/// never fails the batch, mirroring the GUI product import).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BulkMatrixResult {
    pub updated: usize,
    pub skipped: Vec<BulkMatrixSkipped>,
}

/// The levels + rules a matrix computation needs, loaded once per
/// call so a page prices every row against the same snapshot.
struct MatrixContext {
    levels: Vec<PriceLevel>,
    rules: Vec<PricingRule>,
}

fn price_basis_for(rule: Option<&PricingRule>) -> String {
    match rule {
        None => "List price".to_string(),
        Some(rule) => match rule.calc_method {
            rp_domain::pricing::CalcMethod::Fixed => {
                format!("Fixed {}", rule.calc_value)
            }
            rp_domain::pricing::CalcMethod::PctOffList => {
                format!("{}% off list", rule.calc_value)
            }
            rp_domain::pricing::CalcMethod::MarkupCost => {
                format!("Cost + {}%", rule.calc_value)
            }
            rp_domain::pricing::CalcMethod::TargetGm => {
                format!("Target margin {}%", rule.calc_value)
            }
        },
    }
}

/// One level's pre-floor price and the floors that guard it.
/// The pre-floor price (from the winning rule's computed price,
/// before the engine clamps it) is what the guardrail judges —
/// the clamped till price can never sit below a floor by
/// construction, so judging it would reject nothing.
struct LevelGuard {
    name: String,
    pre_floor_price: Money,
    floors: Vec<Decimal>,
}

fn level_guards(
    ctx: &MatrixContext,
    currency: Currency,
    product: &Product,
    list_price: Decimal,
    cost: Decimal,
) -> Vec<LevelGuard> {
    let today = Utc::now().date_naive();
    let list = Money::new(list_price, currency);
    let money_cost = Money::new(cost, currency);
    ctx.levels
        .iter()
        .map(|level| {
            let input = PricingInput {
                list_price: list,
                cost: money_cost,
                qty: Decimal::ONE,
                customer_id: None,
                job_id: None,
                price_level_id: Some(level.id),
                product_id: Some(product.id),
                product_line_id: product.product_line_id,
                class_id: product.class_id,
                department_id: Some(product.department_id),
                vendor_id: product.primary_vendor_id,
                on: today,
            };
            let rule = winning_rule(&ctx.rules, &input);
            let pre_floor_price = rule
                .and_then(|rule| rule.compute_price(&input))
                .unwrap_or(list);
            let mut floors = Vec::new();
            if let Some(floor) = rule.and_then(|rule| rule.min_margin_floor) {
                floors.push(floor);
            }
            if let Some(floor) = product.min_margin_pct {
                floors.push(floor);
            }
            LevelGuard {
                name: level.name.clone(),
                pre_floor_price,
                floors,
            }
        })
        .collect()
}

/// True when the after-edit price violates a floor that the
/// before-edit price did not already violate worse: below the
/// floor (judged by the shared [`price_below_floor`]) *and* a
/// worse margin than before. A level already below its floor
/// stays editable as long as the edit does not push it further
/// down (see the module docs).
fn margin_worsens_below_floor(
    before_price: Money,
    before_cost: Money,
    after_price: Money,
    after_cost: Money,
    floor: Decimal,
) -> bool {
    if !price_below_floor(after_price, after_cost, floor) {
        return false;
    }
    let before_margin = before_price.margin_pct(before_cost).ok().flatten();
    let after_margin = after_price.margin_pct(after_cost).ok().flatten();
    match (before_margin, after_margin) {
        (Some(before), Some(after)) => after < before,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// The guardrail rejection for new cost/list values, if any.
/// Compares the pre-floor margin per level before and after.
fn guardrail_rejection(
    ctx: &MatrixContext,
    currency: Currency,
    product: &Product,
    old_list: Decimal,
    old_cost: Decimal,
    new_list: Decimal,
    new_cost: Decimal,
) -> Option<String> {
    let before = level_guards(ctx, currency, product, old_list, old_cost);
    let after = level_guards(ctx, currency, product, new_list, new_cost);
    let old_cost_money = Money::new(old_cost, currency);
    let new_cost_money = Money::new(new_cost, currency);
    for (before, after) in before.iter().zip(after.iter()) {
        for floor in &after.floors {
            if margin_worsens_below_floor(
                before.pre_floor_price,
                old_cost_money,
                after.pre_floor_price,
                new_cost_money,
                *floor,
            ) {
                let margin = match after
                    .pre_floor_price
                    .margin_pct(new_cost_money)
                    .ok()
                    .flatten()
                {
                    Some(margin) => format!("{margin}%"),
                    None => "a zero price".to_string(),
                };
                return Some(format!(
                    "{} margin would fall to {} which is below its min-margin floor of {}%",
                    after.name, margin, floor
                ));
            }
        }
    }
    None
}

fn apply_change(old: Decimal, change: &PriceChange) -> Result<Decimal, EdgeError> {
    match change.kind.as_str() {
        "percent" => {
            if change.value <= Decimal::from(-100) {
                return Err(EdgeError::InvalidInput(format!(
                    "percent change {} must be greater than -100",
                    change.value
                )));
            }
            Ok(old * (Decimal::ONE + change.value / Decimal::from(100)))
        }
        "amount" => Ok(old + change.value),
        other => Err(EdgeError::InvalidInput(format!(
            "unknown price change kind: {other:?} (want \"percent\" or \"amount\")"
        ))),
    }
}

impl Edge {
    async fn matrix_context(&self) -> Result<MatrixContext, EdgeError> {
        let levels = rp_db::list_price_levels(self.pool(), self.config().org_id).await?;
        let rules = rp_db::list_pricing_rules(self.pool(), self.config().org_id)
            .await?
            .into_iter()
            .filter_map(|row| row.to_domain().ok())
            .collect();
        Ok(MatrixContext { levels, rules })
    }

    fn matrix_row(ctx: &MatrixContext, currency: Currency, product: &Product) -> PriceMatrixRow {
        let today = Utc::now().date_naive();
        let list = Money::new(product.list_price, currency);
        let cost = Money::new(product.standard_cost, currency);
        let levels = ctx
            .levels
            .iter()
            .map(|level| {
                let input = PricingInput {
                    list_price: list,
                    cost,
                    qty: Decimal::ONE,
                    customer_id: None,
                    job_id: None,
                    price_level_id: Some(level.id),
                    product_id: Some(product.id),
                    product_line_id: product.product_line_id,
                    class_id: product.class_id,
                    department_id: Some(product.department_id),
                    vendor_id: product.primary_vendor_id,
                    on: today,
                };
                let rule = winning_rule(&ctx.rules, &input);
                let outcome = evaluate_price(&ctx.rules, &input);
                LevelPrice {
                    price_level_id: level.id,
                    code: level.code.clone(),
                    name: level.name.clone(),
                    price_basis: price_basis_for(rule),
                    price: outcome.unit_price.amount(),
                    margin_pct: outcome.unit_price.margin_pct(cost).ok().flatten(),
                    rule_id: outcome.rule_id,
                    floor_applied: outcome.floor_applied,
                    min_margin_floor: rule.and_then(|rule| rule.min_margin_floor),
                }
            })
            .collect();
        PriceMatrixRow {
            product_id: product.id,
            sku: product.sku.clone(),
            name: product.name.clone(),
            category: product.category.clone(),
            line_code: product.line_code.clone(),
            manufacturer_code: product.manufacturer_code.clone(),
            base_uom: product.base_uom.clone(),
            list_price: product.list_price,
            standard_cost: product.standard_cost,
            min_margin_pct: product.min_margin_pct,
            levels,
        }
    }

    /// One page of the price-list matrix: products × price
    /// levels, with the server doing the paging so the catalog
    /// stays usable at 2,771+ rows.
    pub async fn price_matrix(&self, filter: MatrixFilter) -> Result<PriceMatrixPage, EdgeError> {
        let filter = filter.normalised();
        let ctx = self.matrix_context().await?;
        let (products, total) = rp_db::list_products_page(
            self.pool(),
            self.config().org_id,
            &filter.to_page_filter(),
            filter.page,
            filter.page_size,
        )
        .await?;
        let currency = self.currency();
        Ok(PriceMatrixPage {
            rows: products
                .iter()
                .map(|product| Self::matrix_row(&ctx, currency, product))
                .collect(),
            total,
            page: filter.page,
            page_size: filter.page_size,
        })
    }

    /// Inline edit of one product's list price / standard cost
    /// from the matrix. The min-margin guardrail (rule floors +
    /// the product's own `min_margin_pct`) is checked on the new
    /// values before anything is written; a rejection fails the
    /// edit with no change. The write itself reuses the
    /// single-product update (which also resets `avg_cost` to the
    /// new standard cost).
    pub async fn update_matrix_product(
        &self,
        product_id: Uuid,
        update: MatrixProductUpdate,
    ) -> Result<PriceMatrixRow, EdgeError> {
        if update.list_price.is_none() && update.standard_cost.is_none() {
            return Err(EdgeError::InvalidInput(
                "matrix product update needs a list_price or standard_cost".to_string(),
            ));
        }
        let product = rp_db::get_product(self.pool(), product_id).await?;
        if product.org_id != self.config().org_id {
            return Err(EdgeError::NotFound(format!("product {product_id}")));
        }
        let new_list = update.list_price.unwrap_or(product.list_price);
        let new_cost = update.standard_cost.unwrap_or(product.standard_cost);
        if new_list < Decimal::ZERO {
            return Err(EdgeError::InvalidInput(
                "list_price must not be negative".to_string(),
            ));
        }
        if new_cost < Decimal::ZERO {
            return Err(EdgeError::InvalidInput(
                "standard_cost must not be negative".to_string(),
            ));
        }
        let ctx = self.matrix_context().await?;
        let currency = self.currency();
        if let Some(reason) = guardrail_rejection(
            &ctx,
            currency,
            &product,
            product.list_price,
            product.standard_cost,
            new_list,
            new_cost,
        ) {
            return Err(EdgeError::InvalidInput(format!(
                "matrix product update rejected: {reason}"
            )));
        }
        let updated = rp_db::update_single_product(
            self.pool(),
            self.config().org_id,
            product_id,
            &SingleProductUpdate {
                name: product.name.clone(),
                list_price: new_list,
                standard_cost: new_cost,
                msrp: product.msrp,
                map: product.map,
                upc: product.upc.clone(),
                category: product.category.clone(),
                base_uom: product.base_uom.clone(),
                is_active: product.is_active,
            },
        )
        .await?;
        Ok(Self::matrix_row(&ctx, currency, &updated))
    }

    /// Validate a bulk request's changes (at least one change,
    /// known kinds, percent > -100) before any target is loaded.
    fn validate_bulk_changes(request: &BulkMatrixUpdateRequest) -> Result<(), EdgeError> {
        if request.cost_change.is_none() && request.list_change.is_none() {
            return Err(EdgeError::InvalidInput(
                "bulk matrix update needs a cost_change or list_change".to_string(),
            ));
        }
        for change in request.cost_change.iter().chain(request.list_change.iter()) {
            // `apply_change` validates kind/range; run it against
            // a dummy value so a bad request fails before loading.
            let _ = apply_change(Decimal::from(100), change)?;
        }
        Ok(())
    }

    /// The bulk target set: an explicit id list, or every product
    /// matching the filters. Capped at 10,000 (the GUI import
    /// cap); a larger set must narrow its filters.
    async fn bulk_targets(
        &self,
        request: &BulkMatrixUpdateRequest,
    ) -> Result<Vec<Product>, EdgeError> {
        const BULK_CAP: i64 = 10_000;
        if let Some(ids) = request.product_ids.as_deref().filter(|ids| !ids.is_empty()) {
            let mut seen = Vec::with_capacity(ids.len());
            let mut products = Vec::with_capacity(ids.len());
            for id in ids {
                if seen.contains(id) {
                    continue;
                }
                seen.push(*id);
                let product = rp_db::get_product(self.pool(), *id).await?;
                if product.org_id != self.config().org_id {
                    return Err(EdgeError::NotFound(format!("product {id}")));
                }
                products.push(product);
            }
            return Ok(products);
        }
        let filter = ProductPageFilter {
            q: request.q.clone(),
            category: request.category.clone(),
            line_code: request.line_code.clone(),
            manufacturer_code: request.manufacturer_code.clone(),
        };
        let mut products = Vec::new();
        let mut page: i64 = 1;
        loop {
            let (rows, total) =
                rp_db::list_products_page(self.pool(), self.config().org_id, &filter, page, 100)
                    .await?;
            if total > BULK_CAP {
                return Err(EdgeError::InvalidInput(format!(
                    "bulk matrix update matches {total} products, over the 10,000 cap — narrow the filters"
                )));
            }
            if rows.is_empty() {
                break;
            }
            products.extend(rows);
            if products.len() as i64 >= total {
                break;
            }
            page += 1;
        }
        Ok(products)
    }

    /// The new cost/list for a target, or the reason the row must
    /// be skipped (a change that would drive a price negative).
    fn bulk_new_values(
        product: &Product,
        request: &BulkMatrixUpdateRequest,
    ) -> Result<(Decimal, Decimal), String> {
        let mut new_cost = product.standard_cost;
        let mut new_list = product.list_price;
        if let Some(change) = &request.cost_change {
            new_cost = apply_change(product.standard_cost, change).map_err(|e| e.to_string())?;
        }
        if let Some(change) = &request.list_change {
            new_list = apply_change(product.list_price, change).map_err(|e| e.to_string())?;
        }
        if new_cost < Decimal::ZERO {
            return Err(format!(
                "cost would fall to {new_cost} (negative) for {}",
                product.sku
            ));
        }
        if new_list < Decimal::ZERO {
            return Err(format!(
                "list price would fall to {new_list} (negative) for {}",
                product.sku
            ));
        }
        Ok((new_cost, new_list))
    }

    /// Preview a bulk update: the affected row count plus up to 5
    /// before/after samples. Nothing is written.
    pub async fn preview_bulk_matrix_update(
        &self,
        request: &BulkMatrixUpdateRequest,
    ) -> Result<BulkMatrixPreview, EdgeError> {
        Self::validate_bulk_changes(request)?;
        let targets = self.bulk_targets(request).await?;
        let ctx = self.matrix_context().await?;
        let currency = self.currency();
        let mut samples = Vec::new();
        for product in targets.iter().take(5) {
            let (new_cost, new_list) = match Self::bulk_new_values(product, request) {
                Ok(values) => values,
                Err(reason) => {
                    samples.push(BulkMatrixSample {
                        product_id: product.id,
                        sku: product.sku.clone(),
                        name: product.name.clone(),
                        old_cost: product.standard_cost,
                        new_cost: product.standard_cost,
                        old_list: product.list_price,
                        new_list: product.list_price,
                        levels_before: Self::matrix_row(&ctx, currency, product).levels,
                        levels_after: Self::matrix_row(&ctx, currency, product).levels,
                        skip_reason: Some(reason),
                    });
                    continue;
                }
            };
            let before = Self::matrix_row(&ctx, currency, product);
            let mut after_product = product.clone();
            after_product.standard_cost = new_cost;
            after_product.list_price = new_list;
            let after = Self::matrix_row(&ctx, currency, &after_product);
            let skip_reason = guardrail_rejection(
                &ctx,
                currency,
                product,
                product.list_price,
                product.standard_cost,
                new_list,
                new_cost,
            );
            samples.push(BulkMatrixSample {
                product_id: product.id,
                sku: product.sku.clone(),
                name: product.name.clone(),
                old_cost: product.standard_cost,
                new_cost,
                old_list: product.list_price,
                new_list,
                levels_before: before.levels,
                levels_after: after.levels,
                skip_reason,
            });
        }
        Ok(BulkMatrixPreview {
            affected_count: targets.len(),
            samples,
        })
    }

    /// Apply a bulk update. One bad row (negative result or the
    /// min-margin guardrail) is skipped with its reason; the rest
    /// still apply — mirroring the GUI product import.
    pub async fn apply_bulk_matrix_update(
        &self,
        request: BulkMatrixUpdateRequest,
    ) -> Result<BulkMatrixResult, EdgeError> {
        Self::validate_bulk_changes(&request)?;
        let targets = self.bulk_targets(&request).await?;
        let ctx = self.matrix_context().await?;
        let currency = self.currency();
        let mut updated = 0;
        let mut skipped = Vec::new();
        for product in &targets {
            let (new_cost, new_list) = match Self::bulk_new_values(product, &request) {
                Ok(values) => values,
                Err(reason) => {
                    skipped.push(BulkMatrixSkipped {
                        product_id: product.id,
                        sku: product.sku.clone(),
                        reason,
                    });
                    continue;
                }
            };
            if let Some(reason) = guardrail_rejection(
                &ctx,
                currency,
                product,
                product.list_price,
                product.standard_cost,
                new_list,
                new_cost,
            ) {
                skipped.push(BulkMatrixSkipped {
                    product_id: product.id,
                    sku: product.sku.clone(),
                    reason,
                });
                continue;
            }
            rp_db::update_single_product(
                self.pool(),
                self.config().org_id,
                product.id,
                &SingleProductUpdate {
                    name: product.name.clone(),
                    list_price: new_list,
                    standard_cost: new_cost,
                    msrp: product.msrp,
                    map: product.map,
                    upc: product.upc.clone(),
                    category: product.category.clone(),
                    base_uom: product.base_uom.clone(),
                    is_active: product.is_active,
                },
            )
            .await?;
            updated += 1;
        }
        Ok(BulkMatrixResult { updated, skipped })
    }
}
