//! The HQ side of delta sync: the [`HqSink`] trait and [`MemoryHq`].
//!
//! A sink applies a [`DeltaBatch`](crate::outbox::DeltaBatch) and
//! reports how many entries were new vs. replays. Replay safety is a
//! contract on the trait, not an implementation detail: the sink must
//! record applied entry ids and list every resolved id in
//! [`ApplyReport::applied_ids`]; a replayed batch must change nothing.
//! A conflicting transaction entry is skipped, not applied, and the
//! rest of the batch still applies — one poisoned entry never blocks
//! a store's sync (see [`crate::resolve::RESOLUTION_RULES`]).
//! [`crate::resolve::check_transaction_conflict`] is the rule a sink
//! applies when a transaction id arrives twice with different content.
//!
//! [`MemoryHq`] is the in-memory HQ used by tests and by the edge
//! daemon's local sync endpoint. It is deliberately public (not
//! `#[cfg(test)]`): the Phase 1 exit test and `pos-desktop` sync
//! against it. A PostgreSQL HQ sink replaces it in a later phase.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::SyncError;
use crate::outbox::{DeltaBatch, OutboxEntry};
use crate::reference::{
    ReferenceSnapshot, ReferenceSource, parse_customer_snapshot, parse_product_snapshot,
    snapshot_version,
};
use crate::resolve;

/// Outcome of applying one batch.
///
/// `applied_ids` lists every entry id the sink resolved in this call
/// (newly applied **and** duplicates) — it is the sink's receipt. A
/// caller must mark **only** those ids synced: an entry absent from
/// `applied_ids` was not applied (e.g. skipped as a conflict) and
/// must stay pending, never be marked synced. This is what makes a
/// partially-applied batch safe: a sink that applies a subset and
/// reports it honestly can never lose the remainder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyReport {
    /// Entries applied for the first time.
    pub applied: usize,
    /// Entries already applied (replays — no state changed).
    pub duplicates: usize,
    /// Entries skipped because they conflicted with already-stored
    /// content (same aggregate id, different payload). Skipped
    /// entries are recorded by the sink (see [`MemoryHq::conflicts`])
    /// and are NOT in `applied_ids`: they stay pending at the edge
    /// so an operator can resolve them — a correction is a new
    /// reversing/adjusting transaction, never an edit in place.
    pub conflicts: usize,
    /// Entry ids resolved by this call (applied + duplicates).
    pub applied_ids: Vec<Uuid>,
    /// Entry ids skipped as conflicts (same aggregate id, different
    /// content). The edge quarantines these ids into its dead-letter
    /// queue (F8) instead of retrying them forever, while HQ preserves
    /// the stored row and logs the conflict in `sync_conflicts`.
    #[serde(default)]
    pub conflict_ids: Vec<Uuid>,
}

impl ApplyReport {
    pub fn empty() -> Self {
        Self {
            applied: 0,
            duplicates: 0,
            conflicts: 0,
            applied_ids: Vec::new(),
            conflict_ids: Vec::new(),
        }
    }
}

/// HQ endpoint for delta batches.
///
/// The task asks for native `async fn` in the trait *and* `&dyn
/// HqSink` — but a literal `async fn` in a trait is not
/// dyn-compatible in Rust 1.99 (E0038), and neither is the
/// `-> impl Future` desugaring. So the trait uses the equivalent
/// native boxed-future form below: no `async_trait` macro, callers
/// still write `sink.apply_batch(&batch).await`, and implementors
/// wrap their async block in `Box::pin` (see [`MemoryHq`]).
pub trait HqSink: Send + Sync {
    fn apply_batch<'a>(
        &'a self,
        batch: &'a DeltaBatch,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ApplyReport, SyncError>> + Send + 'a>,
    >;
}

/// In-memory HQ: records applied entry ids, inventory ledger deltas
/// (`product_id -> on-hand delta`), AR ledger entries
/// (`customer_id -> balance`) and transactions by id.
///
/// Payload conventions are those documented in [`crate::outbox`]:
/// `inventory_ledger` entries carry `product_id` + `delta_on_hand`,
/// `ar_ledger` entries carry `customer_id` + `amount`, `transaction`
/// entries carry the transaction JSON (keyed by `aggregate_id`).
#[derive(Debug, Default)]
pub struct MemoryHq {
    inner: Mutex<MemoryHqInner>,
}

#[derive(Debug, Default)]
struct MemoryHqInner {
    applied_entry_ids: HashSet<Uuid>,
    inventory: HashMap<Uuid, Decimal>,
    ar: HashMap<Uuid, Decimal>,
    transactions: HashMap<Uuid, serde_json::Value>,
    conflicts: Vec<String>,
    /// Reference rows by id: `(version, full-row payload)`.
    /// Newest version wins (rule 3); the loser is kept in
    /// `reference_audit`, never silently overwritten.
    customers: HashMap<Uuid, (DateTime<Utc>, serde_json::Value)>,
    products: HashMap<Uuid, (DateTime<Utc>, serde_json::Value)>,
    /// Loser audit for reference resolutions (what was superseded
    /// and by which version) — the in-memory counterpart of HQ's
    /// `sync_conflicts` rows.
    reference_audit: Vec<String>,
}

impl MemoryHq {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of distinct entry ids applied so far.
    pub fn applied_count(&self) -> usize {
        self.inner
            .lock()
            .expect("memory hq lock")
            .applied_entry_ids
            .len()
    }

    /// On-hand delta for a product (sum of all applied inventory
    /// deltas for it; zero when nothing was applied).
    pub fn inventory_on_hand(&self, product_id: Uuid) -> Decimal {
        self.inner
            .lock()
            .expect("memory hq lock")
            .inventory
            .get(&product_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// AR balance for a customer (sum of all applied AR entries).
    pub fn ar_balance(&self, customer_id: Uuid) -> Decimal {
        self.inner
            .lock()
            .expect("memory hq lock")
            .ar
            .get(&customer_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// The stored transaction payload for an id, if applied.
    pub fn transaction(&self, id: Uuid) -> Option<serde_json::Value> {
        self.inner
            .lock()
            .expect("memory hq lock")
            .transactions
            .get(&id)
            .cloned()
    }

    /// Conflict descriptions recorded when a conflicting re-send was
    /// rejected (see [`resolve::RESOLUTION_RULES`]).
    pub fn conflicts(&self) -> Vec<String> {
        self.inner.lock().expect("memory hq lock").conflicts.clone()
    }

    /// The stored reference snapshot for a customer id, if applied
    /// (`(version, payload)`), for pull tests and the local sync
    /// endpoint.
    pub fn reference_customer(&self, id: Uuid) -> Option<(DateTime<Utc>, serde_json::Value)> {
        self.inner
            .lock()
            .expect("memory hq lock")
            .customers
            .get(&id)
            .cloned()
    }

    /// The stored reference snapshot for a product id, if applied.
    pub fn reference_product(&self, id: Uuid) -> Option<(DateTime<Utc>, serde_json::Value)> {
        self.inner
            .lock()
            .expect("memory hq lock")
            .products
            .get(&id)
            .cloned()
    }

    /// Loser audit for reference resolutions (rule 3): what was
    /// superseded, and by which version. Never empty when a
    /// same-id/different-content reference entry lost.
    pub fn reference_audit(&self) -> Vec<String> {
        self.inner
            .lock()
            .expect("memory hq lock")
            .reference_audit
            .clone()
    }
}

fn payload_uuid(payload: &serde_json::Value, key: &str) -> Option<Uuid> {
    payload
        .get(key)
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
}

fn payload_decimal(payload: &serde_json::Value, key: &str) -> Option<Decimal> {
    match payload.get(key) {
        Some(serde_json::Value::String(s)) => Decimal::from_str(s).ok(),
        Some(serde_json::Value::Number(n)) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    }
}

/// Rule 3, in-memory edition: apply one `customer` / `product`
/// reference entry. The entry is always resolved (marked applied
/// and counted) — the resolution is deterministic, so unlike a
/// conflicting transaction it never stays pending — but the losing
/// version is always recorded in `reference_audit` first. The
/// caller (`apply_batch_inner`) `continue`s after this call, so
/// this function owns the applied-marking. An unparseable payload
/// is recorded applied and skipped (the `MemoryHq` convention for
/// unparseable transaction payloads).
fn apply_reference_entry(inner: &mut MemoryHqInner, entry: &OutboxEntry, report: &mut ApplyReport) {
    let valid = match entry.aggregate_type.as_str() {
        "customer" => parse_customer_snapshot(&entry.payload).is_some(),
        "product" => parse_product_snapshot(&entry.payload).is_some(),
        _ => false,
    };
    let version = snapshot_version(&entry.payload).unwrap_or(entry.created_at);
    if valid {
        let map = if entry.aggregate_type == "customer" {
            &mut inner.customers
        } else {
            &mut inner.products
        };
        match map.get(&entry.aggregate_id) {
            None => {
                map.insert(entry.aggregate_id, (version, entry.payload.clone()));
            }
            Some((stored_version, stored_payload)) => {
                if version < *stored_version {
                    inner.reference_audit.push(format!(
                        "{} {} version {} superseded by newer stored version {}",
                        entry.aggregate_type,
                        entry.aggregate_id,
                        version.to_rfc3339(),
                        stored_version.to_rfc3339()
                    ));
                } else {
                    if stored_payload != &entry.payload {
                        inner.reference_audit.push(format!(
                            "{} {} version {} superseded by newer version {}",
                            entry.aggregate_type,
                            entry.aggregate_id,
                            stored_version.to_rfc3339(),
                            version.to_rfc3339()
                        ));
                    }
                    map.insert(entry.aggregate_id, (version, entry.payload.clone()));
                }
            }
        }
    }
    inner.applied_entry_ids.insert(entry.id);
    report.applied += 1;
    report.applied_ids.push(entry.id);
}

impl ReferenceSource for MemoryHq {
    fn list_reference<'a>(
        &'a self,
        aggregate_type: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<ReferenceSnapshot>, SyncError>> + Send + 'a,
        >,
    > {
        let aggregate_type = aggregate_type.to_string();
        Box::pin(async move {
            if aggregate_type != "customer" && aggregate_type != "product" {
                return Err(SyncError::InvalidPayload(format!(
                    "unknown reference type {aggregate_type:?} (expected customer or product)"
                )));
            }
            let inner = self.inner.lock().expect("memory hq lock");
            let map = if aggregate_type == "customer" {
                &inner.customers
            } else {
                &inner.products
            };
            let mut snapshots: Vec<ReferenceSnapshot> = map
                .iter()
                .map(|(id, (version, payload))| ReferenceSnapshot {
                    aggregate_type: aggregate_type.clone(),
                    aggregate_id: *id,
                    version: Some(*version),
                    payload: payload.clone(),
                })
                .collect();
            snapshots.sort_by_key(|s| s.aggregate_id);
            Ok(snapshots)
        })
    }
}

impl HqSink for MemoryHq {
    fn apply_batch<'a>(
        &'a self,
        batch: &'a DeltaBatch,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ApplyReport, SyncError>> + Send + 'a>,
    > {
        Box::pin(async move { self.apply_batch_inner(batch).await })
    }
}

impl MemoryHq {
    async fn apply_batch_inner(&self, batch: &DeltaBatch) -> Result<ApplyReport, SyncError> {
        let mut inner = self.inner.lock().expect("memory hq lock");
        let mut report = ApplyReport::empty();
        for entry in &batch.entries {
            if inner.applied_entry_ids.contains(&entry.id) {
                report.duplicates += 1;
                report.applied_ids.push(entry.id);
                continue;
            }
            // Rule 2 (resolve.rs): a transaction re-send with the same
            // id but different content is a conflict. The entry is
            // SKIPPED — recorded, never overwriting — and the rest of
            // the batch still applies, so one poisoned entry can never
            // block a whole store's sync. The skipped entry is not in
            // `applied_ids`, so the edge leaves it pending.
            if entry.aggregate_type == "transaction"
                && let Some(existing) = inner.transactions.get(&entry.aggregate_id)
                && resolve::check_transaction_conflict(existing, &entry.payload).is_err()
            {
                let msg = format!(
                    "transaction {} re-sent with different content",
                    entry.aggregate_id
                );
                if !inner.conflicts.contains(&msg) {
                    inner.conflicts.push(msg);
                }
                report.conflicts += 1;
                report.conflict_ids.push(entry.id);
                continue;
            }
            match entry.aggregate_type.as_str() {
                "inventory_ledger" => {
                    if let (Some(product_id), Some(delta)) = (
                        payload_uuid(&entry.payload, "product_id"),
                        payload_decimal(&entry.payload, "delta_on_hand"),
                    ) {
                        *inner.inventory.entry(product_id).or_default() += delta;
                    }
                }
                "ar_ledger" => {
                    if let (Some(customer_id), Some(amount)) = (
                        payload_uuid(&entry.payload, "customer_id"),
                        payload_decimal(&entry.payload, "amount"),
                    ) {
                        *inner.ar.entry(customer_id).or_default() += amount;
                    }
                }
                "transaction" => {
                    inner
                        .transactions
                        .insert(entry.aggregate_id, entry.payload.clone());
                }
                // Rule 3 (resolve.rs): reference rows resolve
                // newest-version-wins with the loser audited — never
                // silently overwritten, never quarantined (the
                // resolution is deterministic, so the entry still
                // counts applied).
                "customer" | "product" => {
                    apply_reference_entry(&mut inner, entry, &mut report);
                    continue;
                }
                _ => {
                    // Unknown aggregate types are recorded as applied
                    // (so they are not retried forever) but otherwise
                    // ignored; a future HQ version may interpret them.
                }
            }
            inner.applied_entry_ids.insert(entry.id);
            report.applied += 1;
            report.applied_ids.push(entry.id);
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbox::OutboxEntry;

    fn batch(entries: Vec<OutboxEntry>, store_id: Uuid) -> DeltaBatch {
        DeltaBatch::new(store_id, entries)
    }

    fn tx_entry(store_id: Uuid, tx_id: Uuid, total: &str) -> OutboxEntry {
        OutboxEntry::new(
            store_id,
            "transaction",
            tx_id,
            serde_json::json!({"id": tx_id.to_string(), "grand_total": total}),
        )
    }

    #[tokio::test]
    async fn apply_then_replay_is_a_noop() {
        let hq = MemoryHq::new();
        let store_id = Uuid::now_v7();
        let product_id = Uuid::now_v7();
        let customer_id = Uuid::now_v7();
        let tx_id = Uuid::now_v7();

        let entries = vec![
            tx_entry(store_id, tx_id, "216.1088"),
            OutboxEntry::new(
                store_id,
                "inventory_ledger",
                Uuid::now_v7(),
                serde_json::json!({"product_id": product_id.to_string(), "delta_on_hand": "-2", "reason_type": "sale", "reference_id": tx_id.to_string()}),
            ),
            OutboxEntry::new(
                store_id,
                "ar_ledger",
                Uuid::now_v7(),
                serde_json::json!({"customer_id": customer_id.to_string(), "amount": "50.0000", "entry_type": "charge", "reference_id": tx_id.to_string()}),
            ),
        ];
        let report = hq
            .apply_batch(&batch(entries.clone(), store_id))
            .await
            .unwrap();
        assert_eq!(report.applied, 3);
        assert_eq!(report.duplicates, 0);
        assert_eq!(report.conflicts, 0);
        assert_eq!(report.applied_ids.len(), 3);
        assert_eq!(hq.applied_count(), 3);
        assert_eq!(hq.inventory_on_hand(product_id), Decimal::from(-2));
        assert_eq!(
            hq.ar_balance(customer_id),
            Decimal::from_str("50.0000").unwrap()
        );
        assert_eq!(hq.transaction(tx_id).unwrap()["grand_total"], "216.1088");

        // Replaying the identical batch changes nothing.
        let replay = hq.apply_batch(&batch(entries, store_id)).await.unwrap();
        assert_eq!(replay.applied, 0);
        assert_eq!(replay.duplicates, 3);
        assert_eq!(replay.conflicts, 0);
        assert_eq!(replay.applied_ids.len(), 3);
        assert_eq!(hq.inventory_on_hand(product_id), Decimal::from(-2));
        assert_eq!(
            hq.ar_balance(customer_id),
            Decimal::from_str("50.0000").unwrap()
        );
    }

    #[tokio::test]
    async fn conflicting_transaction_resend_is_skipped_not_applied() {
        let hq = MemoryHq::new();
        let store_id = Uuid::now_v7();
        let tx_id = Uuid::now_v7();
        hq.apply_batch(&batch(
            vec![tx_entry(store_id, tx_id, "100.0000")],
            store_id,
        ))
        .await
        .unwrap();

        // Same transaction id, different totals, batched with a good
        // inventory entry: the conflicting entry is skipped and
        // recorded, the good entry still applies, and the stored
        // transaction is never overwritten.
        let product_id = Uuid::now_v7();
        let bad = tx_entry(store_id, tx_id, "999.0000");
        let good = OutboxEntry::new(
            store_id,
            "inventory_ledger",
            Uuid::now_v7(),
            serde_json::json!({"product_id": product_id.to_string(), "delta_on_hand": "-2"}),
        );
        let report = hq
            .apply_batch(&batch(vec![bad.clone(), good.clone()], store_id))
            .await
            .unwrap();
        assert_eq!(report.applied, 1);
        assert_eq!(report.duplicates, 0);
        assert_eq!(report.conflicts, 1);
        assert_eq!(report.applied_ids, vec![good.id]);
        assert!(!report.applied_ids.contains(&bad.id));
        assert_eq!(hq.transaction(tx_id).unwrap()["grand_total"], "100.0000");
        assert_eq!(hq.conflicts().len(), 1);
        assert_eq!(hq.inventory_on_hand(product_id), Decimal::from(-2));
        // The skipped entry was not marked applied.
        assert_eq!(hq.applied_count(), 2);

        // Re-sending the same conflicting entry records no second
        // conflict (deduplicated) and still applies nothing.
        let report = hq.apply_batch(&batch(vec![bad], store_id)).await.unwrap();
        assert_eq!(report.applied, 0);
        assert_eq!(report.conflicts, 1);
        assert!(report.applied_ids.is_empty());
        assert_eq!(hq.conflicts().len(), 1);
        assert_eq!(hq.applied_count(), 2);
    }

    #[tokio::test]
    async fn ledger_deltas_accumulate_never_overwrite() {
        let hq = MemoryHq::new();
        let store_id = Uuid::now_v7();
        let product_id = Uuid::now_v7();
        let mk = |delta: &str| {
            OutboxEntry::new(
                store_id,
                "inventory_ledger",
                Uuid::now_v7(),
                serde_json::json!({"product_id": product_id.to_string(), "delta_on_hand": delta}),
            )
        };
        hq.apply_batch(&batch(vec![mk("-2"), mk("-3"), mk("1")], store_id))
            .await
            .unwrap();
        assert_eq!(hq.inventory_on_hand(product_id), Decimal::from(-4));
    }
}
