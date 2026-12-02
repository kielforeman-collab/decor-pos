//! Physical inventory counts: start, scan, and reconcile variances.

use chrono::{DateTime, Utc};
use df_db::DbError;
use df_db::models::{CountLine as CountLineRow, CountSnapshot, PhysicalCount as PhysicalCountRow};
use df_sync::Outbox;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

use super::inventory_outbox_entry;
use crate::edge::Edge;
use crate::error::EdgeError;

/// One scanned line of a physical count (API view over
/// `count_lines`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountLineView {
    pub product_id: Uuid,
    pub counted_qty: Decimal,
    pub system_qty: Decimal,
    pub variance_qty: Decimal,
    pub unit_cost: Decimal,
    /// Per-line note recorded at scan time (migration 0024);
    /// `None` when none was given.
    #[serde(default)]
    pub reason: Option<String>,
}

/// One snapshot line of a physical count: a product that was
/// in scope at count start, with the on-hand frozen at that
/// moment. `counted_qty` is `None` while the product is still
/// uncounted — those lines are outstanding, not zero counts, and
/// post nothing at reconcile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountSnapshotLine {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    pub snapshot_qty: Decimal,
    pub unit_cost: Decimal,
    pub counted_qty: Option<Decimal>,
    pub variance_qty: Option<Decimal>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Variance totals for a count, priced at each line's unit cost.
/// `over_*` covers counted-above-snapshot lines, `under_*`
/// counted-below; both are non-negative magnitudes, `net_value`
/// is `over_value - under_value`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CountVarianceSummary {
    pub counted_lines: usize,
    pub uncounted_lines: usize,
    pub lines_with_variance: usize,
    pub over_qty: Decimal,
    pub under_qty: Decimal,
    pub over_value: Decimal,
    pub under_value: Decimal,
    pub net_value: Decimal,
}

/// One variance posted by a count reconciliation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountAdjustment {
    pub product_id: Uuid,
    pub on_hand_before: Decimal,
    pub counted_qty: Decimal,
    /// `counted_qty - on_hand_before`; posted to the ledger as a
    /// `count_adj` entry (zero adjustments post nothing).
    pub adjustment: Decimal,
    /// On-hand frozen at count start (migration 0024); the
    /// variance is reported against this. For lines on a count
    /// started before snapshots existed this is the scan-time
    /// system quantity.
    #[serde(default)]
    pub snapshot_qty: Decimal,
    /// Per-line note recorded at scan time, if one was given.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A physical count with its lines. `status` is `open` |
/// `reconciled`. Only scanned lines are reconciled; unscanned
/// products are untouched. `adjustments` is empty while the count
/// is open.
///
/// `snapshot_lines` is the count sheet: every product that was
/// in scope at count start, with its frozen snapshot quantity
/// and the counted quantity when one has been recorded. Counts
/// started before migration 0024 have no snapshot rows — their
/// sheet is synthesized from the scanned lines instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalCount {
    pub id: Uuid,
    pub store_id: Uuid,
    pub status: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub filter_category: Option<String>,
    #[serde(default)]
    pub filter_line: Option<String>,
    #[serde(default)]
    pub filter_vendor_id: Option<Uuid>,
    pub lines: Vec<CountLineView>,
    pub adjustments: Vec<CountAdjustment>,
    #[serde(default)]
    pub snapshot_lines: Vec<CountSnapshotLine>,
    #[serde(default)]
    pub variance: CountVarianceSummary,
    pub created_at: DateTime<Utc>,
    pub counted_at: Option<DateTime<Utc>>,
}

/// The variance report for one count: the count sheet plus its
/// totals, served by `GET /inventory/counts/{id}/variance`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountVarianceReport {
    pub count_id: Uuid,
    pub store_id: Uuid,
    pub status: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub filter_category: Option<String>,
    #[serde(default)]
    pub filter_line: Option<String>,
    #[serde(default)]
    pub filter_vendor_id: Option<Uuid>,
    pub lines: Vec<CountSnapshotLine>,
    pub summary: CountVarianceSummary,
    pub created_at: DateTime<Utc>,
    pub counted_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartCountRequest {
    pub store_id: Option<Uuid>,
    /// Optional label ("Year-end 2026", "Paint wall").
    #[serde(default)]
    pub name: Option<String>,
    /// Scope filters (all optional; all empty = whole store).
    /// `category` matches `products.category`, `line_code`
    /// matches `products.line_code`, `vendor_id` matches
    /// `products.primary_vendor_id` (the old app's Department /
    /// line / Vendor filters on `FrmInventoryPhysical`).
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub line_code: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanCountRequest {
    pub product_id: Uuid,
    pub counted_qty: Decimal,
    /// Mobile PWA client-generated UUIDv7 for this scan (post-v1.3.0
    /// roadmap item 5): a replay of the same key returns the
    /// original count view instead of re-recording the line. Absent
    /// keys behave as before — no dedup.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Scanner-walk mode: when true `counted_qty` is *added* to
    /// the quantity already recorded for this product on this
    /// count (each barcode scan counts one more), instead of
    /// replacing it. Default false (absolute counted quantity).
    #[serde(default)]
    pub increment: bool,
    /// Optional per-line note ("damaged", "found in back"),
    /// stored on the line and carried into the posted adjustment.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Reconcile request: the body is empty apart from the optional
/// idempotency key — a replay of the same key returns the original
/// adjustments instead of posting the `count_adj` entries again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ReconcileCountRequest {
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountReconcileResponse {
    pub count_id: Uuid,
    pub store_id: Uuid,
    pub status: String,
    pub adjustments: Vec<CountAdjustment>,
}

/// A present-but-blank filter / label / reason normalises to
/// `None`; anything else is trimmed.
fn clean_opt(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Variance totals over a count sheet. Only counted lines
/// contribute to over/under; uncounted lines are outstanding.
fn variance_summary(lines: &[CountSnapshotLine]) -> CountVarianceSummary {
    let mut summary = CountVarianceSummary {
        counted_lines: 0,
        uncounted_lines: 0,
        lines_with_variance: 0,
        over_qty: Decimal::ZERO,
        under_qty: Decimal::ZERO,
        over_value: Decimal::ZERO,
        under_value: Decimal::ZERO,
        net_value: Decimal::ZERO,
    };
    for line in lines {
        let Some(variance) = line.variance_qty else {
            summary.uncounted_lines += 1;
            continue;
        };
        summary.counted_lines += 1;
        if variance == Decimal::ZERO {
            continue;
        }
        summary.lines_with_variance += 1;
        if variance > Decimal::ZERO {
            summary.over_qty += variance;
            summary.over_value += variance * line.unit_cost;
        } else {
            let under = -variance;
            summary.under_qty += under;
            summary.under_value += under * line.unit_cost;
        }
    }
    summary.net_value = summary.over_value - summary.under_value;
    summary
}

impl Edge {
    // --- physical counts ------------------------------------------------------

    /// Build the API view of a count from its rows. Adjustments are
    /// derived from the stored line variances (empty while open).
    /// The count sheet (`snapshot_lines`) comes from the frozen
    /// snapshot rows when the count has them; a pre-0024 count
    /// synthesizes its sheet from the scanned lines instead, so
    /// old counts keep their old shape.
    async fn count_view(&self, id: Uuid) -> Result<PhysicalCount, EdgeError> {
        let row = df_db::get_physical_count(self.pool(), id).await?;
        let lines = df_db::list_count_lines(self.pool(), id).await?;
        let snapshots = df_db::list_count_snapshots(self.pool(), id).await?;
        let products = df_db::list_products_for_org(self.pool(), self.config().org_id).await?;
        let by_id: HashMap<Uuid, &df_db::models::Product> =
            products.iter().map(|p| (p.id, p)).collect();
        let display = |product_id: Uuid| -> (String, String) {
            match by_id.get(&product_id) {
                Some(product) => (product.sku.clone(), product.name.clone()),
                None => (
                    product_id.to_string()[..8].to_string(),
                    "(unknown product)".to_string(),
                ),
            }
        };
        let mut views = Vec::with_capacity(lines.len());
        let mut adjustments = Vec::with_capacity(lines.len());
        let snapshot_qty: HashMap<Uuid, Decimal> = snapshots
            .iter()
            .map(|s| (s.product_id, s.snapshot_qty))
            .collect();
        for line in &lines {
            views.push(CountLineView {
                product_id: line.product_id,
                counted_qty: line.counted_qty,
                system_qty: line.system_qty,
                variance_qty: line.variance_qty,
                unit_cost: line.unit_cost,
                reason: line.reason.clone(),
            });
            if row.status == "reconciled" {
                adjustments.push(CountAdjustment {
                    product_id: line.product_id,
                    on_hand_before: line.system_qty,
                    counted_qty: line.counted_qty,
                    adjustment: line.variance_qty,
                    snapshot_qty: snapshot_qty
                        .get(&line.product_id)
                        .copied()
                        .unwrap_or(line.system_qty),
                    reason: line.reason.clone(),
                });
            }
        }
        let mut sheet: Vec<CountSnapshotLine> =
            Vec::with_capacity(snapshots.len().max(lines.len()));
        if snapshots.is_empty() {
            for line in &lines {
                let (sku, name) = display(line.product_id);
                sheet.push(CountSnapshotLine {
                    product_id: line.product_id,
                    sku,
                    name,
                    snapshot_qty: line.system_qty,
                    unit_cost: line.unit_cost,
                    counted_qty: Some(line.counted_qty),
                    variance_qty: Some(line.variance_qty),
                    reason: line.reason.clone(),
                });
            }
        } else {
            let scanned: HashMap<Uuid, &CountLineRow> =
                lines.iter().map(|l| (l.product_id, l)).collect();
            for snapshot in &snapshots {
                let (sku, name) = display(snapshot.product_id);
                let line = scanned.get(&snapshot.product_id);
                sheet.push(CountSnapshotLine {
                    product_id: snapshot.product_id,
                    sku,
                    name,
                    snapshot_qty: snapshot.snapshot_qty,
                    unit_cost: snapshot.unit_cost,
                    counted_qty: line.map(|l| l.counted_qty),
                    variance_qty: line.map(|l| l.counted_qty - snapshot.snapshot_qty),
                    reason: line.and_then(|l| l.reason.clone()),
                });
            }
            // A product scanned after the count started (outside
            // the snapshot scope) still belongs on the sheet.
            for line in &lines {
                if !snapshot_qty.contains_key(&line.product_id) {
                    let (sku, name) = display(line.product_id);
                    sheet.push(CountSnapshotLine {
                        product_id: line.product_id,
                        sku,
                        name,
                        snapshot_qty: line.system_qty,
                        unit_cost: line.unit_cost,
                        counted_qty: Some(line.counted_qty),
                        variance_qty: Some(line.variance_qty),
                        reason: line.reason.clone(),
                    });
                }
            }
        }
        sheet.sort_by(|a, b| a.sku.cmp(&b.sku));
        let variance = variance_summary(&sheet);
        Ok(PhysicalCount {
            id: row.id,
            store_id: row.store_id,
            status: row.status,
            name: row.name,
            filter_category: row.filter_category,
            filter_line: row.filter_line,
            filter_vendor_id: row.filter_vendor_id,
            lines: views,
            adjustments,
            snapshot_lines: sheet,
            variance,
            created_at: row.created_at,
            counted_at: row.counted_at,
        })
    }

    /// The variance report for one count: the count sheet plus its
    /// totals, as served by `GET /inventory/counts/{id}/variance`.
    pub async fn count_variance(&self, id: Uuid) -> Result<CountVarianceReport, EdgeError> {
        let view = self.count_view(id).await?;
        Ok(CountVarianceReport {
            count_id: view.id,
            store_id: view.store_id,
            status: view.status,
            name: view.name,
            filter_category: view.filter_category,
            filter_line: view.filter_line,
            filter_vendor_id: view.filter_vendor_id,
            lines: view.snapshot_lines,
            summary: view.variance,
            created_at: view.created_at,
            counted_at: view.counted_at,
        })
    }

    /// Start an open count at a store, snapshotting the on-hand of
    /// every in-scope product at this moment (whole store when no
    /// filters are given). The snapshot and the count row land in
    /// one transaction, so the sheet always matches the start.
    pub async fn start_count(
        &self,
        request: StartCountRequest,
    ) -> Result<PhysicalCount, EdgeError> {
        let name = clean_opt(&request.name);
        if name.as_ref().is_some_and(|name| name.chars().count() > 200) {
            return Err(EdgeError::InvalidInput(
                "count name must be at most 200 characters".to_string(),
            ));
        }
        let category = clean_opt(&request.category);
        let line_code = clean_opt(&request.line_code);
        let store_id = self.store_or_default(request.store_id);
        let products = df_db::list_products_for_org(self.pool(), self.config().org_id).await?;
        let balances = self.inventory_balances(store_id).await?;
        let on_hand: HashMap<Uuid, Decimal> =
            balances.iter().map(|b| (b.product_id, b.on_hand)).collect();
        let id = Uuid::now_v7();
        let mut in_scope = Vec::new();
        for product in &products {
            if let Some(category) = &category {
                if product.category.as_deref() != Some(category.as_str()) {
                    continue;
                }
            }
            if let Some(line_code) = &line_code {
                if product.line_code.as_deref() != Some(line_code.as_str()) {
                    continue;
                }
            }
            if let Some(vendor_id) = request.vendor_id {
                if product.primary_vendor_id != Some(vendor_id) {
                    continue;
                }
            }
            in_scope.push(CountSnapshot {
                id: Uuid::now_v7(),
                count_id: id,
                product_id: product.id,
                snapshot_qty: on_hand.get(&product.id).copied().unwrap_or(Decimal::ZERO),
                unit_cost: product.avg_cost,
            });
        }
        let mut db_tx = self.pool().begin().await.map_err(DbError::Sqlx)?;
        df_db::insert_physical_count(
            &mut *db_tx,
            &PhysicalCountRow {
                id,
                store_id,
                status: "open".to_string(),
                counted_at: None,
                created_at: Utc::now(),
                name,
                filter_category: category,
                filter_line: line_code,
                filter_vendor_id: request.vendor_id,
            },
        )
        .await?;
        for snapshot in &in_scope {
            df_db::insert_count_snapshot(&mut *db_tx, snapshot).await?;
        }
        db_tx.commit().await.map_err(DbError::Sqlx)?;
        self.count_view(id).await
    }

    /// Counts at a store, newest first.
    pub async fn list_counts(&self, store_id: Uuid) -> Result<Vec<PhysicalCount>, EdgeError> {
        let rows = df_db::list_physical_counts_for_store(self.pool(), store_id).await?;
        let mut views = Vec::with_capacity(rows.len());
        for row in rows {
            views.push(self.count_view(row.id).await?);
        }
        Ok(views)
    }

    /// Record (or replace) the counted quantity for one product on
    /// an open count. The `count_lines` row stores the system
    /// quantity at scan time and the variance against it; reconcile
    /// recomputes both against the on-hand at reconcile time.
    ///
    /// With `increment` the scan adds to the quantity already
    /// recorded for this product (a scanner walk: each scan counts
    /// one more); otherwise it replaces it. `system_qty` prefers
    /// the count's frozen snapshot for the product, falling back
    /// to the live on-hand for products scanned outside the
    /// snapshot scope (or on pre-0024 counts). `reason` is an
    /// optional per-line note, kept on the line and carried into
    /// the posted adjustment.
    ///
    /// Idempotency (post-v1.3.0 roadmap item 5): a replayed
    /// `idempotency_key` returns the stored count view. The check
    /// runs before the status gate, and again on the gate's error
    /// path, so a replay that arrives after the count reconciled
    /// (or a concurrent duplicate whose twin already recorded)
    /// still returns the original view instead of an error.
    pub async fn scan_count(
        &self,
        id: Uuid,
        request: ScanCountRequest,
    ) -> Result<PhysicalCount, EdgeError> {
        if request.counted_qty < Decimal::ZERO {
            return Err(EdgeError::InvalidInput(format!(
                "counted qty must not be negative: {}",
                request.counted_qty
            )));
        }
        let reason = clean_opt(&request.reason);
        if reason
            .as_ref()
            .is_some_and(|reason| reason.chars().count() > 200)
        {
            return Err(EdgeError::InvalidInput(
                "count reason must be at most 200 characters".to_string(),
            ));
        }
        let key = request
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string);
        if let Some(replayed) = self.replayed_count(&key, df_db::flow::COUNT_SCAN).await? {
            return Ok(replayed);
        }
        let count = df_db::get_physical_count(self.pool(), id).await?;
        if count.status != "open" {
            if let Some(replayed) = self.replayed_count(&key, df_db::flow::COUNT_SCAN).await? {
                return Ok(replayed);
            }
            return Err(EdgeError::InvalidInput(format!(
                "physical count {} is {} and cannot be scanned",
                count.id, count.status
            )));
        }
        let product = df_db::get_product(self.pool(), request.product_id).await?;
        let snapshots = df_db::list_count_snapshots(self.pool(), id).await?;
        let system_qty = match snapshots
            .iter()
            .find(|s| s.product_id == request.product_id)
        {
            Some(snapshot) => snapshot.snapshot_qty,
            None => {
                df_db::inventory_on_hand(self.pool(), count.store_id, request.product_id).await?
            }
        };
        let existing = df_db::list_count_lines(self.pool(), id)
            .await?
            .into_iter()
            .find(|l| l.product_id == request.product_id);
        let counted_qty = if request.increment {
            let already = existing
                .as_ref()
                .map(|l| l.counted_qty)
                .unwrap_or(Decimal::ZERO);
            already + request.counted_qty
        } else {
            request.counted_qty
        };
        // A scan that carries no reason keeps the note already on
        // the line (an increment scan mid-walk must not erase the
        // reason recorded with the first scan); a reason that is
        // given replaces it.
        let reason = reason.or_else(|| existing.and_then(|l| l.reason));
        let mut db_tx = self.pool().begin().await.map_err(DbError::Sqlx)?;
        sqlx::query("DELETE FROM count_lines WHERE count_id = $1 AND product_id = $2")
            .bind(id.to_string())
            .bind(request.product_id.to_string())
            .execute(&mut *db_tx)
            .await
            .map_err(DbError::Sqlx)?;
        df_db::insert_count_line(
            &mut *db_tx,
            &CountLineRow {
                id: Uuid::now_v7(),
                count_id: id,
                product_id: request.product_id,
                counted_qty,
                system_qty,
                variance_qty: counted_qty - system_qty,
                unit_cost: product.avg_cost,
                reason,
            },
        )
        .await?;
        db_tx.commit().await.map_err(DbError::Sqlx)?;
        let view = self.count_view(id).await?;
        self.record_count_replay(&key, df_db::flow::COUNT_SCAN, id, &view)
            .await?;
        Ok(view)
    }

    /// The stored count view for a replayed idempotency key, if
    /// this mutation was already applied. `None` when no key was
    /// sent or the key was never applied.
    async fn replayed_count(
        &self,
        key: &Option<String>,
        flow: &str,
    ) -> Result<Option<PhysicalCount>, EdgeError> {
        let Some(key) = key else {
            return Ok(None);
        };
        let Some(stored) = df_db::get_mobile_idempotency_result(self.pool(), flow, key).await?
        else {
            return Ok(None);
        };
        let view: PhysicalCount = serde_json::from_str(&stored.result_json).map_err(|err| {
            EdgeError::InvalidInput(format!(
                "stored count result for idempotency key {key} is corrupt: {err}"
            ))
        })?;
        Ok(Some(view))
    }

    /// Record a count mutation's result for its idempotency key
    /// (no-op when no key was sent). A concurrent replay that
    /// already inserted the same key is a no-op at the DB layer
    /// (`ON CONFLICT DO NOTHING`).
    async fn record_count_replay(
        &self,
        key: &Option<String>,
        flow: &str,
        resource_id: Uuid,
        view: &PhysicalCount,
    ) -> Result<(), EdgeError> {
        let Some(key) = key else {
            return Ok(());
        };
        let result_json = serde_json::to_string(view).map_err(|err| {
            EdgeError::InvalidInput(format!(
                "count result for idempotency key {key} could not be serialised: {err}"
            ))
        })?;
        df_db::insert_mobile_idempotency_result(
            self.pool(),
            &df_db::MobileIdempotencyRow {
                idempotency_key: key.clone(),
                flow: flow.to_string(),
                resource_id: Some(resource_id),
                result_json,
                created_at: Utc::now(),
            },
        )
        .await?;
        Ok(())
    }

    /// Reconcile an open count: for every scanned line, post a
    /// `count_adj` ledger entry of `counted - on_hand` (zero
    /// adjustments post nothing) and rewrite the line row with the
    /// final system quantity and variance, then mark the count
    /// reconciled — all in one transaction, so reconciled on-hand
    /// equals the counted quantity. A reconciled count cannot be
    /// scanned or reconciled again.
    ///
    /// The adjustment is `counted - on_hand at reconcile time`,
    /// not `counted - snapshot`: the variance is *reported*
    /// against the snapshot, but posting against live on-hand is
    /// what makes on-hand equal the physical count — a sale that
    /// lands mid-count is not double-counted as shrinkage. When
    /// nothing sells mid-count the two are identical, and the
    /// response carries both (`snapshot_qty` beside
    /// `on_hand_before`) so the difference is auditable. The
    /// per-line scan reason, when one was recorded, is carried
    /// into the adjustment.
    ///
    /// Idempotency (post-v1.3.0 roadmap item 5): a replayed
    /// `idempotency_key` returns the stored reconcile response —
    /// the `count_adj` entries are posted exactly once. Same
    /// check-before-gate shape as [`Edge::scan_count`].
    pub async fn reconcile_count(
        &self,
        id: Uuid,
        request: ReconcileCountRequest,
    ) -> Result<CountReconcileResponse, EdgeError> {
        let key = request
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string);
        if let Some(replayed) = self.replayed_reconcile(&key).await? {
            return Ok(replayed);
        }
        let count = df_db::get_physical_count(self.pool(), id).await?;
        if count.status != "open" {
            if let Some(replayed) = self.replayed_reconcile(&key).await? {
                return Ok(replayed);
            }
            return Err(EdgeError::InvalidInput(format!(
                "physical count {} is {} and cannot be reconciled",
                count.id, count.status
            )));
        }
        let lines = df_db::list_count_lines(self.pool(), id).await?;
        let snapshots = df_db::list_count_snapshots(self.pool(), id).await?;
        let snapshot_qty: HashMap<Uuid, Decimal> = snapshots
            .iter()
            .map(|s| (s.product_id, s.snapshot_qty))
            .collect();
        // Read on-hand before opening the transaction (the pool may
        // hold a single connection for :memory: SQLite; a live
        // concurrent sale between this read and the post is a
        // genuine race, documented here rather than hidden).
        let now = Utc::now();
        let mut adjustments: Vec<CountAdjustment> = Vec::with_capacity(lines.len());
        let mut rewrites: Vec<CountLineRow> = Vec::with_capacity(lines.len());
        for line in &lines {
            let on_hand_before =
                df_db::inventory_on_hand(self.pool(), count.store_id, line.product_id).await?;
            let adjustment = line.counted_qty - on_hand_before;
            adjustments.push(CountAdjustment {
                product_id: line.product_id,
                on_hand_before,
                counted_qty: line.counted_qty,
                adjustment,
                snapshot_qty: snapshot_qty
                    .get(&line.product_id)
                    .copied()
                    .unwrap_or(line.system_qty),
                reason: line.reason.clone(),
            });
            rewrites.push(CountLineRow {
                id: Uuid::now_v7(),
                count_id: id,
                product_id: line.product_id,
                counted_qty: line.counted_qty,
                system_qty: on_hand_before,
                variance_qty: adjustment,
                unit_cost: line.unit_cost,
                reason: line.reason.clone(),
            });
        }
        let mut db_tx = self.pool().begin().await.map_err(DbError::Sqlx)?;
        for (line, rewrite) in lines.iter().zip(rewrites.iter()) {
            let adjustment = rewrite.variance_qty;
            if adjustment != Decimal::ZERO {
                let entry = df_db::models::InventoryLedgerEntry {
                    id: Uuid::now_v7(),
                    org_id: self.config().org_id,
                    store_id: count.store_id,
                    product_id: line.product_id,
                    lot_number: None,
                    delta_on_hand: adjustment,
                    delta_committed: Decimal::ZERO,
                    delta_on_order: Decimal::ZERO,
                    delta_in_transit: Decimal::ZERO,
                    unit_cost: line.unit_cost,
                    reason_type: "count_adj".to_string(),
                    reference_id: id,
                    created_at: now,
                };
                df_db::insert_inventory_delta(&mut *db_tx, &entry).await?;
                let outbox = inventory_outbox_entry(count.store_id, &entry);
                Outbox::enqueue_exec(&mut *db_tx, &outbox).await?;
            }
            sqlx::query("DELETE FROM count_lines WHERE id = $1")
                .bind(line.id.to_string())
                .execute(&mut *db_tx)
                .await
                .map_err(DbError::Sqlx)?;
            df_db::insert_count_line(&mut *db_tx, rewrite).await?;
        }
        // Same statement as `df-db::ar::reconcile_physical_count`,
        // inside this transaction (see the module docs).
        sqlx::query(
            "UPDATE physical_counts SET status = 'reconciled', counted_at = $1 WHERE id = $2",
        )
        .bind(now.to_rfc3339())
        .bind(id.to_string())
        .execute(&mut *db_tx)
        .await
        .map_err(DbError::Sqlx)?;
        db_tx.commit().await.map_err(DbError::Sqlx)?;
        let response = CountReconcileResponse {
            count_id: id,
            store_id: count.store_id,
            status: "reconciled".to_string(),
            adjustments,
        };
        if let Some(key) = &key {
            let result_json = serde_json::to_string(&response).map_err(|err| {
                EdgeError::InvalidInput(format!(
                    "reconcile result for idempotency key {key} could not be serialised: {err}"
                ))
            })?;
            df_db::insert_mobile_idempotency_result(
                self.pool(),
                &df_db::MobileIdempotencyRow {
                    idempotency_key: key.clone(),
                    flow: df_db::flow::COUNT_RECONCILE.to_string(),
                    resource_id: Some(id),
                    result_json,
                    created_at: Utc::now(),
                },
            )
            .await?;
        }
        Ok(response)
    }

    /// The stored reconcile response for a replayed idempotency
    /// key, if this reconcile was already applied.
    async fn replayed_reconcile(
        &self,
        key: &Option<String>,
    ) -> Result<Option<CountReconcileResponse>, EdgeError> {
        let Some(key) = key else {
            return Ok(None);
        };
        let Some(stored) =
            df_db::get_mobile_idempotency_result(self.pool(), df_db::flow::COUNT_RECONCILE, key)
                .await?
        else {
            return Ok(None);
        };
        let response: CountReconcileResponse =
            serde_json::from_str(&stored.result_json).map_err(|err| {
                EdgeError::InvalidInput(format!(
                    "stored reconcile result for idempotency key {key} is corrupt: {err}"
                ))
            })?;
        Ok(Some(response))
    }
}
