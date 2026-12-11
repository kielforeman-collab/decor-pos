//! Promotional pricing (Wave 4 #5; migration `0030_promotions`).
//!
//! The management half over the `rp-db::promotions` repositories:
//! create / update / list / end a time-boxed promotion. The
//! pricing half is in [`crate::pricing::price_lines`], which loads
//! the promotions in force today via the [`crate::pricing::
//! PricingContext`] and prices each line at
//! `min(matrix/level price, promo candidate)` — a promotion never
//! raises a price above the customer's level price, and the lowest
//! candidate wins when a product promo and a category promo both
//! match. Returns are unaffected (original price).
//!
//! A promotion is scoped to exactly one product or one free-text
//! product category, and carries exactly one value: a fixed
//! `promo_price` or a `pct_off` percent off the line's list price.
//! Validation here mirrors the table CHECKs and adds the value
//! ranges (`promo_price >= 0`, `0 < pct_off <= 100`) plus product
//! existence. Dates are UTC dates, inclusive at both ends.

use chrono::{NaiveDate, Utc};
use rp_db::Promotion;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePromotionRequest {
    pub name: String,
    /// Product scope — exactly one of `product_id` / `category`.
    #[serde(default)]
    pub product_id: Option<Uuid>,
    /// Category scope (free text, matches `products.category`).
    #[serde(default)]
    pub category: Option<String>,
    /// Fixed promotional unit price — exactly one of
    /// `promo_price` / `pct_off`.
    #[serde(default)]
    pub promo_price: Option<Decimal>,
    /// Percent off list (25 = 25% off), `0 < pct_off <= 100`.
    #[serde(default)]
    pub pct_off: Option<Decimal>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
}

/// Partial update. For the nullable scope/value fields: absent =
/// leave, `null` = clear, value = set — so a promo can move from a
/// product scope to a category scope (set `category`, clear
/// `product_id`) in one call. The merged row must still satisfy
/// the scope/value XOR.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdatePromotionRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub product_id: Option<Option<Uuid>>,
    #[serde(default)]
    pub category: Option<Option<String>>,
    #[serde(default)]
    pub promo_price: Option<Option<Decimal>>,
    #[serde(default)]
    pub pct_off: Option<Option<Decimal>>,
    #[serde(default)]
    pub start_date: Option<NaiveDate>,
    #[serde(default)]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub active: Option<bool>,
}

impl Edge {
    /// Validate a (merged) promotion row: name, scope XOR, value
    /// XOR + ranges, date order, and that a product scope names a
    /// real product in this org. Trims `name` / `category` in
    /// place; a blank category counts as unset.
    async fn validate_promotion(&self, promo: &mut Promotion) -> Result<(), EdgeError> {
        promo.name = promo.name.trim().to_string();
        if promo.name.is_empty() {
            return Err(EdgeError::InvalidInput(
                "promotion name must not be blank".to_string(),
            ));
        }
        promo.category = promo
            .category
            .take()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        match (promo.product_id, &promo.category) {
            (Some(_), None) | (None, Some(_)) => {}
            _ => {
                return Err(EdgeError::InvalidInput(
                    "promotion needs exactly one scope: product_id or category".to_string(),
                ));
            }
        }
        match (promo.promo_price, promo.pct_off) {
            (Some(price), None) => {
                if price < Decimal::ZERO {
                    return Err(EdgeError::InvalidInput(format!(
                        "promo_price must not be negative, got {price}"
                    )));
                }
            }
            (None, Some(pct)) => {
                if pct <= Decimal::ZERO || pct > Decimal::from(100) {
                    return Err(EdgeError::InvalidInput(format!(
                        "pct_off must be greater than 0 and at most 100, got {pct}"
                    )));
                }
            }
            _ => {
                return Err(EdgeError::InvalidInput(
                    "promotion needs exactly one value: promo_price or pct_off".to_string(),
                ));
            }
        }
        if promo.start_date > promo.end_date {
            return Err(EdgeError::InvalidInput(format!(
                "promotion start_date {} is after end_date {}",
                promo.start_date, promo.end_date
            )));
        }
        if let Some(product_id) = promo.product_id {
            let product = rp_db::get_product(self.pool(), product_id).await?;
            if product.org_id != self.config().org_id {
                return Err(EdgeError::InvalidInput(format!(
                    "product {product_id} is not in this organization"
                )));
            }
        }
        Ok(())
    }

    pub async fn create_promotion(
        &self,
        req: CreatePromotionRequest,
    ) -> Result<Promotion, EdgeError> {
        let mut promo = Promotion {
            id: Uuid::now_v7(),
            org_id: self.config().org_id,
            name: req.name,
            product_id: req.product_id,
            category: req.category,
            promo_price: req.promo_price,
            pct_off: req.pct_off,
            start_date: req.start_date,
            end_date: req.end_date,
            active: true,
            created_at: Utc::now(),
        };
        self.validate_promotion(&mut promo).await?;
        rp_db::insert_promotion(self.pool(), &promo).await?;
        Ok(promo)
    }

    /// Fetch a promotion in this org (another org's row reads as
    /// not found, like it does not exist here).
    async fn promotion_in_org(&self, id: Uuid) -> Result<Promotion, EdgeError> {
        let promo = rp_db::get_promotion(self.pool(), id).await?;
        if promo.org_id != self.config().org_id {
            return Err(EdgeError::NotFound(format!("promotion {id}")));
        }
        Ok(promo)
    }

    pub async fn update_promotion(
        &self,
        id: Uuid,
        req: UpdatePromotionRequest,
    ) -> Result<Promotion, EdgeError> {
        let mut promo = self.promotion_in_org(id).await?;
        if let Some(name) = req.name {
            promo.name = name;
        }
        if let Some(product_id) = req.product_id {
            promo.product_id = product_id;
        }
        if let Some(category) = req.category {
            promo.category = category;
        }
        if let Some(promo_price) = req.promo_price {
            promo.promo_price = promo_price;
        }
        if let Some(pct_off) = req.pct_off {
            promo.pct_off = pct_off;
        }
        if let Some(start) = req.start_date {
            promo.start_date = start;
        }
        if let Some(end) = req.end_date {
            promo.end_date = end;
        }
        if let Some(active) = req.active {
            promo.active = active;
        }
        self.validate_promotion(&mut promo).await?;
        rp_db::update_promotion(self.pool(), &promo).await?;
        Ok(promo)
    }

    /// End a promotion now (`active = false`). The row stays for
    /// history; pricing stops applying it immediately. Ending an
    /// already-ended promotion is a no-op success.
    pub async fn end_promotion(&self, id: Uuid) -> Result<Promotion, EdgeError> {
        let mut promo = self.promotion_in_org(id).await?;
        promo.active = false;
        rp_db::update_promotion(self.pool(), &promo).await?;
        Ok(promo)
    }

    pub async fn list_promotions(
        &self,
        include_inactive: bool,
    ) -> Result<Vec<Promotion>, EdgeError> {
        Ok(rp_db::list_promotions(self.pool(), self.config().org_id, include_inactive).await?)
    }
}
