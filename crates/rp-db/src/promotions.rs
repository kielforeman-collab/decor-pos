//! Promotional pricing repositories (Wave 4 #5; migration
//! `0030_promotions`).
//!
//! A [`Promotion`] is a time-boxed price offer scoped to exactly
//! one product (`product_id`) or one free-text product category
//! (`category`, matching `products.category`), carrying exactly one
//! value: a fixed `promo_price` or a `pct_off` percent off the
//! line's list price. The scope/value XOR and date order are
//! enforced by table CHECKs and again by the edge service
//! (`rp-edge` `promotions`), which also range-checks the values.
//!
//! Pricing semantics live in `rp-edge` `pricing::price_lines`: the
//! final unit price is `min(matrix/level price, promo candidate)`,
//! so a promotion never raises a price above the customer's level
//! price, and the lowest candidate wins when several match.
//!
//! Write functions are generic over any sqlx executor, like
//! `spiffs.rs`: pass `&pool` standalone, `&mut *tx` inside a
//! transaction. Read functions take `&AnyPool`.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{AnyPool, Executor};
use uuid::Uuid;

use crate::codec::*;
use crate::error::DbError;

/// One promotion. Exactly one of `product_id` / `category` is set
/// (the scope) and exactly one of `promo_price` / `pct_off` is set
/// (the value). It applies while `active` and
/// `start_date <= today <= end_date` (UTC dates, inclusive).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Promotion {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    /// Product scope; `None` when scoped by `category`.
    pub product_id: Option<Uuid>,
    /// Category scope (free text, matches `products.category`);
    /// `None` when scoped by `product_id`.
    pub category: Option<String>,
    /// Fixed promotional unit price; `None` when `pct_off` is set.
    pub promo_price: Option<Decimal>,
    /// Percent off the line's list price (25 = 25% off); `None`
    /// when `promo_price` is set.
    pub pct_off: Option<Decimal>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

fn promotion_from_row(row: &sqlx::any::AnyRow) -> Result<Promotion, DbError> {
    Ok(Promotion {
        id: uuid_col(row, "id")?,
        org_id: uuid_col(row, "org_id")?,
        name: text_col(row, "name")?,
        product_id: opt_uuid_col(row, "product_id")?,
        category: opt_text_col(row, "category")?,
        promo_price: opt_dec_col(row, "promo_price")?,
        pct_off: opt_dec_col(row, "pct_off")?,
        start_date: date_col(row, "start_date")?,
        end_date: date_col(row, "end_date")?,
        active: bool_col(row, "active")?,
        created_at: dt_col(row, "created_at")?,
    })
}

pub async fn insert_promotion<'e, E>(executor: E, promo: &Promotion) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO promotions (id, org_id, name, product_id, category, promo_price, pct_off, start_date, end_date, active, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(uuid_str(promo.id))
    .bind(uuid_str(promo.org_id))
    .bind(&promo.name)
    .bind(opt_uuid_str(promo.product_id))
    .bind(&promo.category)
    .bind(opt_dec_str(promo.promo_price))
    .bind(opt_dec_str(promo.pct_off))
    .bind(date_str(promo.start_date))
    .bind(date_str(promo.end_date))
    .bind(promo.active)
    .bind(dt_str(promo.created_at))
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn get_promotion(pool: &AnyPool, id: Uuid) -> Result<Promotion, DbError> {
    let row = sqlx::query("SELECT * FROM promotions WHERE id = $1")
        .bind(uuid_str(id))
        .fetch_one(pool)
        .await
        .map_err(not_found("promotion"))?;
    promotion_from_row(&row)
}

/// All promotions for the org, newest first. Inactive (ended) rows
/// are included only when `include_inactive` is set — the
/// management screen lists everyone, with status derived from the
/// dates + flag.
pub async fn list_promotions(
    pool: &AnyPool,
    org_id: Uuid,
    include_inactive: bool,
) -> Result<Vec<Promotion>, DbError> {
    let sql = if include_inactive {
        "SELECT * FROM promotions WHERE org_id = $1 ORDER BY created_at DESC"
    } else {
        "SELECT * FROM promotions WHERE org_id = $1 AND active = $2 ORDER BY created_at DESC"
    };
    let mut query = sqlx::query(sql).bind(uuid_str(org_id));
    if !include_inactive {
        query = query.bind(true);
    }
    let rows = query.fetch_all(pool).await?;
    rows.iter().map(promotion_from_row).collect()
}

/// Promotions in force on `on`: `active` and
/// `start_date <= on <= end_date`. This is the pricing-time lookup;
/// the caller matches each row against a line's product / category
/// and takes the lowest candidate.
pub async fn list_active_promotions(
    pool: &AnyPool,
    org_id: Uuid,
    on: NaiveDate,
) -> Result<Vec<Promotion>, DbError> {
    let rows = sqlx::query(
        "SELECT * FROM promotions WHERE org_id = $1 AND active = $2 AND start_date <= $3 AND end_date >= $4 ORDER BY created_at",
    )
    .bind(uuid_str(org_id))
    .bind(true)
    .bind(date_str(on))
    .bind(date_str(on))
    .fetch_all(pool)
    .await?;
    rows.iter().map(promotion_from_row).collect()
}

/// Rewrite a promotion's editable fields (everything but `id`,
/// `org_id`, `created_at`). Ending a promotion is an update with
/// `active = false`.
pub async fn update_promotion<'e, E>(executor: E, promo: &Promotion) -> Result<(), DbError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "UPDATE promotions SET name = $1, product_id = $2, category = $3, promo_price = $4, pct_off = $5, start_date = $6, end_date = $7, active = $8 WHERE id = $9",
    )
    .bind(&promo.name)
    .bind(opt_uuid_str(promo.product_id))
    .bind(&promo.category)
    .bind(opt_dec_str(promo.promo_price))
    .bind(opt_dec_str(promo.pct_off))
    .bind(date_str(promo.start_date))
    .bind(date_str(promo.end_date))
    .bind(promo.active)
    .bind(uuid_str(promo.id))
    .execute(executor)
    .await?;
    Ok(())
}
