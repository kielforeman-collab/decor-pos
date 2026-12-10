//! Bidirectional reference sync: customers + products (post-v1.2.9
//! roadmap item 5).
//!
//! Ledger deltas and transactions flow edge → HQ through the outbox
//! (see [`crate::outbox`]); reference rows are mutable, so they
//! replicate in **both** directions on the same machinery:
//!
//! * **Push (edge → HQ).** Customer/product edits are not enqueued
//!   at their mutation sites (the counter, the GUI import, the
//!   migrator all write rows directly). Instead
//!   [`enqueue_reference_changes`] sweeps the local `customers` /
//!   `products` tables at sync time and enqueues one `customer` /
//!   `product` outbox entry per row whose full-row snapshot differs
//!   from its last-enqueued snapshot. The payload is the whole row
//!   (the `rp_db::models::Customer` / `Product` struct as JSON) plus
//!   a `sync_version` — the outbox entry's creation time. Rows carry
//!   no `updated_at` column, so the entry time **is** the version
//!   (see the rule-3 note in [`crate::resolve`]).
//! * **Apply (HQ).** [`DbHq`](crate::db::DbHq) and
//!   [`MemoryHq`](crate::sink::MemoryHq) apply reference entries by
//!   rule 3 (newest version wins; equal versions break toward the
//!   incoming record, per [`crate::resolve::resolve_reference`]).
//!   The losing version is never silently overwritten: it is kept
//!   in the audit trail — `sync_conflicts` on the DB HQ (reason
//!   prefixed `reference superseded by`), [`MemoryHq`]'s in-memory
//!   audit list in tests. A replay (same entry id) is a duplicate,
//!   never a second write.
//! * **Pull (HQ → edge).** [`ReferenceSource::list_reference`]
//!   returns HQ's current snapshots with their versions
//!   ([`list_reference_snapshots`], served over HTTP by
//!   `GET /api/v1/sync/reference`). [`apply_reference_pull`]
//!   applies them to the edge DB with the conflict-safe rule:
//!   a missing local row is inserted; an identical row is skipped;
//!   a local row that differs from its last-enqueued snapshot is
//!   **dirty** (an unpushed local edit) and is NEVER overwritten —
//!   it stays local and the next sweep pushes it, so HQ's
//!   newest-wins resolves it; a clean local row is replaced only
//!   when HQ's version is strictly newer, and an HQ snapshot that
//!   is older-or-equal but different is a genuine conflict — the
//!   edge re-asserts its clean row with a fresh version (enqueued
//!   for the next push) and counts it in
//!   [`PullReport::conflicts`], so the divergence converges on the
//!   next cycle instead of persisting forever.
//!
//! No second sync protocol is invented: entries are ordinary outbox
//! rows, idempotency is `sync_applied_entries`, and conflicts reuse
//! `sync_conflicts`. Money stays `rust_decimal::Decimal` (the row
//! structs carry it); no COLORx code.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use rp_db::models::{Customer, Product};
use serde::{Deserialize, Serialize};
use sqlx::{AnyPool, Executor, Row};
use uuid::Uuid;

use crate::error::SyncError;
use crate::outbox::{Outbox, OutboxEntry};

/// Outbox `aggregate_type`s that carry reference rows.
pub const REFERENCE_TYPES: [&str; 2] = ["customer", "product"];

/// Payload key carrying a reference entry's version (RFC 3339).
/// The version is the outbox entry's creation time: customers and
/// products carry no `updated_at` column.
pub const SYNC_VERSION_KEY: &str = "sync_version";

/// One reference row as HQ serves it for a pull: the full-row
/// snapshot plus the version of the newest applied entry that
/// produced it (`None` when the row was seeded directly on HQ and
/// never arrived through sync — treated as the oldest version).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReferenceSnapshot {
    pub aggregate_type: String,
    pub aggregate_id: Uuid,
    pub version: Option<DateTime<Utc>>,
    pub payload: serde_json::Value,
}

/// Outcome of applying one HQ → edge pull batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullReport {
    /// HQ snapshots inserted or applied over a clean local row.
    pub applied: usize,
    /// Snapshots identical to the local row (no-op).
    pub identical: usize,
    /// Snapshots skipped because the local row holds an unpushed
    /// edit (dirty) — kept local, resolved by the next push.
    pub skipped_dirty: usize,
    /// Genuine conflicts (HQ older-or-equal but different):
    /// the clean local row was re-asserted with a fresh version
    /// for the next push.
    pub conflicts: usize,
}

impl PullReport {
    pub fn empty() -> Self {
        Self {
            applied: 0,
            identical: 0,
            skipped_dirty: 0,
            conflicts: 0,
        }
    }
}

/// Outcome of one full bidirectional cycle (sweep → push → pull).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalSyncReport {
    /// Reference entries the sweep enqueued for local edits.
    pub reference_enqueued: usize,
    /// The edge → HQ push report (from [`crate::sink::HqSink`]).
    pub push: crate::sink::ApplyReport,
    /// The HQ → edge pull report.
    pub pull: PullReport,
}

/// A source of HQ reference snapshots for a pull (in-process
/// [`crate::sink::MemoryHq`] or remote HQ over HTTP —
/// [`crate::remote::RemoteHq`]). Same boxed-future shape as
/// [`crate::sink::HqSink`] (a literal `async fn` in the trait is
/// not dyn-compatible).
pub trait ReferenceSource: Send + Sync {
    fn list_reference<'a>(
        &'a self,
        aggregate_type: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ReferenceSnapshot>, SyncError>> + Send + 'a>>;
}

/// The last-enqueued reference state of one aggregate, from the
/// local outbox — the baseline the sweep and the pull compare
/// local rows against.
#[derive(Debug, Clone)]
pub struct ReferenceEntryState {
    pub entry_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub payload: serde_json::Value,
}

// --- snapshots -------------------------------------------------------------

/// Full-row snapshot of a customer (struct JSON; no version key —
/// the caller stamps one with [`with_version`]).
pub fn customer_snapshot(customer: &Customer) -> serde_json::Value {
    serde_json::to_value(customer).unwrap_or(serde_json::Value::Null)
}

/// Full-row snapshot of a product (struct JSON; no version key).
pub fn product_snapshot(product: &Product) -> serde_json::Value {
    serde_json::to_value(product).unwrap_or(serde_json::Value::Null)
}

/// Stamp a snapshot with its version (the outbox entry's creation
/// time, RFC 3339). Parsing ignores the key (neither model denies
/// unknown fields), so a stamped payload round-trips through the
/// row structs unchanged.
pub fn with_version(mut payload: serde_json::Value, version: DateTime<Utc>) -> serde_json::Value {
    if let serde_json::Value::Object(map) = &mut payload {
        map.insert(
            SYNC_VERSION_KEY.to_string(),
            serde_json::Value::String(version.to_rfc3339()),
        );
    }
    payload
}

/// The version stamped on a reference payload, if any.
pub fn snapshot_version(payload: &serde_json::Value) -> Option<DateTime<Utc>> {
    payload
        .get(SYNC_VERSION_KEY)
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc))
}

/// A payload with its version key removed, for content comparison
/// (a fresh snapshot has no version; a stored one does).
/// Crate-visible for [`crate::db::DbHq`]'s loser comparison.
pub(crate) fn strip_version_for_compare(payload: &serde_json::Value) -> serde_json::Value {
    strip_version(payload)
}

/// A payload with its version key removed, for content comparison
/// (a fresh snapshot has no version; a stored one does).
fn strip_version(payload: &serde_json::Value) -> serde_json::Value {
    let mut payload = payload.clone();
    if let serde_json::Value::Object(map) = &mut payload {
        map.remove(SYNC_VERSION_KEY);
    }
    payload
}

/// Parse a stamped payload back into a customer row. `None` when
/// the payload is not a customer (unparseable entries are recorded
/// applied and skipped by the sinks, like unparseable transactions).
pub fn parse_customer_snapshot(payload: &serde_json::Value) -> Option<Customer> {
    serde_json::from_value(payload.clone()).ok()
}

/// Parse a stamped payload back into a product row.
pub fn parse_product_snapshot(payload: &serde_json::Value) -> Option<Product> {
    serde_json::from_value(payload.clone()).ok()
}

// --- binding helpers (rp-db text encoding; sqlx `Any` has no
// Uuid/Decimal codecs) -------------------------------------------------------

fn uuid_str(id: Uuid) -> String {
    id.to_string()
}

fn opt_uuid_str(id: Option<Uuid>) -> Option<String> {
    id.map(|id| id.to_string())
}

fn dec_str(d: rust_decimal::Decimal) -> String {
    d.to_string()
}

fn opt_dec_str(d: Option<rust_decimal::Decimal>) -> Option<String> {
    d.map(|d| d.to_string())
}

fn opt_date_str(d: Option<chrono::NaiveDate>) -> Option<String> {
    d.map(|d| d.format("%Y-%m-%d").to_string())
}

/// Full-row customer upsert (insert, or replace every column on id
/// conflict). `ON CONFLICT(id) DO UPDATE` works on both SQLite
/// (3.24+) and PostgreSQL, like the existing `ON CONFLICT(entry_id)
/// DO NOTHING` in the sync tables. Runs on any executor, so
/// [`crate::db::DbHq`] can apply it inside its batch transaction
/// and the edge pull can apply it straight on the pool.
pub async fn upsert_customer_exec<'e, E>(executor: E, customer: &Customer) -> Result<(), SyncError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    sqlx::query(
        "INSERT INTO customers (id, org_id, account_number, customer_type, company_name, first_name, last_name, email, phone, price_level_id, salesperson_id, tax_exempt_cert, tax_exempt_expires, charge_enabled, credit_limit, payment_terms, terms_days, finance_rate_pct_monthly, credit_hold, require_po_number, require_job_name, portal_enabled, address_line1, address_line2, city, province, postal_code, notes) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28) ON CONFLICT(id) DO UPDATE SET org_id = excluded.org_id, account_number = excluded.account_number, customer_type = excluded.customer_type, company_name = excluded.company_name, first_name = excluded.first_name, last_name = excluded.last_name, email = excluded.email, phone = excluded.phone, price_level_id = excluded.price_level_id, salesperson_id = excluded.salesperson_id, tax_exempt_cert = excluded.tax_exempt_cert, tax_exempt_expires = excluded.tax_exempt_expires, charge_enabled = excluded.charge_enabled, credit_limit = excluded.credit_limit, payment_terms = excluded.payment_terms, terms_days = excluded.terms_days, finance_rate_pct_monthly = excluded.finance_rate_pct_monthly, credit_hold = excluded.credit_hold, require_po_number = excluded.require_po_number, require_job_name = excluded.require_job_name, portal_enabled = excluded.portal_enabled, address_line1 = excluded.address_line1, address_line2 = excluded.address_line2, city = excluded.city, province = excluded.province, postal_code = excluded.postal_code, notes = excluded.notes",
    )
    .bind(uuid_str(customer.id))
    .bind(uuid_str(customer.org_id))
    .bind(&customer.account_number)
    .bind(&customer.customer_type)
    .bind(&customer.company_name)
    .bind(&customer.first_name)
    .bind(&customer.last_name)
    .bind(&customer.email)
    .bind(&customer.phone)
    .bind(opt_uuid_str(customer.price_level_id))
    .bind(opt_uuid_str(customer.salesperson_id))
    .bind(&customer.tax_exempt_cert)
    .bind(opt_date_str(customer.tax_exempt_expires))
    .bind(customer.charge_enabled)
    .bind(dec_str(customer.credit_limit))
    .bind(&customer.payment_terms)
    .bind(customer.terms_days)
    .bind(opt_dec_str(customer.finance_rate_pct_monthly))
    .bind(customer.credit_hold)
    .bind(customer.require_po_number)
    .bind(customer.require_job_name)
    .bind(customer.portal_enabled)
    .bind(&customer.address_line1)
    .bind(&customer.address_line2)
    .bind(&customer.city)
    .bind(&customer.province)
    .bind(&customer.postal_code)
    .bind(&customer.notes)
    .execute(executor)
    .await?;
    Ok(())
}

/// Full-row product upsert (insert, or replace every column on id
/// conflict). Column list mirrors `rp_db::insert_product`
/// (migrations `0001` + `0014` + `0018`); the one field the import
/// path deliberately leaves alone (department / tax class / type /
/// UOM on re-import) is *not* left alone here — a synced row is a
/// whole row, so a pull must reproduce it exactly.
pub async fn upsert_product_exec<'e, E>(executor: E, product: &Product) -> Result<(), SyncError>
where
    E: Executor<'e, Database = sqlx::Any>,
{
    let source_metadata_json = product
        .source_metadata
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    sqlx::query(
        "INSERT INTO products (id, org_id, sku, manufacturer_code, name, department_id, class_id, product_line_id, primary_vendor_id, product_type, base_uom, list_price, standard_cost, avg_cost, msrp, map, min_margin_pct, sheen, paint_base_code, container_volume_ml, eco_fee_category, tax_class_id, prompt_template_id, upc, category, line_code, color_name, size_code, source_metadata_json, is_active) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30) ON CONFLICT(id) DO UPDATE SET org_id = excluded.org_id, sku = excluded.sku, manufacturer_code = excluded.manufacturer_code, name = excluded.name, department_id = excluded.department_id, class_id = excluded.class_id, product_line_id = excluded.product_line_id, primary_vendor_id = excluded.primary_vendor_id, product_type = excluded.product_type, base_uom = excluded.base_uom, list_price = excluded.list_price, standard_cost = excluded.standard_cost, avg_cost = excluded.avg_cost, msrp = excluded.msrp, map = excluded.map, min_margin_pct = excluded.min_margin_pct, sheen = excluded.sheen, paint_base_code = excluded.paint_base_code, container_volume_ml = excluded.container_volume_ml, eco_fee_category = excluded.eco_fee_category, tax_class_id = excluded.tax_class_id, prompt_template_id = excluded.prompt_template_id, upc = excluded.upc, category = excluded.category, line_code = excluded.line_code, color_name = excluded.color_name, size_code = excluded.size_code, source_metadata_json = excluded.source_metadata_json, is_active = excluded.is_active",
    )
    .bind(uuid_str(product.id))
    .bind(uuid_str(product.org_id))
    .bind(&product.sku)
    .bind(&product.manufacturer_code)
    .bind(&product.name)
    .bind(uuid_str(product.department_id))
    .bind(opt_uuid_str(product.class_id))
    .bind(opt_uuid_str(product.product_line_id))
    .bind(opt_uuid_str(product.primary_vendor_id))
    .bind(&product.product_type)
    .bind(&product.base_uom)
    .bind(dec_str(product.list_price))
    .bind(dec_str(product.standard_cost))
    .bind(dec_str(product.avg_cost))
    .bind(opt_dec_str(product.msrp))
    .bind(opt_dec_str(product.map))
    .bind(opt_dec_str(product.min_margin_pct))
    .bind(&product.sheen)
    .bind(&product.paint_base_code)
    .bind(product.container_volume_ml)
    .bind(&product.eco_fee_category)
    .bind(uuid_str(product.tax_class_id))
    .bind(opt_uuid_str(product.prompt_template_id))
    .bind(&product.upc)
    .bind(&product.category)
    .bind(&product.line_code)
    .bind(&product.color_name)
    .bind(&product.size_code)
    .bind(source_metadata_json)
    .bind(product.is_active)
    .execute(executor)
    .await?;
    Ok(())
}

// --- outbox baseline ---------------------------------------------------------

/// The latest outbox entry per `(aggregate_type, aggregate_id)`
/// for `customer` / `product` rows at a store (newest UUIDv7
/// first). Synced, pending and quarantined entries all count:
/// the baseline is "what this edge last pushed for this row",
/// whatever its current sync state.
pub async fn latest_reference_entries(
    pool: &AnyPool,
    store_id: Uuid,
) -> Result<HashMap<(String, Uuid), ReferenceEntryState>, SyncError> {
    let rows = sqlx::query(
        "SELECT id, aggregate_type, aggregate_id, payload_json, created_at FROM sync_outbox WHERE store_id = $1 AND aggregate_type IN ('customer', 'product') ORDER BY id DESC",
    )
    .bind(store_id.to_string())
    .fetch_all(pool)
    .await?;
    let mut latest: HashMap<(String, Uuid), ReferenceEntryState> = HashMap::new();
    for row in rows {
        let aggregate_type: String = row
            .try_get("aggregate_type")
            .map_err(|e| SyncError::InvalidPayload(format!("column aggregate_type: {e}")))?;
        let aggregate_id_text: String = row
            .try_get("aggregate_id")
            .map_err(|e| SyncError::InvalidPayload(format!("column aggregate_id: {e}")))?;
        let aggregate_id = Uuid::parse_str(&aggregate_id_text)
            .map_err(|e| SyncError::InvalidPayload(format!("column aggregate_id: {e}")))?;
        let key = (aggregate_type, aggregate_id);
        if latest.contains_key(&key) {
            continue;
        }
        let id_text: String = row
            .try_get("id")
            .map_err(|e| SyncError::InvalidPayload(format!("column id: {e}")))?;
        let payload_text: String = row
            .try_get("payload_json")
            .map_err(|e| SyncError::InvalidPayload(format!("column payload_json: {e}")))?;
        let created_text: String = row
            .try_get("created_at")
            .map_err(|e| SyncError::InvalidPayload(format!("column created_at: {e}")))?;
        let created_at = DateTime::parse_from_rfc3339(&created_text)
            .map(|d| d.with_timezone(&Utc))
            .map_err(|e| SyncError::InvalidPayload(format!("column created_at: {e}")))?;
        latest.insert(
            key,
            ReferenceEntryState {
                entry_id: Uuid::parse_str(&id_text)
                    .map_err(|e| SyncError::InvalidPayload(format!("column id: {e}")))?,
                created_at,
                payload: serde_json::from_str(&payload_text)?,
            },
        );
    }
    Ok(latest)
}

// --- push sweep --------------------------------------------------------------

/// Enqueue one reference outbox entry per local customer/product
/// row whose snapshot differs from its last-enqueued snapshot (or
/// that was never enqueued). Runs at sync time, before the drain,
/// so edits made through any path — counter customer setup, GUI
/// product import, migrator — replicate edge → HQ without their
/// mutation sites knowing about sync. Returns the number of
/// entries enqueued (0 when nothing changed). The sweep is
/// idempotent: running it twice without an edit enqueues nothing
/// the second time.
pub async fn enqueue_reference_changes(
    pool: &AnyPool,
    org_id: Uuid,
    store_id: Uuid,
) -> Result<usize, SyncError> {
    let baseline = latest_reference_entries(pool, store_id).await?;
    let mut enqueued = 0;
    for customer in rp_db::list_customers_for_org(pool, org_id)
        .await
        .map_err(|e| SyncError::InvalidPayload(e.to_string()))?
    {
        let snapshot = customer_snapshot(&customer);
        let changed = match baseline.get(&("customer".to_string(), customer.id)) {
            None => true,
            Some(state) => strip_version(&state.payload) != snapshot,
        };
        if changed {
            // One timestamp, not two near-equal ones: the version
            // is the entry's own creation time, so version order
            // == entry id order.
            let mut entry = OutboxEntry::new(store_id, "customer", customer.id, snapshot);
            entry.payload = with_version(entry.payload.clone(), entry.created_at);
            Outbox::enqueue(pool, &entry).await?;
            enqueued += 1;
        }
    }
    for product in rp_db::list_products_for_org(pool, org_id)
        .await
        .map_err(|e| SyncError::InvalidPayload(e.to_string()))?
    {
        let snapshot = product_snapshot(&product);
        let changed = match baseline.get(&("product".to_string(), product.id)) {
            None => true,
            Some(state) => strip_version(&state.payload) != snapshot,
        };
        if changed {
            let mut entry = OutboxEntry::new(store_id, "product", product.id, snapshot);
            entry.payload = with_version(entry.payload.clone(), entry.created_at);
            Outbox::enqueue(pool, &entry).await?;
            enqueued += 1;
        }
    }
    Ok(enqueued)
}

// --- HQ snapshot listing (pull source) ---------------------------------------

/// Latest applied reference entry per aggregate id on an HQ pool:
/// `(entry_id, version, payload)`, keyed by aggregate id. The
/// version is the payload's `sync_version`, falling back to the
/// entry's `applied_at`. Used to version HQ snapshots for pulls.
pub async fn latest_applied_reference_versions(
    pool: &AnyPool,
    aggregate_type: &str,
) -> Result<HashMap<Uuid, (Uuid, DateTime<Utc>, serde_json::Value)>, SyncError> {
    let rows = sqlx::query(
        "SELECT entry_id, aggregate_id, payload_json, applied_at FROM sync_applied_entries WHERE aggregate_type = $1",
    )
    .bind(aggregate_type)
    .fetch_all(pool)
    .await?;
    let mut latest: HashMap<Uuid, (Uuid, DateTime<Utc>, serde_json::Value)> = HashMap::new();
    for row in rows {
        let entry_id = Uuid::parse_str(
            &row.try_get::<String, _>("entry_id")
                .map_err(|e| SyncError::InvalidPayload(format!("column entry_id: {e}")))?,
        )
        .map_err(|e| SyncError::InvalidPayload(format!("column entry_id: {e}")))?;
        let aggregate_id = Uuid::parse_str(
            &row.try_get::<String, _>("aggregate_id")
                .map_err(|e| SyncError::InvalidPayload(format!("column aggregate_id: {e}")))?,
        )
        .map_err(|e| SyncError::InvalidPayload(format!("column aggregate_id: {e}")))?;
        let payload: serde_json::Value = serde_json::from_str(
            &row.try_get::<String, _>("payload_json")
                .map_err(|e| SyncError::InvalidPayload(format!("column payload_json: {e}")))?,
        )?;
        let applied_at = DateTime::parse_from_rfc3339(
            &row.try_get::<String, _>("applied_at")
                .map_err(|e| SyncError::InvalidPayload(format!("column applied_at: {e}")))?,
        )
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| SyncError::InvalidPayload(format!("column applied_at: {e}")))?;
        let version = snapshot_version(&payload).unwrap_or(applied_at);
        let replace = match latest.get(&aggregate_id) {
            None => true,
            Some((_, stored_version, _)) => version >= *stored_version,
        };
        if replace {
            latest.insert(aggregate_id, (entry_id, version, payload));
        }
    }
    Ok(latest)
}

/// HQ's current reference snapshots for one aggregate type, each
/// with the version of the newest applied entry that produced it
/// (`None` for rows seeded directly on HQ). Served by
/// `GET /api/v1/sync/reference` and used by [`crate::db::DbHq`]'s
/// pull path. Rows are ordered by id for determinism.
pub async fn list_reference_snapshots(
    pool: &AnyPool,
    org_id: Uuid,
    aggregate_type: &str,
) -> Result<Vec<ReferenceSnapshot>, SyncError> {
    if !REFERENCE_TYPES.contains(&aggregate_type) {
        return Err(SyncError::InvalidPayload(format!(
            "unknown reference type {aggregate_type:?} (expected customer or product)"
        )));
    }
    let versions = latest_applied_reference_versions(pool, aggregate_type).await?;
    let mut snapshots = Vec::new();
    match aggregate_type {
        "customer" => {
            for customer in rp_db::list_customers_for_org(pool, org_id)
                .await
                .map_err(|e| SyncError::InvalidPayload(e.to_string()))?
            {
                let version = versions.get(&customer.id).map(|(_, v, _)| *v);
                // Stamp the version into the payload only when one
                // exists: an unversioned (HQ-seeded) row must not
                // claim a fresh version it never had.
                let mut payload = customer_snapshot(&customer);
                if let Some(v) = version {
                    payload = with_version(payload, v);
                }
                snapshots.push(ReferenceSnapshot {
                    aggregate_type: aggregate_type.to_string(),
                    aggregate_id: customer.id,
                    version,
                    payload,
                });
            }
        }
        "product" => {
            for product in rp_db::list_products_for_org(pool, org_id)
                .await
                .map_err(|e| SyncError::InvalidPayload(e.to_string()))?
            {
                let version = versions.get(&product.id).map(|(_, v, _)| *v);
                let mut payload = product_snapshot(&product);
                if let Some(v) = version {
                    payload = with_version(payload, v);
                }
                snapshots.push(ReferenceSnapshot {
                    aggregate_type: aggregate_type.to_string(),
                    aggregate_id: product.id,
                    version,
                    payload,
                });
            }
        }
        _ => unreachable!("aggregate_type checked above"),
    }
    snapshots.sort_by_key(|s| s.aggregate_id);
    Ok(snapshots)
}

// --- pull apply --------------------------------------------------------------

/// Apply HQ reference snapshots to the edge DB (conflict-safe;
/// see the module docs). `store_id` is this edge's store — the
/// store the sweep enqueues under, so a re-asserted row goes out
/// under the right store on the next push.
pub async fn apply_reference_pull(
    pool: &AnyPool,
    org_id: Uuid,
    store_id: Uuid,
    snapshots: &[ReferenceSnapshot],
) -> Result<PullReport, SyncError> {
    let baseline = latest_reference_entries(pool, store_id).await?;
    let mut report = PullReport::empty();
    for snapshot in snapshots {
        if !REFERENCE_TYPES.contains(&snapshot.aggregate_type.as_str()) {
            return Err(SyncError::InvalidPayload(format!(
                "unknown reference type {:?} in pull",
                snapshot.aggregate_type
            )));
        }
        let fresh = strip_version(&snapshot.payload);
        // The local row's snapshot, if one exists (`None` = missing
        // locally). An unparseable HQ snapshot, or one for another
        // org, is skipped — never write a row we cannot read back.
        let local_snapshot: Option<serde_json::Value> = match snapshot.aggregate_type.as_str() {
            "customer" => {
                let Some(row) = parse_customer_snapshot(&snapshot.payload) else {
                    continue;
                };
                if row.org_id != org_id {
                    continue;
                }
                match rp_db::get_customer(pool, snapshot.aggregate_id).await {
                    Ok(local) => Some(customer_snapshot(&local)),
                    Err(_) => None,
                }
            }
            "product" => {
                let Some(row) = parse_product_snapshot(&snapshot.payload) else {
                    continue;
                };
                if row.org_id != org_id {
                    continue;
                }
                match rp_db::get_product(pool, snapshot.aggregate_id).await {
                    Ok(local) => Some(product_snapshot(&local)),
                    Err(_) => None,
                }
            }
            _ => unreachable!("aggregate_type checked above"),
        };
        match local_snapshot {
            None => {
                // Missing locally: insert the HQ row.
                apply_snapshot(pool, snapshot).await?;
                report.applied += 1;
            }
            Some(local) if local == fresh => {
                report.identical += 1;
            }
            Some(local) => {
                let state = baseline.get(&(snapshot.aggregate_type.clone(), snapshot.aggregate_id));
                match state {
                    None => {
                        // Never enqueued locally: the row predates
                        // reference sync (e.g. seeded). Keep the
                        // local row — the next sweep enqueues it
                        // and HQ's newest-wins resolves the pair.
                        report.skipped_dirty += 1;
                    }
                    Some(state) if strip_version(&state.payload) != local => {
                        // Dirty: an unpushed local edit. Never
                        // overwrite it — the next sweep pushes it
                        // and HQ resolves by version.
                        report.skipped_dirty += 1;
                    }
                    Some(state) => {
                        // Clean local row: HQ wins only when
                        // strictly newer.
                        let local_version =
                            snapshot_version(&state.payload).unwrap_or(state.created_at);
                        let hq_newer = match snapshot.version {
                            Some(v) => v > local_version,
                            None => false,
                        };
                        if hq_newer {
                            apply_snapshot(pool, snapshot).await?;
                            report.applied += 1;
                        } else {
                            // Genuine conflict (same id, different
                            // content, HQ not newer): re-assert
                            // the clean local row with a fresh
                            // version so the next push resolves it
                            // at HQ (newest-wins) and the divergence
                            // converges instead of persisting.
                            let mut entry = OutboxEntry::new(
                                store_id,
                                snapshot.aggregate_type.as_str(),
                                snapshot.aggregate_id,
                                local,
                            );
                            entry.payload = with_version(entry.payload.clone(), entry.created_at);
                            Outbox::enqueue(pool, &entry).await?;
                            report.conflicts += 1;
                        }
                    }
                }
            }
        }
    }
    Ok(report)
}

/// Insert-or-replace one pulled snapshot row (already parsed and
/// org-checked by the caller).
async fn apply_snapshot(pool: &AnyPool, snapshot: &ReferenceSnapshot) -> Result<(), SyncError> {
    match snapshot.aggregate_type.as_str() {
        "customer" => {
            let Some(row) = parse_customer_snapshot(&snapshot.payload) else {
                return Ok(());
            };
            upsert_customer_exec(pool, &row).await
        }
        "product" => {
            let Some(row) = parse_product_snapshot(&snapshot.payload) else {
                return Ok(());
            };
            upsert_product_exec(pool, &row).await
        }
        _ => Ok(()),
    }
}
