//! Outbox drain, remote/in-memory HQ sync, and sync state reporting.
//!
//! Bidirectional reference sync (post-v1.2.9, roadmap item 5):
//! [`Edge::sync_bidirectional`] runs the full cycle — sweep local
//! customer/product edits into the outbox, push the outbox to HQ,
//! then pull HQ's reference snapshots and apply them locally with
//! the conflict-safe rule in `df_sync::reference`. The live
//! `/pos/sync/run` path ([`Edge::sync_now_with_configured_hq`])
//! runs the full cycle only against a **remote** HQ: the
//! in-process `MemoryHq` path keeps the historical push-only
//! behaviour, so the Phase 1/6 chaos and HTTP tests that assert
//! exact push counts keep passing unchanged. The full cycle is
//! also available directly (any sink + source pair) for tests and
//! for a future dedicated pull endpoint.

use chrono::Utc;
use df_sync::{
    ApplyReport, BidirectionalSyncReport, DeltaBatch, HqSink, Outbox, OutboxEntry, ReferenceSource,
    SyncState,
};
use uuid::Uuid;

use super::Edge;
use crate::error::EdgeError;

impl Edge {
    // --- sync ---------------------------------------------------------------

    /// Drain pending outbox entries in UUIDv7 order as one batch,
    /// apply them to `hq`, and mark them synced on success. Only the
    /// ids the sink reports in `ApplyReport::applied_ids` are marked
    /// synced. Entries the sink rejected as conflicts
    /// (`ApplyReport::conflict_ids`) are quarantined into the
    /// dead-letter queue (closes F8) so they stop re-sending forever
    /// while remaining inspectable for operator triage. Unseen entries
    /// (partial apply) stay pending and retry next drain. On transport
    /// failure every entry's `retry_count` is bumped (auto-quarantining
    /// once `DEFAULT_MAX_RETRIES` is reached, closing F10).
    pub async fn sync_now(&self, hq: &dyn HqSink) -> Result<ApplyReport, EdgeError> {
        let entries = Outbox::pending(&self.pool, self.config.store_id, 1000).await?;
        if entries.is_empty() {
            return Ok(ApplyReport::empty());
        }
        let batch = DeltaBatch::new(self.config.store_id, entries);
        let ids: Vec<Uuid> = batch.entries.iter().map(|e| e.id).collect();
        match hq.apply_batch(&batch).await {
            Ok(report) => {
                // Mark ONLY the ids the sink resolved. Marking the
                // whole batch would silently drop entries a sink
                // skipped or never applied.
                Outbox::mark_synced(&self.pool, &report.applied_ids).await?;
                for conflict_id in &report.conflict_ids {
                    Outbox::quarantine(
                        &self.pool,
                        *conflict_id,
                        "sync conflict rejected by HQ; stored transaction kept",
                    )
                    .await?;
                }
                let pending = Outbox::pending_count(&self.pool, self.config.store_id).await?;
                df_db::upsert_sync_state(
                    &self.pool,
                    &df_db::models::SyncStateRow {
                        store_id: self.config.store_id,
                        last_batch_id: Some(batch.batch_id),
                        last_synced_at: Some(Utc::now()),
                        pending_count: pending as i64,
                    },
                )
                .await?;
                Ok(report)
            }
            Err(err) => {
                let message = err.to_string();
                for id in &ids {
                    let _ = Outbox::mark_failed(&self.pool, *id, &message).await;
                }
                Err(EdgeError::Sync(err))
            }
        }
    }

    /// Sync against the remote HQ when one is configured
    /// (`DF_HQ_URL` / `DF_HQ_TOKEN`, or [`Edge::set_remote_hq`]),
    /// else against the in-process HQ sink configured with
    /// [`Edge::set_hq`]; fail with [`EdgeError::NoHq`] when neither
    /// was configured (the HTTP `/pos/sync/run` endpoint surfaces
    /// this as 503).
    ///
    /// Against a remote HQ this runs the full bidirectional cycle
    /// ([`Edge::sync_bidirectional`]): local customer/product edits
    /// are swept into the outbox, pushed, and HQ's reference
    /// snapshots are pulled and applied — so one sync run replicates
    /// in both directions. Against the in-process sink it runs the
    /// historical push-only drain ([`Edge::sync_now`]), unchanged.
    pub async fn sync_now_with_configured_hq(&self) -> Result<ApplyReport, EdgeError> {
        // Clone out of the lock first: holding the std RwLock guard
        // across the await below would make this future !Send
        // (std::sync::RwLockReadGuard is !Send) and axum handlers
        // must be Send.
        let remote = self.remote_hq.read().expect("remote hq lock").clone();
        if let Some(remote) = remote {
            let report = self.sync_bidirectional(&remote, &remote).await?;
            return Ok(report.push);
        }
        let hq = self.hq.read().expect("hq lock").clone();
        match hq {
            Some(hq) => self.sync_now(hq.as_ref()).await,
            None => Err(EdgeError::NoHq(
                "no HQ sink configured for this edge (set DF_HQ_URL + DF_HQ_TOKEN, or call Edge::set_remote_hq / Edge::set_hq first)".to_string(),
            )),
        }
    }

    /// One full bidirectional sync cycle against any sink + pull
    /// source pair (the remote HQ serves as both in production;
    /// tests pair two `MemoryHq`s or one `MemoryHq` with itself):
    ///
    /// 1. **Sweep** — enqueue reference outbox entries for local
    ///    customer/product rows changed since their last-enqueued
    ///    snapshot ([`df_sync::enqueue_reference_changes`]).
    /// 2. **Push** — drain the outbox to the sink
    ///    ([`Edge::sync_now`]); only ids the sink resolves are
    ///    marked synced, conflicts quarantine to dead-letters.
    /// 3. **Pull** — fetch HQ's `customer` / `product` snapshots
    ///    and apply them locally
    ///    ([`df_sync::apply_reference_pull`]): missing rows are
    ///    inserted, identical rows skipped, dirty local rows
    ///    (unpushed edits) are never overwritten, and a clean row
    ///    is replaced only when HQ's version is strictly newer.
    ///
    /// The sweep runs before the push and the pull runs after it, so
    /// a local edit made before the cycle can never be overwritten
    /// by a stale HQ snapshot, and a pull always sees what the edge
    /// just pushed. A pull failure (HQ unreachable mid-cycle) fails
    /// the cycle **after** the push has been marked synced — the
    /// push is not rolled back; the next cycle retries the pull.
    pub async fn sync_bidirectional(
        &self,
        sink: &dyn HqSink,
        source: &dyn ReferenceSource,
    ) -> Result<BidirectionalSyncReport, EdgeError> {
        let reference_enqueued = df_sync::enqueue_reference_changes(
            &self.pool,
            self.config.org_id,
            self.config.store_id,
        )
        .await?;
        let push = self.sync_now(sink).await?;
        let mut pull = df_sync::PullReport::empty();
        for aggregate_type in ["customer", "product"] {
            let snapshots = source.list_reference(aggregate_type).await?;
            let part = df_sync::apply_reference_pull(
                &self.pool,
                self.config.org_id,
                self.config.store_id,
                &snapshots,
            )
            .await?;
            pull.applied += part.applied;
            pull.identical += part.identical;
            pull.skipped_dirty += part.skipped_dirty;
            pull.conflicts += part.conflicts;
        }
        Ok(BidirectionalSyncReport {
            reference_enqueued,
            push,
            pull,
        })
    }

    pub async fn sync_state(&self) -> Result<SyncState, EdgeError> {
        let pending_count = Outbox::pending_count(&self.pool, self.config.store_id).await?;
        let dead_letter_count = Outbox::dead_letter_count(&self.pool, self.config.store_id).await?;
        if let Some(row) = df_db::get_sync_state(&self.pool, self.config.store_id).await? {
            return Ok(SyncState {
                store_id: self.config.store_id,
                last_batch_id: row.last_batch_id,
                last_synced_at: row.last_synced_at,
                pending_count,
                dead_letter_count,
            });
        }
        Ok(SyncState {
            store_id: self.config.store_id,
            last_batch_id: None,
            last_synced_at: Outbox::sync_state(&self.pool, self.config.store_id)
                .await?
                .last_synced_at,
            pending_count,
            dead_letter_count,
        })
    }

    pub async fn pending_outbox_count(&self) -> Result<u64, EdgeError> {
        Ok(Outbox::pending_count(&self.pool, self.config.store_id).await?)
    }

    /// List quarantined (dead-lettered) outbox entries for this store.
    pub async fn list_dead_letters(&self, limit: i64) -> Result<Vec<OutboxEntry>, EdgeError> {
        let clamped = limit.clamp(1, 500);
        Ok(Outbox::dead_letters(&self.pool, self.config.store_id, clamped).await?)
    }

    /// Move a quarantined outbox entry back to pending (`retry_count = 0`).
    pub async fn requeue_dead_letter(&self, id: Uuid) -> Result<bool, EdgeError> {
        Ok(Outbox::requeue_dead_letter(&self.pool, self.config.store_id, id).await?)
    }

    /// Dismiss a quarantined outbox entry with an operator reason.
    pub async fn dismiss_dead_letter(&self, id: Uuid, reason: &str) -> Result<bool, EdgeError> {
        if reason.trim().is_empty() {
            return Err(EdgeError::InvalidInput(
                "dismiss reason must not be blank".to_string(),
            ));
        }
        Ok(Outbox::dismiss_dead_letter(&self.pool, self.config.store_id, id, reason).await?)
    }

    /// List HQ `sync_conflicts` rows through the configured remote
    /// HQ (`GET {DF_HQ_URL}/api/v1/sync/conflicts`) — the rows the
    /// SyncScreen conflict panel triages. Fails with
    /// [`EdgeError::NoHq`] (HTTP 503) when no remote HQ is
    /// configured: HQ conflicts only exist on a remote HQ, never on
    /// the edge itself. The in-process `MemoryHq` has no conflict
    /// table, so there is no local fallback to offer.
    pub async fn hq_conflicts(
        &self,
        include_resolved: bool,
    ) -> Result<Vec<df_sync::SyncConflictRow>, EdgeError> {
        // Clone out of the lock first (see sync_now_with_configured_hq).
        let remote = self.remote_hq.read().expect("remote hq lock").clone();
        let Some(remote) = remote else {
            return Err(EdgeError::NoHq(
                "no remote HQ configured for this edge (set DF_HQ_URL + DF_HQ_TOKEN, or call Edge::set_remote_hq)".to_string(),
            ));
        };
        remote
            .list_conflicts(include_resolved)
            .await
            .map_err(EdgeError::Sync)
    }

    /// Mark one HQ conflict resolved with an operator note
    /// (`POST {DF_HQ_URL}/api/v1/sync/conflicts/{id}/resolve`).
    /// Returns `Ok(true)` when an open row was resolved, `Ok(false)`
    /// when the HQ reports it was already resolved / not found.
    /// Same [`EdgeError::NoHq`] contract as [`Edge::hq_conflicts`].
    pub async fn resolve_hq_conflict(
        &self,
        entry_id: Uuid,
        resolution_note: &str,
    ) -> Result<bool, EdgeError> {
        if resolution_note.trim().is_empty() {
            return Err(EdgeError::InvalidInput(
                "resolution_note must not be blank".to_string(),
            ));
        }
        let remote = self.remote_hq.read().expect("remote hq lock").clone();
        let Some(remote) = remote else {
            return Err(EdgeError::NoHq(
                "no remote HQ configured for this edge (set DF_HQ_URL + DF_HQ_TOKEN, or call Edge::set_remote_hq)".to_string(),
            ));
        };
        remote
            .resolve_conflict(entry_id, resolution_note)
            .await
            .map_err(EdgeError::Sync)
    }
}
