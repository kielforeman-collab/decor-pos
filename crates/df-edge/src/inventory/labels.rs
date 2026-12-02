//! Barcode labels (decompile idea #10, `FrmInventoryBarCodeLabels`).
//!
//! A label run is a list of products with a copy count each. Every
//! label carries the same content as the single-product shelf tag
//! ([`Edge::shelf_tag`]): SKU, product name, current list price in
//! the store currency, and a barcode — the product's UPC when one is
//! stored, falling back to the SKU (Code 128 encodes it verbatim).
//! The ZPL for each label comes from the real `df-hw` template
//! (`df_hw::shelf_label_zpl`); nothing here generates ZPL itself.
//!
//! Two endpoints share one request shape:
//!
//! * `POST /inventory/labels/preview` — expand the run and return
//!   the labels (with their ZPL) so the counter can render the
//!   Avery 5160 sheet (3 columns x 10 rows, 30 labels per sheet)
//!   in the browser and print it on any printer. `start_row` /
//!   `start_column` (1-based, like the old app's first-label
//!   spinners) skip that many cells at the top of the first sheet,
//!   so a partly-used sheet is not wasted. The ZPL roll print
//!   ignores the start position — a roll has no cells to skip.
//! * `POST /inventory/labels/print` — the same expansion, then the
//!   concatenated ZPL is sent to the edge's configured ZPL label
//!   printer. When no label printer is configured this fails with
//!   [`EdgeError::NoLabelPrinter`] (503) — it never pretends the
//!   labels printed.
//!
//! Caps keep one run from becoming an unbounded print job:
//! at most 50 products (the product-search cap), 1–99 copies per
//! product, 300 labels total (ten full Avery sheets). No migration:
//! label runs are generated on demand and never stored.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;
use crate::inventory::ShelfTagResponse;

/// Most products in one label run (matches the product-search cap).
pub const MAX_LABEL_ITEMS: usize = 50;
/// Most copies of one product in a run.
pub const MAX_COPIES_PER_ITEM: u32 = 99;
/// Most labels in one run — ten full Avery 5160 sheets.
pub const MAX_TOTAL_LABELS: usize = 300;
/// Avery 5160 sheet geometry: 3 columns x 10 rows.
pub const AVERY_5160_COLUMNS: usize = 3;
pub const AVERY_5160_ROWS: usize = 10;

/// One product in a label run, with how many copies to print.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarcodeLabelItem {
    pub product_id: Uuid,
    pub copies: u32,
}

/// A label run: products + copy counts, plus the first-label
/// position on an Avery 5160 sheet (1-based; both default to 1,
/// the top-left cell). The start position only affects the sheet
/// preview — the ZPL roll print ignores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarcodeLabelsRequest {
    pub items: Vec<BarcodeLabelItem>,
    #[serde(default = "default_start_row")]
    pub start_row: u32,
    #[serde(default = "default_start_column")]
    pub start_column: u32,
}

fn default_start_row() -> u32 {
    1
}

fn default_start_column() -> u32 {
    1
}

/// The expanded run: one [`ShelfTagResponse`] per printed label
/// (copies expanded in request order), plus the sheet offset — the
/// number of blank cells before the first label on the first
/// Avery 5160 sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarcodeLabelsResponse {
    pub labels: Vec<ShelfTagResponse>,
    pub total_labels: usize,
    pub start_offset: usize,
}

/// Result of a ZPL print run: how many labels went to the printer
/// and which printer took them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrintBarcodeLabelsResponse {
    pub labels_printed: usize,
    pub printer: String,
}

impl Edge {
    /// Expand a label run into one [`ShelfTagResponse`] per printed
    /// label. Validates the caps and the sheet start position; an
    /// unknown product id fails the whole run (404, nothing is
    /// expanded) so a run never prints a partial set.
    pub async fn barcode_labels(
        &self,
        request: BarcodeLabelsRequest,
    ) -> Result<BarcodeLabelsResponse, EdgeError> {
        if request.items.is_empty() {
            return Err(EdgeError::InvalidInput(
                "items must not be empty".to_string(),
            ));
        }
        if request.items.len() > MAX_LABEL_ITEMS {
            return Err(EdgeError::InvalidInput(format!(
                "items exceeds the {}-product label-run limit: {}",
                MAX_LABEL_ITEMS,
                request.items.len()
            )));
        }
        if request.start_row < 1 || request.start_row > AVERY_5160_ROWS as u32 {
            return Err(EdgeError::InvalidInput(format!(
                "start_row must be 1..={}: {}",
                AVERY_5160_ROWS, request.start_row
            )));
        }
        if request.start_column < 1 || request.start_column > AVERY_5160_COLUMNS as u32 {
            return Err(EdgeError::InvalidInput(format!(
                "start_column must be 1..={}: {}",
                AVERY_5160_COLUMNS, request.start_column
            )));
        }
        let mut total: usize = 0;
        for item in &request.items {
            if item.copies < 1 || item.copies > MAX_COPIES_PER_ITEM {
                return Err(EdgeError::InvalidInput(format!(
                    "copies for {} must be 1..={}: {}",
                    item.product_id, MAX_COPIES_PER_ITEM, item.copies
                )));
            }
            total += item.copies as usize;
        }
        if total > MAX_TOTAL_LABELS {
            return Err(EdgeError::InvalidInput(format!(
                "label run exceeds the {}-label limit: {}",
                MAX_TOTAL_LABELS, total
            )));
        }
        let mut labels = Vec::with_capacity(total);
        for item in &request.items {
            // Reuses the shelf-tag content + ZPL verbatim: list
            // price, UPC-or-SKU barcode, df-hw template.
            let tag = self.shelf_tag(item.product_id).await?;
            for _ in 0..item.copies {
                labels.push(tag.clone());
            }
        }
        let start_offset = ((request.start_row - 1) * AVERY_5160_COLUMNS as u32
            + (request.start_column - 1)) as usize;
        Ok(BarcodeLabelsResponse {
            labels,
            total_labels: total,
            start_offset,
        })
    }

    /// Expand a label run and send the concatenated ZPL to the
    /// edge's configured ZPL label printer. Fails with
    /// [`EdgeError::NoLabelPrinter`] (503) when no label printer
    /// is configured — the caller must surface that message, not
    /// report a print that never happened. A printer I/O failure
    /// surfaces as [`EdgeError::Hw`]; nothing is retried here.
    pub async fn print_barcode_labels(
        &self,
        request: BarcodeLabelsRequest,
    ) -> Result<PrintBarcodeLabelsResponse, EdgeError> {
        let preview = self.barcode_labels(request).await?;
        let Some(printer) = self.zpl_printer() else {
            return Err(EdgeError::NoLabelPrinter(
                "no ZPL label printer configured — set one in Admin → Store hardware (label printer host/port)".to_string(),
            ));
        };
        let zpl: String = preview
            .labels
            .iter()
            .map(|label| label.zpl.as_str())
            .collect();
        printer.print(zpl.as_bytes()).map_err(EdgeError::Hw)?;
        Ok(PrintBarcodeLabelsResponse {
            labels_printed: preview.total_labels,
            printer: printer.name().to_string(),
        })
    }
}
