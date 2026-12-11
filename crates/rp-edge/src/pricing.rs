//! Shared sale-pricing math for checkout, price preview, quotes and
//! returns.
//!
//! One function prices lines: matrix pricing from `rp-db` rules
//! (falling back to the line's `unit_price` when no rule matches),
//! then promotional pricing (migration `0030`): the final unit
//! price is `min(matrix price, promo candidate)`, where the
//! candidate is the promotion's fixed `promo_price` or
//! `list price x (1 - pct_off/100)`. A promotion therefore never
//! raises a price above the customer's level price, and the lowest
//! candidate wins when several active promotions match a line
//! (product scope and/or category scope). Tax comes from the
//! `rp-domain` presets for the store's country/region,
//! and eco fees from the product's category + container volume. Tax
//! is computed per line on `line_total + eco_fee` (eco fees are
//! taxable in the shipped presets) and summed, so the tax total is
//! exactly the sum of the line taxes. All money is `Decimal`.
//!
//! Card surcharge is NOT computed here: it comes from the store's
//! [`crate::types::EdgeConfig::surcharge_rules`] via
//! `rp_payments::compute_surcharge` in [`crate::edge`] (default: 3%
//! on card tenders only).

use chrono::Utc;
use rp_db::AnyPool;
use rp_db::models::Product;
use rp_domain::pricing::{PricingInput, evaluate_price};
use rp_domain::tax::{
    Country, EcoFeeCategory, compute_tax, eco_fee_for, eco_fee_presets, find_tax_rule, tax_presets,
};
use rp_domain::{Currency, Money};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::error::EdgeError;
use crate::types::SaleLineInput;

/// Store tax/eco context, loaded once per pricing run.
#[derive(Debug, Clone)]
pub struct PricingContext {
    pub currency: Currency,
    pub country: Option<Country>,
    pub region: Option<String>,
    pub rules: Vec<rp_domain::pricing::PricingRule>,
    /// Promotions in force today (active + date window), loaded
    /// with the rules so pricing needs no extra query per line.
    pub promotions: Vec<rp_db::Promotion>,
}

impl PricingContext {
    /// Load the store row (country/region) and the org's pricing
    /// rules. A missing store row means "no tax, no eco fees" rather
    /// than a failed sale — the edge must keep selling offline with
    /// whatever data it has.
    pub async fn load(pool: &AnyPool, org_id: Uuid, store_id: Uuid, currency: Currency) -> Self {
        let (country, region) = match rp_db::get_store(pool, store_id).await {
            Ok(store) => (
                match store.country_code.as_str() {
                    "US" => Some(Country::Us),
                    "CA" => Some(Country::Ca),
                    _ => None,
                },
                Some(store.region_code),
            ),
            Err(_) => (None, None),
        };
        let rules = rp_db::list_pricing_rules(pool, org_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| row.to_domain().ok())
            .collect();
        // Same offline-tolerant posture as the rules: a failed
        // promotion lookup prices without promotions rather than
        // failing the sale.
        let promotions = rp_db::list_active_promotions(pool, org_id, Utc::now().date_naive())
            .await
            .unwrap_or_default();
        Self {
            currency,
            country,
            region,
            rules,
            promotions,
        }
    }
}

/// One priced line.
#[derive(Debug, Clone, PartialEq)]
pub struct PricedLine {
    pub product_id: Uuid,
    pub sku: String,
    pub description: String,
    pub qty: Decimal,
    pub uom: String,
    pub unit_price: Money,
    pub unit_cost: Money,
    pub line_total: Money,
    pub tax_amount: Money,
    pub eco_fee_amount: Money,
    pub rule_id: Option<Uuid>,
    /// The promotion that set this line's price, when a promo
    /// candidate beat the matrix/level price.
    pub promotion_id: Option<Uuid>,
    pub promotion_name: Option<String>,
}

/// Priced lines plus the pre-surcharge totals.
#[derive(Debug, Clone, PartialEq)]
pub struct PricedSale {
    pub lines: Vec<PricedLine>,
    pub subtotal: Money,
    pub tax_total: Money,
    pub eco_fee_total: Money,
}

fn eco_category(text: Option<&str>) -> EcoFeeCategory {
    match text {
        Some("architectural_paint") => EcoFeeCategory::ArchitecturalPaint,
        Some("stain") => EcoFeeCategory::Stain,
        Some("aerosol") => EcoFeeCategory::Aerosol,
        _ => EcoFeeCategory::None,
    }
}

/// Tax + eco fee for one line, given its signed extended total and
/// quantity. Shared by sales (via [`price_lines`]) and returns
/// (which reuse the original unit price, never matrix pricing).
pub async fn tax_and_eco_for(
    pool: &AnyPool,
    ctx: &PricingContext,
    product_id: Uuid,
    line_total: Money,
    qty: Decimal,
) -> Result<(Money, Money), EdgeError> {
    let product: Option<Product> = rp_db::get_product(pool, product_id).await.ok();
    tax_and_eco_with_product(ctx, product.as_ref(), line_total, qty)
}

/// [`tax_and_eco_for`] with the product already loaded — sale
/// pricing loads it once per line (it also needs the category for
/// promotion matching) instead of querying twice.
fn tax_and_eco_with_product(
    ctx: &PricingContext,
    product: Option<&Product>,
    line_total: Money,
    qty: Decimal,
) -> Result<(Money, Money), EdgeError> {
    let currency = ctx.currency;
    let today = Utc::now().date_naive();
    let eco_fee = match (&ctx.country, &ctx.region, product) {
        (Some(country), Some(region), Some(product)) => eco_fee_for(
            &eco_fee_presets(),
            *country,
            region,
            eco_category(product.eco_fee_category.as_deref()),
            product.container_volume_ml.unwrap_or(0) as u32,
            qty,
            today,
        )
        // A preset priced in another currency than the sale's is not
        // convertible here — treat it as no fee rather than failing
        // the sale. The store row's jurisdiction and the till's
        // currency can disagree (e.g. a store row seeded with a US
        // jurisdiction while the till runs CAD): the US PaintCare
        // fee is USD, so no CAD fee applies and the sale completes
        // with a zero eco fee.
        .filter(|fee| fee.currency() == currency)
        .unwrap_or_else(|| Money::zero(currency)),
        _ => Money::zero(currency),
    };
    let taxable = line_total.checked_add(eco_fee)?;
    let tax_amount = match (&ctx.country, &ctx.region) {
        (Some(country), Some(region)) => match find_tax_rule(&tax_presets(), *country, region) {
            Some(rule) => compute_tax(rule, taxable, false)?.total,
            None => Money::zero(currency),
        },
        _ => Money::zero(currency),
    };
    Ok((tax_amount, eco_fee))
}

/// Does `promo` scope-match this line? Product scope matches the
/// product id; category scope matches the product's free-text
/// category, trimmed and case-insensitively (categories are typed
/// by hand in both places).
fn promotion_matches(promo: &rp_db::Promotion, product_id: Uuid, category: Option<&str>) -> bool {
    if let Some(scoped) = promo.product_id {
        return scoped == product_id;
    }
    match (&promo.category, category) {
        (Some(scoped), Some(actual)) => scoped.trim().eq_ignore_ascii_case(actual.trim()),
        _ => false,
    }
}

/// The unit price `promo` offers for a line whose list (entered)
/// price is `list_price`: the fixed `promo_price`, or
/// `list_price x (1 - pct_off/100)`. Percent-off is taken off list,
/// not off the matrix price, so a promo does not stack on a level
/// discount — the caller takes `min(matrix, candidate)`.
fn promotion_candidate(promo: &rp_db::Promotion, list_price: Money) -> Money {
    if let Some(price) = promo.promo_price {
        return Money::new(price, list_price.currency());
    }
    if let Some(pct) = promo.pct_off {
        return list_price.mul_decimal(Decimal::ONE - pct / Decimal::from(100));
    }
    // Unreachable for a validated row (value XOR); list price is
    // the no-op candidate.
    list_price
}

/// Price lines with matrix pricing, tax and eco fees. (Returns do
/// not use this function: they reuse the original unit price and call
/// [`tax_and_eco_for`] directly.) `price_level_id` is the effective
/// level for this sale (the caller resolves `SaleInput.price_level_id`
/// ?? the customer's stored level); it is passed straight into the
/// matrix engine, so a level rule (e.g. Gold 20% off list) prices
/// the line.
pub async fn price_lines(
    pool: &AnyPool,
    ctx: &PricingContext,
    customer_id: Option<Uuid>,
    job_id: Option<Uuid>,
    price_level_id: Option<Uuid>,
    lines: &[SaleLineInput],
) -> Result<PricedSale, EdgeError> {
    let currency = ctx.currency;
    let today = Utc::now().date_naive();
    let mut priced = Vec::with_capacity(lines.len());
    let mut subtotal = Money::zero(currency);
    let mut tax_total = Money::zero(currency);
    let mut eco_fee_total = Money::zero(currency);

    for line in lines {
        let qty = line.qty;
        // Matrix pricing: list price is the line's entered price, so
        // evaluate_price falls back to it when no rule matches.
        let input = PricingInput {
            list_price: line.unit_price,
            cost: line.unit_cost,
            qty: line.qty,
            customer_id,
            job_id,
            price_level_id,
            product_id: Some(line.product_id),
            product_line_id: None,
            class_id: None,
            department_id: None,
            vendor_id: None,
            on: today,
        };
        let outcome = evaluate_price(&ctx.rules, &input);
        // Promotional pricing: lowest matching candidate wins, and
        // only when it beats the matrix/level price — a promo never
        // raises a price. The product load is shared with the
        // tax/eco computation below (category for promo matching,
        // eco category + volume for the fee).
        let product: Option<Product> = rp_db::get_product(pool, line.product_id).await.ok();
        let category = product.as_ref().and_then(|p| p.category.as_deref());
        let mut unit_price = outcome.unit_price;
        let mut promotion_id = None;
        let mut promotion_name = None;
        for promo in &ctx.promotions {
            if !promotion_matches(promo, line.product_id, category) {
                continue;
            }
            let candidate = promotion_candidate(promo, line.unit_price);
            if candidate.amount() < unit_price.amount() {
                unit_price = candidate;
                promotion_id = Some(promo.id);
                promotion_name = Some(promo.name.clone());
            }
        }
        let line_total = unit_price.mul_decimal(qty);
        let (tax_amount, eco_fee) =
            tax_and_eco_with_product(ctx, product.as_ref(), line_total, qty)?;

        subtotal = subtotal.checked_add(line_total)?;
        tax_total = tax_total.checked_add(tax_amount)?;
        eco_fee_total = eco_fee_total.checked_add(eco_fee)?;
        priced.push(PricedLine {
            product_id: line.product_id,
            sku: line.sku.clone(),
            description: line.description.clone(),
            qty,
            uom: line.uom.clone(),
            unit_price,
            unit_cost: line.unit_cost,
            line_total,
            tax_amount,
            eco_fee_amount: eco_fee,
            rule_id: outcome.rule_id,
            promotion_id,
            promotion_name,
        });
    }

    Ok(PricedSale {
        lines: priced,
        subtotal,
        tax_total,
        eco_fee_total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::Edge;
    use crate::edge::test_support::{seed_product, test_config};
    use crate::types::EdgeConfig;
    use rp_db::models::{Organization, Store};
    use rp_domain::money::Currency;

    /// An edge whose config currency may disagree with the store
    /// row's jurisdiction — the demo-seed case is a US/CA store row
    /// under a CAD till.
    async fn edge_with_store(currency: Currency, country: &str, region: &str) -> (Edge, Uuid) {
        let mut config = test_config();
        config.currency = currency;
        config.surcharge_rules = EdgeConfig::default_surcharge_rules(currency);
        let edge = Edge::open(config).await.unwrap();
        let org = Organization {
            id: Uuid::from_u128(0x2000),
            name: "Test Paint Co".to_string(),
            default_currency: currency.code().to_string(),
            enabled_modules: serde_json::json!({"core_pos": true}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        };
        rp_db::insert_organization(edge.pool(), &org).await.unwrap();
        let store = Store {
            id: Uuid::from_u128(0x1000),
            org_id: org.id,
            code: "MAIN".to_string(),
            name: "Main Store".to_string(),
            country_code: country.to_string(),
            region_code: region.to_string(),
            postal_code: String::new(),
            currency: currency.code().to_string(),
            tax_zone_id: Uuid::now_v7(),
            timezone: "UTC".to_string(),
            is_warehouse: false,
        };
        rp_db::insert_store(edge.pool(), &store).await.unwrap();
        let product_id = seed_product(&edge).await;
        (edge, product_id)
    }

    #[tokio::test]
    async fn eco_fee_in_other_currency_is_zero_not_an_error() {
        // Regression: a US/CA store row under a CAD till used to fail
        // the whole sale with "currency mismatch: CAD vs USD" because
        // the USD PaintCare fee was added to a CAD line total.
        let (edge, product_id) = edge_with_store(Currency::Cad, "US", "CA").await;
        let ctx = PricingContext::load(
            edge.pool(),
            Uuid::from_u128(0x2000),
            Uuid::from_u128(0x1000),
            Currency::Cad,
        )
        .await;
        let (tax, eco_fee) = tax_and_eco_for(
            edge.pool(),
            &ctx,
            product_id,
            Money::from_units(100, Currency::Cad),
            Decimal::ONE,
        )
        .await
        .expect("mismatched-currency eco fee must not fail the sale");
        assert_eq!(eco_fee, Money::zero(Currency::Cad));
        // Tax still prices on the line total alone (US/CA tax rule
        // is 7.25% on $100).
        assert_eq!(
            tax,
            Money::from_str_amount("7.2500", Currency::Cad).unwrap()
        );
    }

    #[tokio::test]
    async fn eco_fee_applies_when_preset_matches_sale_currency() {
        // A genuine BC store under a CAD till still charges the
        // shipped BC preset: $1.00 per 1-gallon container.
        let (edge, product_id) = edge_with_store(Currency::Cad, "CA", "BC").await;
        let ctx = PricingContext::load(
            edge.pool(),
            Uuid::from_u128(0x2000),
            Uuid::from_u128(0x1000),
            Currency::Cad,
        )
        .await;
        let (tax, eco_fee) = tax_and_eco_for(
            edge.pool(),
            &ctx,
            product_id,
            Money::from_units(100, Currency::Cad),
            Decimal::ONE,
        )
        .await
        .unwrap();
        assert_eq!(
            eco_fee,
            Money::from_str_amount("1.0000", Currency::Cad).unwrap()
        );
        // BC tax is 12% on line total + eco fee: 12% of $101.
        assert_eq!(
            tax,
            Money::from_str_amount("12.1200", Currency::Cad).unwrap()
        );
    }

    #[tokio::test]
    async fn eco_fee_unchanged_for_us_store() {
        // US/CA store under a USD till: the $0.75 PaintCare fee
        // still applies exactly as before.
        let (edge, product_id) = edge_with_store(Currency::Usd, "US", "CA").await;
        let ctx = PricingContext::load(
            edge.pool(),
            Uuid::from_u128(0x2000),
            Uuid::from_u128(0x1000),
            Currency::Usd,
        )
        .await;
        let (_tax, eco_fee) = tax_and_eco_for(
            edge.pool(),
            &ctx,
            product_id,
            Money::from_units(100, Currency::Usd),
            Decimal::ONE,
        )
        .await
        .unwrap();
        assert_eq!(
            eco_fee,
            Money::from_str_amount("0.7500", Currency::Usd).unwrap()
        );
    }
}
