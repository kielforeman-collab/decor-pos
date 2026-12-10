//! The remote HQ sink: pushes a [`DeltaBatch`](crate::outbox::DeltaBatch)
//! to a live HQ over HTTPS as `POST {base_url}/api/v1/sync/ingest`
//! with a staff session `Bearer` token (see `rp-api`'s ingest
//! endpoint — the token needs the `SyncIngest` permission, held by
//! Manager and Admin). The edge daemon uses this when a remote HQ is
//! configured (`RP_HQ_URL` / `RP_HQ_TOKEN` env, or `Edge::set_remote_hq`
//! — that type lives in `rp-edge`; this sink is transport only).
//!
//! The HQ answers with the same [`ApplyReport`](crate::sink::ApplyReport)
//! the in-process sinks return, so the edge marks exactly the ids
//! the HQ resolved as synced — a conflict the HQ skipped stays
//! pending at the edge, like a local one. Any non-2xx status or
//! transport failure is a [`SyncError::Http`]: the edge marks the
//! whole batch failed and retries it later; nothing is marked
//! synced on a failed push.
//!
//! The token is never logged: [`RemoteHq`]'s `Debug` redacts it.

use crate::error::SyncError;
use crate::outbox::DeltaBatch;
use crate::reference::{ReferenceSnapshot, ReferenceSource};
use crate::sink::{ApplyReport, HqSink};

/// One row of HQ `sync_conflicts`, as listed by the HQ API.
pub use crate::db::SyncConflictRow;

/// Pushes batches to a remote HQ ingest endpoint.
#[derive(Clone)]
pub struct RemoteHq {
    base_url: String,
    token: String,
    client: reqwest::Client,
}

impl std::fmt::Debug for RemoteHq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteHq")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl RemoteHq {
    /// `base_url` is the HQ origin (`https://hq.example.invalid` —
    /// a trailing `/` is tolerated); `token` is a staff session
    /// token with the `SyncIngest` permission.
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::with_client(
            base_url,
            token,
            reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("reqwest client builds"),
        )
    }

    /// Same as [`RemoteHq::new`] with a caller-supplied client
    /// (tests point this at a local server).
    pub fn with_client(
        base_url: impl Into<String>,
        token: impl Into<String>,
        client: reqwest::Client,
    ) -> Self {
        let mut base_url = base_url.into();
        while base_url.ends_with('/') {
            base_url.pop();
        }
        Self {
            base_url,
            token: token.into(),
            client,
        }
    }

    /// The ingest URL this sink posts to.
    pub fn ingest_url(&self) -> String {
        format!("{}/api/v1/sync/ingest", self.base_url)
    }

    /// The reference-pull URL for one aggregate type.
    pub fn reference_url(&self, aggregate_type: &str) -> String {
        format!(
            "{}/api/v1/sync/reference?aggregate_type={aggregate_type}",
            self.base_url
        )
    }

    /// Pull HQ's current reference snapshots for one aggregate type
    /// (`customer` / `product`) — the HQ → edge half of
    /// bidirectional sync. Same Bearer token as the push (a staff
    /// session with `SyncIngest` or a store `rss_` service token).
    pub async fn pull_reference(
        &self,
        aggregate_type: &str,
    ) -> Result<Vec<ReferenceSnapshot>, SyncError> {
        let response = self
            .client
            .get(self.reference_url(aggregate_type))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(SyncError::Http(format!(
                "HQ reference pull {status}: {}",
                body.chars().take(300).collect::<String>()
            )));
        }
        response
            .json::<Vec<ReferenceSnapshot>>()
            .await
            .map_err(|e| SyncError::Http(format!("HQ reference pull reply is not snapshots: {e}")))
    }

    /// List HQ `sync_conflicts` rows through the HQ API
    /// (`GET /api/v1/sync/conflicts`) — the rows the SyncScreen
    /// conflict panel shows for operator triage. Same Bearer <redacted>
    /// as the push/pull (a staff session with `SyncIngest` or a store
    /// `rss_` service token).
    pub async fn list_conflicts(
        &self,
        include_resolved: bool,
    ) -> Result<Vec<SyncConflictRow>, SyncError> {
        let response = self
            .client
            .get(format!(
                "{}/api/v1/sync/conflicts?include_resolved={include_resolved}",
                self.base_url
            ))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(SyncError::Http(format!(
                "HQ conflicts list {status}: {}",
                body.chars().take(300).collect::<String>()
            )));
        }
        response
            .json::<Vec<SyncConflictRow>>()
            .await
            .map_err(|e| SyncError::Http(format!("HQ conflicts reply is not conflict rows: {e}")))
    }

    /// Mark one HQ conflict resolved with an operator note
    /// (`POST /api/v1/sync/conflicts/{entry_id}/resolve`). Returns
    /// `Ok(true)` when an open row was resolved, `Ok(false)` when
    /// the HQ reports it was already resolved / not found (the HQ
    /// answers 404 there — surfaced as `Ok(false)` so the caller
    /// can refresh rather than fail the triage flow).
    pub async fn resolve_conflict(
        &self,
        entry_id: uuid::Uuid,
        resolution_note: &str,
    ) -> Result<bool, SyncError> {
        if resolution_note.trim().is_empty() {
            return Err(SyncError::InvalidPayload(
                "resolution_note must not be blank".to_string(),
            ));
        }
        let response = self
            .client
            .post(format!(
                "{}/api/v1/sync/conflicts/{entry_id}/resolve",
                self.base_url
            ))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "resolution_note": resolution_note }))
            .send()
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(SyncError::Http(format!(
                "HQ conflict resolve {status}: {}",
                body.chars().take(300).collect::<String>()
            )));
        }
        let reply = response
            .json::<serde_json::Value>()
            .await
            .map_err(|e| SyncError::Http(format!("HQ conflict resolve reply is not JSON: {e}")))?;
        Ok(reply
            .get("resolved")
            .and_then(|v| v.as_bool())
            .unwrap_or(false))
    }

    async fn apply_batch_inner(&self, batch: &DeltaBatch) -> Result<ApplyReport, SyncError> {
        let response = self
            .client
            .post(self.ingest_url())
            .bearer_auth(&self.token)
            .json(batch)
            .send()
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(SyncError::Http(format!(
                "HQ ingest {status}: {}",
                body.chars().take(300).collect::<String>()
            )));
        }
        response
            .json::<ApplyReport>()
            .await
            .map_err(|e| SyncError::Http(format!("HQ ingest reply is not an ApplyReport: {e}")))
    }
}

impl HqSink for RemoteHq {
    fn apply_batch<'a>(
        &'a self,
        batch: &'a DeltaBatch,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ApplyReport, SyncError>> + Send + 'a>,
    > {
        Box::pin(async move { self.apply_batch_inner(batch).await })
    }
}

impl ReferenceSource for RemoteHq {
    fn list_reference<'a>(
        &'a self,
        aggregate_type: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<ReferenceSnapshot>, SyncError>> + Send + 'a,
        >,
    > {
        let aggregate_type = aggregate_type.to_string();
        Box::pin(async move { self.pull_reference(&aggregate_type).await })
    }
}
