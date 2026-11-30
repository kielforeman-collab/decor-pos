//! Bulk product import from a vendor price list (GUI product import,
//! v1.2.1 follow-up; spec §6.1).
//!
//! The back office parses the spreadsheet in the browser and POSTs the
//! rows as JSON; this module validates each row and upserts it into
//! `products` by `(org_id, sku)`:
//!
//! * a SKU that does not exist yet is **created** (list price from the
//!   file's List Price, standard cost from its NET Price);
//! * a SKU that already exists is **updated** — name and prices only,
//!   never duplicated, so re-importing the same file is safe;
//! * one bad row never fails the batch: it is collected in
//!   [`ProductImportResult::failures`] with its spreadsheet row number
//!   and a named reason.
//!
//! Column mapping (Benjamin Moore price-list layout; the browser
//! sends the columns under these names):
//!
//! | File column      | Stored as                                  |
//! |------------------|--------------------------------------------|
//! | SKU              | `sku` (lookup key)                         |
//! | Product Name     | `name`                                     |
//! | List Price       | `list_price`                               |
//! | NET Price        | `standard_cost` (and `avg_cost` on create)|
//! | Brand Code       | `manufacturer_code`                        |
//! | MSRP / MAP       | `msrp` / `map` (migration `0014_counter_ui`) |
//! | Size             | `container_volume_ml` + raw `size_code` (migration `0018`) |
//! | Product UPC      | `upc` + `product_barcodes` row (migration `0018`) |
//! | Category / Line / Color | `category` / `line_code` / `color_name` (migration `0018`) |
//! | Line `00229`     | also a `colorants` row (`Gennex`)          |
//! | All raw spreadsheet columns (French Description, Brand Discount, Attention flags, vendor extras) | `source_metadata_json` lossless JSON object (migration `0018`) |
//!
//! Defaults for the columns the file cannot supply follow the
//! existing seed pattern (`Edge::seed_product`): `product_type`
//! `"paint_base"`, `base_uom` `"gal"`, fresh `Uuid::now_v7()` values
//! for `department_id` / `tax_class_id` (no departments or tax-class
//! tables exist — the columns are free-form UUIDs with no FK).
//! Prices are `rust_decimal::Decimal` — never floats.

use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use uuid::Uuid;

use crate::AnyPool;
use crate::codec::{dec_str, opt_dec_str, uuid_str};
use crate::error::DbError;
use crate::models::Product;
use crate::repos::{
    ImportedProductUpdate, get_product, get_product_by_sku, insert_product,
    update_imported_product, upsert_product_barcode,
};

/// One parsed spreadsheet row, as posted by the back office. Every
/// field is a string (prices arrive like `"$39.34"`); `row` is the
/// 1-based spreadsheet row number (header is row 1) so failures point
/// at the exact line in the file. `source_metadata` holds the full
/// lossless JSON object of every non-empty column from the source
/// `.xls`/`.xlsx`/`.csv` row keyed by its original column header.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportProductRow {
    pub row: usize,
    #[serde(default)]
    pub sku: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub upc: String,
    #[serde(default)]
    pub msrp: String,
    #[serde(default)]
    pub map: String,
    #[serde(default)]
    pub net_price: String,
    #[serde(default)]
    pub list_price: String,
    #[serde(default)]
    pub brand_code: String,
    /// Lossless map of every raw spreadsheet column (`{ header: value }`).
    #[serde(default)]
    pub source_metadata: Option<serde_json::Value>,
}

/// A row that passed validation, with prices parsed to [`Decimal`].
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedImportRow {
    pub row: usize,
    pub sku: String,
    pub name: String,
    pub list_price: Decimal,
    pub net_price: Decimal,
    pub brand_code: String,
    pub msrp: Option<Decimal>,
    pub map: Option<Decimal>,
    /// Container volume in ml, derived from the Size column (see
    /// [`container_volume_ml_for_size`]); `None` when the size is
    /// unknown / not a volume (kits, eaches, packaging).
    pub container_volume_ml: Option<i32>,
    pub upc: String,
    pub line: String,
    pub category: String,
    pub color: String,
    pub size: String,
    pub source_metadata: Option<serde_json::Value>,
}

/// One row that could not be imported.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductImportFailure {
    pub row: usize,
    pub sku: String,
    pub reason: String,
}

/// Outcome of [`import_products`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductImportResult {
    pub created: usize,
    pub updated: usize,
    pub failed: usize,
    pub failures: Vec<ProductImportFailure>,
}

/// Options for [`import_products_with_options`]. All default off,
/// so a plain [`import_products`] call behaves exactly as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImportOptions {
    /// When true, a re-import also refreshes `product_type`,
    /// `base_uom`, and `container_volume_ml` from the row's Size
    /// column (see [`classification_for_size`]) instead of only
    /// repricing. Off by default: a file whose Size column is
    /// blank or unrecognised would otherwise reclassify a paint
    /// product as a sundry, and a hand-edited UOM would be
    /// overwritten on the next re-import.
    pub refresh_type_uom: bool,
}

/// Parse a money string from the price list: `"$39.34"`,
/// `"1,234.56"`, `"39.34"` → `Decimal`. Empty / blank → `None`
/// (no value supplied). Anything else — including a shifted row
/// whose price cell holds a SKU like `"K7931X-001"` — is an error.
/// Negative values are rejected.
pub fn parse_money(value: &str, what: &str) -> Result<Option<Decimal>, String> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|c| *c != '$' && *c != ',')
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return Ok(None);
    }
    let parsed =
        Decimal::from_str(cleaned).map_err(|_| format!("{what} {value:?} is not a valid price"))?;
    if parsed < Decimal::ZERO {
        return Err(format!("{what} {value:?} must not be negative"));
    }
    Ok(Some(parsed))
}

/// Validate one posted row. SKU and name are required; List Price
/// and NET Price are required and must parse as decimals >= 0.
/// MSRP / MAP are optional (the real price list leaves MSRP blank
/// on most rows) but must parse when present — and are stored
/// alongside Product UPC, category, line, color, size, and lossless
/// `source_metadata`.
pub fn validate_import_row(row: &ImportProductRow) -> Result<ValidatedImportRow, String> {
    let sku = row.sku.trim().to_string();
    if sku.is_empty() {
        return Err("SKU is empty".to_string());
    }
    let name = row.name.trim().to_string();
    if name.is_empty() {
        return Err(format!("{sku}: Product Name is empty"));
    }
    let list_price = parse_money(&row.list_price, "list_price")?
        .ok_or_else(|| format!("{sku}: List Price is missing"))?;
    let net_price = parse_money(&row.net_price, "net_price")?
        .ok_or_else(|| format!("{sku}: NET Price is missing"))?;
    let msrp = parse_money(&row.msrp, "msrp")?;
    let map = parse_money(&row.map, "map")?;
    let source_metadata = match &row.source_metadata {
        Some(serde_json::Value::Object(map)) if !map.is_empty() => {
            Some(serde_json::Value::Object(map.clone()))
        }
        _ => None,
    };
    Ok(ValidatedImportRow {
        row: row.row,
        sku,
        name,
        list_price,
        net_price,
        brand_code: row.brand_code.trim().to_string(),
        msrp,
        map,
        container_volume_ml: container_volume_ml_for_size(&row.size),
        upc: row.upc.trim().to_string(),
        line: row.line.trim().to_string(),
        category: row.category.trim().to_string(),
        color: row.color.trim().to_string(),
        size: row.size.trim().to_string(),
        source_metadata,
    })
}

/// Container volume (ml) for a price-list Size value.
///
/// The Benjamin Moore price book's Size column carries short codes,
/// verified against the 10005510 book effective July 17, 2026:
/// `001` is the gallon (the `-001` colorant SKU's NET, $157.41, is
/// 4x the `-004` quart's $39.34; a gallon paint SKU's NET matches
/// its gallon price), `004` is the quart, `005` is the 5-gallon
/// pail (a `-005` paint NET is ~5x its gallon NET), and `006` is
/// the colour-sample pot ("COLOUR SAMPLE", ~$3). The word forms
/// (`GAL`, `QT`, `PAIL`, `SAMPLE`) are accepted too, for rows the
/// back office (or another vendor file) sends that way. Anything
/// else — kits (`012`, `022`), eaches (`000`), packaging (`014`),
/// the malformed shifted row's `K7931X-001` — is not a volume and
/// yields `None`.
pub fn container_volume_ml_for_size(size: &str) -> Option<i32> {
    let normalized = size.trim().to_uppercase();
    let normalized = normalized.trim_start_matches("1 ").trim_end_matches('S');
    match normalized {
        "001" | "GAL" | "GALLON" => Some(3785),
        "004" | "QT" | "QUART" => Some(946),
        "005" | "PAIL" | "5-GAL" | "5GAL" | "5 GAL" => Some(18927),
        "006" | "SAMPLE" | "SAMPLE POT" => Some(237),
        _ => None,
    }
}

/// Container volume in US fluid ounces for a Size value, for
/// colorant costing (`cost_per_fl_oz = NET / fl oz`). Same code
/// table as [`container_volume_ml_for_size`]: gallon 128, quart 32,
/// 5-gal pail 640, sample pot 8. `None` when the size has no
/// volume (the colorant is then skipped, not guessed).
pub fn container_fl_oz_for_size(size: &str) -> Option<Decimal> {
    match container_volume_ml_for_size(size) {
        Some(3785) => Some(Decimal::from(128)),
        Some(946) => Some(Decimal::from(32)),
        Some(18927) => Some(Decimal::from(640)),
        Some(237) => Some(Decimal::from(8)),
        _ => None,
    }
}

/// Whether an import row is a Gennex colorant: Line `00229` only.
///
/// The brief says "Line 00229 (or Category COLORANT)", but the
/// real price book's `COLORANT` category spans three lines —
/// `00229` Gennex (16 rows), `00233` (12 rows) and `0TL56`
/// ColorTech (12 rows) — and only the 00229 SKUs have the `0229…`
/// shape the code derivation strips. Upserting the other two
/// lines as `system_name "Gennex"` would mislabel 24 rows from
/// other systems and break the "real 16" outcome, so the category
/// is not a fallback: a row is Gennex iff its Line is 00229.
/// (The 00233 / 0TL56 rows still import as products; they just
/// get no colorant row until their own systems are modeled.)
pub fn is_colorant_row(line: &str, _category: &str) -> bool {
    line.trim() == "00229"
}

/// The Gennex colorant code for a colorant SKU: the part of the SKU
/// after the `0229` line prefix and before the `-` size suffix —
/// `0229S1-004` → `S1`, `0229B1-004` → `B1`. Falls back to the
/// row's Color column (which carries the same code, e.g. `S1`)
/// when the SKU does not have the `0229…-…` shape.
pub fn gennex_colorant_code(sku: &str, color: &str) -> Option<String> {
    let sku = sku.trim();
    if let Some(rest) = sku.strip_prefix("0229") {
        let code = rest.split('-').next().unwrap_or("").trim();
        if !code.is_empty() {
            return Some(code.to_string());
        }
    }
    let color = color.trim();
    if color.is_empty() {
        None
    } else {
        Some(color.to_string())
    }
}

/// Upsert every row into `products` for `org_id`. Returns per-row
/// counts plus a failure entry (row, SKU, reason) for each row that
/// could not be imported — validation failures, a duplicate SKU
/// inside this one file, or a database error on that row. A second
/// import of the same file updates prices instead of duplicating.
///
/// Gennex colorants (Line `00229` — see [`is_colorant_row`] for
/// why the `COLORANT` category is not a fallback) are also
/// upserted into `colorants` (`system_name "Gennex"`, code from the
/// SKU, `cost_per_fl_oz = NET / container fl oz`, 32 shots/fl oz).
/// A colorant failure never fails its product row; the product
/// import is authoritative.
///
/// List prices are never derived here: the browser derives one
/// from dealer cost at the user's chosen markup before posting,
/// and a row with no List Price fails validation (`List Price is
/// missing`).
pub async fn import_products(
    pool: &AnyPool,
    org_id: Uuid,
    store_id: Option<Uuid>,
    rows: &[ImportProductRow],
) -> Result<ProductImportResult, DbError> {
    import_products_with_options(pool, org_id, store_id, rows, &ImportOptions::default()).await
}

/// [`import_products`] with explicit [`ImportOptions`].
pub async fn import_products_with_options(
    pool: &AnyPool,
    org_id: Uuid,
    _store_id: Option<Uuid>,
    rows: &[ImportProductRow],
    options: &ImportOptions,
) -> Result<ProductImportResult, DbError> {
    let mut created = 0usize;
    let mut updated = 0usize;
    let mut failures: Vec<ProductImportFailure> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();

    for row in rows {
        let fail = |reason: String| ProductImportFailure {
            row: row.row,
            sku: row.sku.trim().to_string(),
            reason,
        };
        let validated = match validate_import_row(row) {
            Ok(v) => v,
            Err(reason) => {
                failures.push(fail(reason));
                continue;
            }
        };
        if let Some(first_row) = seen.get(&validated.sku) {
            failures.push(fail(format!(
                "duplicate SKU in this import (first seen at row {first_row})"
            )));
            continue;
        }
        seen.insert(validated.sku.clone(), validated.row);

        fn non_empty(s: &str) -> Option<&str> {
            if s.is_empty() { None } else { Some(s) }
        }
        fn non_empty_owned(s: &str) -> Option<String> {
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        }

        // A colorant row is only catalogued when its product row
        // imported: a failed product row catalogues nothing.
        let mut imported_product: Option<(Uuid, String)> = None;
        match get_product_by_sku(pool, org_id, &validated.sku).await {
            Ok(existing) => {
                match update_imported_product(
                    pool,
                    ImportedProductUpdate {
                        org_id,
                        sku: &validated.sku,
                        name: &validated.name,
                        manufacturer_code: non_empty(&validated.brand_code),
                        list_price: validated.list_price,
                        standard_cost: validated.net_price,
                        msrp: validated.msrp,
                        map: validated.map,
                        container_volume_ml: validated.container_volume_ml,
                        upc: non_empty(&validated.upc),
                        category: non_empty(&validated.category),
                        line_code: non_empty(&validated.line),
                        color_name: non_empty(&validated.color),
                        size_code: non_empty(&validated.size),
                        source_metadata: validated.source_metadata.as_ref(),
                    },
                )
                .await
                {
                    Ok(()) => {
                        // Opt-in only (`ImportOptions::refresh_type_uom`):
                        // re-derive type / UOM / volume from this row's
                        // Size column. The refresh keeps the three
                        // consistent — a size with no volume also clears
                        // the stored volume, so a reclassified product
                        // never keeps a gallon volume as a sundry.
                        let mut base_uom = existing.base_uom;
                        if options.refresh_type_uom {
                            let (product_type, uom) =
                                classification_for_size(validated.container_volume_ml);
                            match refresh_imported_product_classification(
                                pool,
                                org_id,
                                &validated.sku,
                                product_type,
                                uom,
                                validated.container_volume_ml,
                            )
                            .await
                            {
                                Ok(()) => base_uom = uom.to_string(),
                                Err(e) => {
                                    failures.push(fail(format!("database error: {e}")));
                                    continue;
                                }
                            }
                        }
                        updated += 1;
                        imported_product = Some((existing.id, base_uom));
                    }
                    Err(e) => failures.push(fail(format!("database error: {e}"))),
                }
            }
            Err(DbError::NotFound(_)) => {
                // Seed defaults: the price list carries no
                // department or tax class. Type and UOM follow the
                // size (see [`classification_for_size`]).
                let (product_type, base_uom) =
                    classification_for_size(validated.container_volume_ml);
                let product = Product {
                    id: Uuid::now_v7(),
                    org_id,
                    sku: validated.sku.clone(),
                    manufacturer_code: non_empty_owned(&validated.brand_code),
                    name: validated.name.clone(),
                    department_id: Uuid::now_v7(),
                    class_id: None,
                    product_line_id: None,
                    primary_vendor_id: None,
                    product_type: product_type.to_string(),
                    base_uom: base_uom.to_string(),
                    list_price: validated.list_price,
                    standard_cost: validated.net_price,
                    avg_cost: validated.net_price,
                    msrp: validated.msrp,
                    map: validated.map,
                    min_margin_pct: None,
                    sheen: None,
                    paint_base_code: None,
                    container_volume_ml: validated.container_volume_ml,
                    eco_fee_category: None,
                    tax_class_id: Uuid::now_v7(),
                    prompt_template_id: None,
                    upc: non_empty_owned(&validated.upc),
                    category: non_empty_owned(&validated.category),
                    line_code: non_empty_owned(&validated.line),
                    color_name: non_empty_owned(&validated.color),
                    size_code: non_empty_owned(&validated.size),
                    source_metadata: validated.source_metadata.clone(),
                    is_active: true,
                };
                let pid = product.id;
                let uom = product.base_uom.clone();
                match insert_product(pool, &product).await {
                    Ok(()) => {
                        created += 1;
                        imported_product = Some((pid, uom));
                    }
                    Err(e) => failures.push(fail(format!("database error: {e}"))),
                }
            }
            Err(e) => failures.push(fail(format!("database error: {e}"))),
        }

        if let Some((product_id, base_uom)) = imported_product {
            // Register Product UPC in `product_barcodes` so counter barcode
            // scans resolve directly to this product. Best-effort so a
            // duplicate UPC across two SKUs never fails the product row.
            if !validated.upc.is_empty() {
                let _ = upsert_product_barcode(pool, org_id, product_id, &validated.upc, &base_uom)
                    .await;
            }
            // Gennex colorant rows double as colorant catalog rows.
            if is_colorant_row(&validated.line, &validated.category) {
                let _ = upsert_gennex_colorant(pool, org_id, &validated).await;
            }
        }
    }

    let failed = failures.len();
    Ok(ProductImportResult {
        created,
        updated,
        failed,
        failures,
    })
}

/// Type and UOM for a row from its derived container volume: a
/// row with a real paint volume is paint (gallon-based); anything
/// else — sundries, kits, eaches — sells by the each. Shared by
/// the create path and the opt-in re-import refresh so the two
/// can never disagree.
pub fn classification_for_size(container_volume_ml: Option<i32>) -> (&'static str, &'static str) {
    match container_volume_ml {
        Some(_) => ("paint_base", "gal"),
        None => ("sundry", "ea"),
    }
}

/// Refresh the classification of an existing product from a
/// re-import row: `product_type`, `base_uom`, and
/// `container_volume_ml` all move together, so the three stay
/// consistent (a size with no volume clears the stored volume).
/// Only called when `ImportOptions::refresh_type_uom` is set —
/// the plain re-import path never touches these columns.
pub async fn refresh_imported_product_classification(
    pool: &AnyPool,
    org_id: Uuid,
    sku: &str,
    product_type: &str,
    base_uom: &str,
    container_volume_ml: Option<i32>,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE products SET product_type = $1, base_uom = $2, container_volume_ml = $3 WHERE org_id = $4 AND sku = $5",
    )
    .bind(product_type)
    .bind(base_uom)
    .bind(container_volume_ml)
    .bind(uuid_str(org_id))
    .bind(sku)
    .execute(pool)
    .await?;
    Ok(())
}

// --- single product (New/Edit UI) -------------------------------------------

/// Fields for creating one product from the Products screen.
/// Money arrives as JSON strings (`"58.18"`, like the import rows)
/// and must parse as non-negative decimals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateSingleProduct {
    pub sku: String,
    pub name: String,
    pub list_price: Decimal,
    pub standard_cost: Decimal,
    #[serde(default)]
    pub msrp: Option<Decimal>,
    #[serde(default)]
    pub map: Option<Decimal>,
    #[serde(default)]
    pub manufacturer_code: Option<String>,
    #[serde(default)]
    pub upc: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    /// Defaults to `"sundry"` when blank / absent; any non-empty
    /// value is stored verbatim (`"paint_base"`, `"stock"`, …).
    #[serde(default)]
    pub product_type: Option<String>,
    /// Defaults to `"ea"` when blank / absent.
    #[serde(default)]
    pub base_uom: Option<String>,
    /// Defaults to active when absent.
    #[serde(default = "default_active")]
    pub is_active: bool,
}

fn default_active() -> bool {
    true
}

/// Fields the single-product editor may change. Unlike the import
/// path (which keeps stored values when the file leaves a column
/// blank), a blank here clears the field: the editor shows the
/// stored value, so blank means "remove it". `name`,
/// `list_price`, `standard_cost`, `base_uom`, and `is_active`
/// are always sent by the form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SingleProductUpdate {
    pub name: String,
    pub list_price: Decimal,
    pub standard_cost: Decimal,
    #[serde(default)]
    pub msrp: Option<Decimal>,
    #[serde(default)]
    pub map: Option<Decimal>,
    #[serde(default)]
    pub upc: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    pub base_uom: String,
    pub is_active: bool,
}

fn non_empty_string(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn validate_single_product_prices(
    list_price: Decimal,
    standard_cost: Decimal,
    msrp: Option<Decimal>,
    map: Option<Decimal>,
) -> Result<(), DbError> {
    if list_price < Decimal::ZERO {
        return Err(DbError::InvalidData(
            "list_price must not be negative".to_string(),
        ));
    }
    if standard_cost < Decimal::ZERO {
        return Err(DbError::InvalidData(
            "standard_cost must not be negative".to_string(),
        ));
    }
    if let Some(msrp) = msrp {
        if msrp < Decimal::ZERO {
            return Err(DbError::InvalidData(
                "msrp must not be negative".to_string(),
            ));
        }
    }
    if let Some(map) = map {
        if map < Decimal::ZERO {
            return Err(DbError::InvalidData("map must not be negative".to_string()));
        }
    }
    Ok(())
}

/// Create one product (single-product New UI). The SKU must not
/// already exist in this org — use the import or the edit endpoint
/// to change an existing product. Defaults follow the import seed
/// pattern: fresh department / tax-class UUIDs (no department or
/// tax-class tables exist), `avg_cost` starts at `standard_cost`.
pub async fn create_single_product(
    pool: &AnyPool,
    org_id: Uuid,
    req: &CreateSingleProduct,
) -> Result<Product, DbError> {
    let sku = req.sku.trim().to_string();
    if sku.is_empty() {
        return Err(DbError::InvalidData("SKU is empty".to_string()));
    }
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(DbError::InvalidData(format!(
            "{sku}: Product Name is empty"
        )));
    }
    validate_single_product_prices(req.list_price, req.standard_cost, req.msrp, req.map)?;
    if get_product_by_sku(pool, org_id, &sku).await.is_ok() {
        return Err(DbError::InvalidData(format!(
            "SKU {sku} already exists; edit the existing product instead"
        )));
    }
    let product_type = req
        .product_type
        .as_deref()
        .and_then(non_empty_string)
        .unwrap_or_else(|| "sundry".to_string());
    let base_uom = req
        .base_uom
        .as_deref()
        .and_then(non_empty_string)
        .unwrap_or_else(|| "ea".to_string());
    let product = Product {
        id: Uuid::now_v7(),
        org_id,
        sku: sku.clone(),
        manufacturer_code: req.manufacturer_code.as_deref().and_then(non_empty_string),
        name,
        department_id: Uuid::now_v7(),
        class_id: None,
        product_line_id: None,
        primary_vendor_id: None,
        product_type,
        base_uom: base_uom.clone(),
        list_price: req.list_price,
        standard_cost: req.standard_cost,
        avg_cost: req.standard_cost,
        msrp: req.msrp,
        map: req.map,
        min_margin_pct: None,
        sheen: None,
        paint_base_code: None,
        container_volume_ml: None,
        eco_fee_category: None,
        tax_class_id: Uuid::now_v7(),
        prompt_template_id: None,
        upc: req.upc.as_deref().and_then(non_empty_string),
        category: req.category.as_deref().and_then(non_empty_string),
        line_code: None,
        color_name: None,
        size_code: None,
        source_metadata: None,
        is_active: req.is_active,
    };
    let pid = product.id;
    insert_product(pool, &product).await?;
    if let Some(upc) = &product.upc {
        let _ = upsert_product_barcode(pool, org_id, pid, upc, &base_uom).await;
    }
    Ok(product)
}

/// Update one product (single-product Edit UI): name, prices,
/// MSRP / MAP, UPC, category, UOM, and the active flag. SKU,
/// product type, and the import-controlled fields (line, color,
/// size, source metadata) are not editable here. A product from
/// another org reads as not found. Returns the updated product.
pub async fn update_single_product(
    pool: &AnyPool,
    org_id: Uuid,
    product_id: Uuid,
    update: &SingleProductUpdate,
) -> Result<Product, DbError> {
    let existing = get_product(pool, product_id).await?;
    if existing.org_id != org_id {
        return Err(DbError::NotFound(format!("product {product_id}")));
    }
    let name = update.name.trim().to_string();
    if name.is_empty() {
        return Err(DbError::InvalidData("Product Name is empty".to_string()));
    }
    validate_single_product_prices(
        update.list_price,
        update.standard_cost,
        update.msrp,
        update.map,
    )?;
    let base_uom = update.base_uom.trim().to_string();
    if base_uom.is_empty() {
        return Err(DbError::InvalidData("UOM is empty".to_string()));
    }
    sqlx::query(
        "UPDATE products SET name = $1, list_price = $2, standard_cost = $3, avg_cost = $4, msrp = $5, map = $6, upc = $7, category = $8, base_uom = $9, is_active = $10 WHERE id = $11 AND org_id = $12",
    )
    .bind(&name)
    .bind(dec_str(update.list_price))
    .bind(dec_str(update.standard_cost))
    .bind(dec_str(update.standard_cost))
    .bind(opt_dec_str(update.msrp))
    .bind(opt_dec_str(update.map))
    .bind(update.upc.as_deref().and_then(non_empty_string))
    .bind(update.category.as_deref().and_then(non_empty_string))
    .bind(&base_uom)
    .bind(update.is_active)
    .bind(uuid_str(product_id))
    .bind(uuid_str(org_id))
    .execute(pool)
    .await?;
    if let Some(upc) = update.upc.as_deref().and_then(non_empty_string) {
        let _ = upsert_product_barcode(pool, org_id, product_id, &upc, &base_uom).await;
    }
    get_product(pool, product_id).await
}

/// Upsert one Gennex colorant from a validated import row:
/// `cost_per_fl_oz = NET / container fl oz` (quart 32, gallon 128
/// — see [`container_fl_oz_for_size`]), 32 shots per fl oz. A code
/// sold in both sizes (e.g. S1 as `0229S1-001` and `0229S1-004`)
/// keeps one colorant row: the gallon and quart book prices derive
/// ~$1.23/fl oz each, and the last row in file order wins.
async fn upsert_gennex_colorant(
    pool: &AnyPool,
    org_id: Uuid,
    validated: &ValidatedImportRow,
) -> Result<(), DbError> {
    use crate::models::Colorant;
    use crate::{get_colorant_by_code, insert_colorant, update_colorant};
    let Some(code) = gennex_colorant_code(&validated.sku, &validated.color) else {
        return Ok(());
    };
    let Some(fl_oz) = container_fl_oz_for_size(&validated.size) else {
        return Ok(());
    };
    if fl_oz <= Decimal::ZERO {
        return Ok(());
    }
    let cost_per_fl_oz = validated.net_price / fl_oz;
    match get_colorant_by_code(pool, org_id, "Gennex", &code).await {
        Ok(existing) => {
            let mut updated = existing.clone();
            updated.name = validated.name.clone();
            updated.cost_per_fl_oz = cost_per_fl_oz;
            updated.shots_per_fl_oz = 32;
            update_colorant(pool, &updated).await?;
        }
        Err(DbError::NotFound(_)) => {
            insert_colorant(
                pool,
                &Colorant {
                    id: Uuid::now_v7(),
                    org_id,
                    system_name: "Gennex".to_string(),
                    code,
                    name: validated.name.clone(),
                    cost_per_fl_oz,
                    shots_per_fl_oz: 32,
                },
            )
            .await?;
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(sku: &str, name: &str, net: &str, list: &str) -> ImportProductRow {
        ImportProductRow {
            row: 2,
            sku: sku.to_string(),
            name: name.to_string(),
            category: String::new(),
            line: String::new(),
            color: String::new(),
            size: String::new(),
            upc: String::new(),
            msrp: String::new(),
            map: String::new(),
            net_price: net.to_string(),
            list_price: list.to_string(),
            brand_code: String::new(),
            source_metadata: None,
        }
    }

    #[test]
    fn parse_money_strips_dollar_and_commas() {
        assert_eq!(
            parse_money("$39.34", "net_price").unwrap(),
            Some(Decimal::from_str("39.34").unwrap())
        );
        assert_eq!(
            parse_money("1,234.56", "list_price").unwrap(),
            Some(Decimal::from_str("1234.56").unwrap())
        );
        assert_eq!(
            parse_money("  $0.00 ", "net_price").unwrap(),
            Some(Decimal::ZERO)
        );
        assert_eq!(parse_money("", "msrp").unwrap(), None);
        assert_eq!(parse_money("   ", "msrp").unwrap(), None);
    }

    #[test]
    fn parse_money_rejects_garbage_and_negatives() {
        // The malformed shifted row: every cell holds a SKU.
        assert!(parse_money("K7931X-001", "net_price").is_err());
        assert!(parse_money("-5.00", "list_price").is_err());
        assert!(parse_money("abc", "net_price").is_err());
    }

    #[test]
    fn validate_ok_row() {
        let v = validate_import_row(&row(
            "0229B1-004",
            "GENNEX WB CLRNT -THALO BLUE",
            "$39.34",
            "$39.64",
        ))
        .unwrap();
        assert_eq!(v.sku, "0229B1-004");
        assert_eq!(v.list_price, Decimal::from_str("39.64").unwrap());
        assert_eq!(v.net_price, Decimal::from_str("39.34").unwrap());
    }

    #[test]
    fn validate_missing_sku_and_name() {
        assert!(validate_import_row(&row("", "Name", "$1.00", "$2.00")).is_err());
        assert!(validate_import_row(&row("SKU-1", "", "$1.00", "$2.00")).is_err());
        assert!(validate_import_row(&row("   ", "Name", "$1.00", "$2.00")).is_err());
    }

    #[test]
    fn validate_missing_and_bad_prices() {
        assert!(validate_import_row(&row("SKU-1", "Name", "", "$2.00")).is_err());
        assert!(validate_import_row(&row("SKU-1", "Name", "$1.00", "")).is_err());
        assert!(validate_import_row(&row("SKU-1", "Name", "K7931X-001", "K7931X-001")).is_err());
        assert!(validate_import_row(&row("SKU-1", "Name", "$1.00", "-$2.00")).is_err());
    }

    #[test]
    fn validate_malformed_shifted_row_is_rejected_with_reason() {
        let mut bad = row("K7931X-001", "K7931X-001", "K7931X-001", "K7931X-001");
        bad.row = 1012;
        let err = validate_import_row(&bad).unwrap_err();
        assert!(
            err.contains("K7931X-001"),
            "reason names the bad value: {err}"
        );
        assert!(
            err.contains("price"),
            "reason says it is a price problem: {err}"
        );
    }

    #[test]
    fn validate_optional_msrp_map_may_be_blank_but_not_garbage() {
        let mut r = row("SKU-1", "Name", "$1.00", "$2.00");
        r.msrp = "$108.99".to_string();
        assert!(validate_import_row(&r).is_ok());
        r.msrp = "K7931X-001".to_string();
        assert!(validate_import_row(&r).is_err());
    }

    #[test]
    fn classification_for_size_paint_vs_sundry() {
        assert_eq!(classification_for_size(Some(3785)), ("paint_base", "gal"));
        assert_eq!(classification_for_size(Some(946)), ("paint_base", "gal"));
        assert_eq!(classification_for_size(None), ("sundry", "ea"));
    }

    #[test]
    fn single_product_prices_must_not_be_negative() {
        let ok = validate_single_product_prices(
            Decimal::from_str("60.00").unwrap(),
            Decimal::from_str("59.00").unwrap(),
            None,
            None,
        );
        assert!(ok.is_ok());
        assert!(
            validate_single_product_prices(
                Decimal::from_str("-1.00").unwrap(),
                Decimal::from_str("59.00").unwrap(),
                None,
                None,
            )
            .is_err()
        );
        assert!(
            validate_single_product_prices(
                Decimal::from_str("60.00").unwrap(),
                Decimal::from_str("59.00").unwrap(),
                Some(Decimal::from_str("-0.01").unwrap()),
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn create_single_product_defaults_active_when_absent() {
        let req: CreateSingleProduct = serde_json::from_value(serde_json::json!({
            "sku": "NEW-001",
            "name": "Test product",
            "list_price": "10.00",
            "standard_cost": "8.00",
        }))
        .unwrap();
        assert!(req.is_active);
        assert_eq!(req.product_type, None);
        assert_eq!(req.base_uom, None);
    }
}
