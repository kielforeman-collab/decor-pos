//! Delivery dispatch + packing slips + driver proof-of-delivery
//! on the edge (Phase 4, v0.5; spec §6.1/§7).
//!
//! The rules live in `df-delivery` (pure domain: the dispatch
//! state machine, POD completeness, packing-slip rendering) and
//! in `df-db::delivery` (the repositories that apply those rules
//! to the migration `0006_phase4` / `0007_phase4_crm_delivery`
//! tables — transitions with an audit trail, POD-gated
//! close-out, dispatch board, persisted packing slips). This
//! module is the thin wiring layer: request validation, row ↔
//! domain conversion at the boundary, and persistence calls. It
//! holds no delivery rules of its own.
//!
//! Two rules worth knowing before touching this file:
//!
//! * `delivered` is only reachable through a POD submission —
//!   the status endpoint refuses a direct jump, and
//!   `df-db::close_out_delivery` refuses an incomplete POD
//!   (signature AND photo) and writes nothing. A failed
//!   close-out leaves the delivery `out_for_delivery` with no
//!   audit event.
//! * Closing out a delivery auto-closes its linked order
//!   (`transactions` → `completed`, when still open) in the same
//!   transaction — see `df-db::delivery::close_out_delivery`.
//!
//! The POD photo is a file reference plus SHA-256; the photo
//! bytes are never stored and no camera hardware is involved.
//! All money is `rust_decimal::Decimal` — never floats.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
use chrono::{DateTime, NaiveDate, Utc};
use df_db::models::{Delivery, DeliveryEvent, DeliveryPod, PackingSlipRow};
use df_delivery::{Delivery as DomainDelivery, DeliveryStatus, PodPhoto, PodRecord, PodSignature};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::edge::Edge;
use crate::error::EdgeError;

// --- request / view types ---------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateDeliveryRequest {
    pub transaction_id: Option<Uuid>,
    pub customer_id: Option<Uuid>,
    pub address_json: Value,
    pub scheduled_date: Option<NaiveDate>,
    /// Dispatch urgency (higher = more urgent). Defaults to 0.
    pub priority: Option<i32>,
    pub vehicle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssignDeliveryRequest {
    pub driver_id: Uuid,
    pub vehicle: Option<String>,
    /// Dispatcher performing the assignment (audit trail). When
    /// absent, the nil UUID is recorded — the edge has no auth
    /// context yet, so pass the dispatcher's user id when known.
    pub actor_user_id: Option<Uuid>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetDeliveryStatusRequest {
    pub status: String,
    /// Dispatcher performing the change (audit trail). When
    /// absent, the nil UUID is recorded.
    pub actor_user_id: Option<Uuid>,
    pub note: Option<String>,
}

/// POD submission: base64 signature bytes + a photo reference.
/// `signed_at` defaults to now. The signature is decoded and
/// hashed by `df-delivery`; close-out requires the photo too —
/// a submission without one is a 400 and writes nothing.
///
/// `idempotency_key` is the mobile PWA's client-generated UUIDv7
/// for this attempt (post-v1.3.0 roadmap item 5): a replay of the
/// same key returns the original close-out and applies nothing
/// again (see `submit_pod`). Absent keys behave as before — no
/// dedup (the counter POS and older PWA builds send none).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitPodRequest {
    pub signature_b64: String,
    pub photo_ref: Option<String>,
    pub photo_sha256: Option<String>,
    pub received_by: String,
    pub signed_at: Option<DateTime<Utc>>,
    /// Dispatcher closing the delivery out (audit trail). When
    /// absent, the nil UUID is recorded.
    pub actor_user_id: Option<Uuid>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// A POD photo upload: base64 photo bytes + the content type the
/// bytes were captured as. The server decodes, size-caps, hashes
/// (SHA-256) and stores the bytes under the POD photo directory;
/// the response carries the stored reference the POD submission
/// then records. The filename is a label only — the stored name
/// is content-addressed (`{sha256}.{ext}`), so re-uploading the
/// same photo is a no-op.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadPodPhotoRequest {
    pub filename: String,
    pub content_type: String,
    pub photo_b64: String,
}

/// What a photo upload returns: the stored reference (pass it as
/// `photo_ref` with `photo_sha256` on the POD submission) plus the
/// server-computed hash and size, so the client can confirm the
/// bytes that landed are the bytes it sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PodPhotoUploadResult {
    pub photo_ref: String,
    pub sha256_hex: String,
    pub size_bytes: usize,
    pub content_type: String,
}

/// Maximum POD photo size in bytes (5 MB — a phone photo
/// downscaled by the PWA is a few hundred KB; the cap is a
/// backstop against abuse, not a target).
pub const MAX_POD_PHOTO_BYTES: usize = 5_000_000;

/// The prefix of a server-stored POD photo reference
/// (`pod-photos/{delivery_id}/{sha256}.{ext}`). A POD submission
/// whose `photo_ref` starts with this is verified against the
/// stored file (exists + SHA-256 matches); anything else is a
/// legacy device-local reference and is recorded as claimed.
pub const POD_PHOTO_REF_PREFIX: &str = "pod-photos/";

/// Content types a POD photo may be uploaded as, with the file
/// extension the stored file gets. Anything else is a 400 — the
/// endpoint stores evidence photos, not arbitrary files.
fn pod_photo_extension(content_type: &str) -> Option<&'static str> {
    match content_type.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// A delivery with its POD (when submitted) and its audit trail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveryView {
    pub id: Uuid,
    pub org_id: Uuid,
    pub store_id: Uuid,
    pub transaction_id: Option<Uuid>,
    pub customer_id: Option<Uuid>,
    pub driver_id: Option<Uuid>,
    pub status: String,
    pub address_json: Value,
    pub scheduled_date: Option<NaiveDate>,
    pub priority: i32,
    pub vehicle: Option<String>,
    pub pod: Option<DeliveryPod>,
    pub events: Vec<DeliveryEvent>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One line on a packing slip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackingSlipLine {
    pub product_id: Uuid,
    pub description: String,
    pub qty: Decimal,
    pub uom: String,
}

/// A packing slip for a delivery: the linked sale's lines (empty
/// when the delivery names no transaction), plus the persisted
/// renderings from `df-delivery::PackingSlip` (42-column text +
/// ZPL label). The rendered slip is stored on first fetch so the
/// exact printed slip can be re-printed later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackingSlipView {
    pub delivery_id: Uuid,
    pub transaction_id: Option<Uuid>,
    pub doc_number: Option<String>,
    pub customer_id: Option<Uuid>,
    pub address_json: Value,
    pub scheduled_date: Option<NaiveDate>,
    pub status: String,
    pub lines: Vec<PackingSlipLine>,
    pub text: String,
    pub zpl: String,
}

// --- helpers ----------------------------------------------------------------

fn actor_or_nil(actor_user_id: Option<Uuid>) -> Uuid {
    actor_user_id.unwrap_or_else(Uuid::nil)
}

fn delivery_status_from_str(value: &str) -> Result<DeliveryStatus, EdgeError> {
    DeliveryStatus::from_str(value).ok_or_else(|| {
        EdgeError::InvalidInput(format!(
            "unknown delivery status {value:?} (draft, assigned, out_for_delivery, delivered, cancelled)"
        ))
    })
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit())
}

impl Edge {
    async fn delivery_view(&self, delivery: Delivery) -> Result<DeliveryView, EdgeError> {
        let pod = df_db::get_delivery_pod_for_delivery(self.pool(), delivery.id).await?;
        let events = df_db::list_delivery_events_for_delivery(self.pool(), delivery.id).await?;
        Ok(DeliveryView {
            id: delivery.id,
            org_id: delivery.org_id,
            store_id: delivery.store_id,
            transaction_id: delivery.transaction_id,
            customer_id: delivery.customer_id,
            driver_id: delivery.driver_id,
            status: delivery.status,
            address_json: delivery.address_json,
            scheduled_date: delivery.scheduled_date,
            priority: delivery.priority,
            vehicle: delivery.vehicle,
            pod,
            events,
            created_at: delivery.created_at,
            updated_at: delivery.updated_at,
        })
    }

    async fn get_delivery_row(&self, id: Uuid) -> Result<Delivery, EdgeError> {
        df_db::get_delivery(self.pool(), id)
            .await
            .map_err(|err| match err {
                df_db::DbError::NotFound(_) => EdgeError::NotFound(format!("delivery {id}")),
                other => EdgeError::from(other),
            })
    }

    // --- dispatch board -----------------------------------------------------

    /// Create a delivery job. When `transaction_id` is given it
    /// must exist; when `customer_id` is given it must exist. The
    /// address must be a JSON object.
    pub async fn create_delivery(
        &self,
        body: CreateDeliveryRequest,
    ) -> Result<DeliveryView, EdgeError> {
        if !body.address_json.is_object() {
            return Err(EdgeError::InvalidInput(
                "address_json must be a JSON object".to_string(),
            ));
        }
        if let Some(transaction_id) = body.transaction_id {
            df_db::get_transaction(self.pool(), transaction_id).await?;
        }
        if let Some(customer_id) = body.customer_id {
            df_db::get_customer(self.pool(), customer_id).await?;
        }
        let mut domain = DomainDelivery::new(
            self.config().org_id,
            self.config().store_id,
            body.transaction_id,
        );
        domain.customer_id = body.customer_id;
        domain.address_json = body.address_json;
        domain.scheduled_date = body.scheduled_date;
        domain.priority = body.priority.unwrap_or(0);
        domain.vehicle = body.vehicle;
        let delivery = Delivery {
            id: domain.id,
            org_id: domain.org_id,
            store_id: domain.store_id,
            transaction_id: domain.transaction_id,
            customer_id: domain.customer_id,
            driver_id: None,
            status: domain.status.as_str().to_string(),
            address_json: domain.address_json,
            scheduled_date: domain.scheduled_date,
            priority: domain.priority,
            vehicle: domain.vehicle,
            created_at: domain.created_at,
            updated_at: domain.updated_at,
        };
        df_db::insert_delivery(self.pool(), &delivery).await?;
        self.delivery_view(delivery).await
    }

    /// Fetch one delivery, with its POD and audit trail.
    pub async fn get_delivery_view(&self, id: Uuid) -> Result<DeliveryView, EdgeError> {
        let delivery = self.get_delivery_row(id).await?;
        self.delivery_view(delivery).await
    }

    /// The dispatch board: this store's open deliveries, highest
    /// priority first, then oldest first
    /// (`df-db::list_dispatch_board`), optionally filtered by
    /// status, driver and scheduled date. Delivered / cancelled
    /// rows are excluded from the board itself — fetch one by id
    /// to see them.
    pub async fn list_deliveries(
        &self,
        status: Option<&str>,
        driver_id: Option<Uuid>,
        scheduled_date: Option<NaiveDate>,
    ) -> Result<Vec<DeliveryView>, EdgeError> {
        if let Some(status) = status {
            delivery_status_from_str(status)?;
        }
        let mut deliveries =
            df_db::list_dispatch_board(self.pool(), self.config().store_id).await?;
        if let Some(status) = status {
            deliveries.retain(|d| d.status == status);
        }
        if let Some(driver_id) = driver_id {
            deliveries.retain(|d| d.driver_id == Some(driver_id));
        }
        if let Some(scheduled_date) = scheduled_date {
            deliveries.retain(|d| d.scheduled_date == Some(scheduled_date));
        }
        let mut views = Vec::with_capacity(deliveries.len());
        for delivery in deliveries {
            views.push(self.delivery_view(delivery).await?);
        }
        Ok(views)
    }

    /// Assign a driver (and optionally a vehicle) to a draft
    /// delivery, via the `df-delivery` state machine
    /// (`df-db::assign_delivery`). The driver, vehicle, status
    /// and audit event commit together.
    pub async fn assign_delivery(
        &self,
        id: Uuid,
        body: AssignDeliveryRequest,
    ) -> Result<DeliveryView, EdgeError> {
        self.get_delivery_row(id).await?;
        df_db::assign_delivery(
            self.pool(),
            id,
            body.driver_id,
            body.vehicle,
            actor_or_nil(body.actor_user_id),
            body.note,
            Utc::now(),
        )
        .await?;
        self.get_delivery_view(id).await
    }

    /// Move a delivery along the status machine
    /// (`df-db::transition_delivery`). A direct jump to
    /// `delivered` is refused — close the delivery out with a
    /// POD.
    pub async fn set_delivery_status(
        &self,
        id: Uuid,
        body: SetDeliveryStatusRequest,
    ) -> Result<DeliveryView, EdgeError> {
        let target = delivery_status_from_str(&body.status)?;
        if target == DeliveryStatus::Delivered {
            return Err(EdgeError::InvalidInput(
                "a delivery cannot be set to delivered directly — submit a proof of delivery (POST /deliveries/{id}/pod)".to_string(),
            ));
        }
        self.get_delivery_row(id).await?;
        df_db::transition_delivery(
            self.pool(),
            id,
            target,
            actor_or_nil(body.actor_user_id),
            body.note,
            Utc::now(),
        )
        .await?;
        self.get_delivery_view(id).await
    }

    // --- packing slip -------------------------------------------------------

    /// Build the packing slip for a delivery: the linked sale's
    /// lines (empty when the delivery names no transaction), plus
    /// the persisted `df-delivery` renderings (42-column text +
    /// ZPL). The slip is rendered and stored on first fetch and
    /// re-used after that, so the exact printed slip can be
    /// re-printed.
    pub async fn packing_slip(&self, id: Uuid) -> Result<PackingSlipView, EdgeError> {
        let delivery = self.get_delivery_row(id).await?;
        let stored: PackingSlipRow =
            match df_db::get_packing_slip_for_delivery(self.pool(), id).await? {
                Some(row) => row,
                None => {
                    df_db::render_and_store_packing_slip(self.pool(), id, &self.config().store_name)
                        .await?
                }
            };
        let mut lines = Vec::new();
        let mut doc_number = None;
        if let Some(transaction_id) = delivery.transaction_id {
            let transaction = df_db::get_transaction(self.pool(), transaction_id).await?;
            doc_number = Some(transaction.doc_number);
            for line in df_db::list_transaction_lines(self.pool(), transaction_id).await? {
                lines.push(PackingSlipLine {
                    product_id: line.product_id,
                    description: line.description,
                    qty: line.qty,
                    uom: line.uom_code,
                });
            }
        }
        Ok(PackingSlipView {
            delivery_id: delivery.id,
            transaction_id: delivery.transaction_id,
            doc_number,
            customer_id: delivery.customer_id,
            address_json: delivery.address_json,
            scheduled_date: delivery.scheduled_date,
            status: delivery.status,
            lines,
            text: stored.rendered_text,
            zpl: stored.rendered_zpl,
        })
    }

    // --- proof of delivery --------------------------------------------------

    /// Submit proof of delivery and close the delivery out. The
    /// signature bytes (base64) and the photo reference are
    /// assembled into a `df-delivery::PodRecord`; close-out
    /// requires both parts, and on an incomplete POD nothing is
    /// written — no pod row, no status change, no audit event.
    /// On success the delivery becomes `delivered`, the audit
    /// event is written, and the linked order auto-closes.
    ///
    /// Idempotency (post-v1.3.0 roadmap item 5): when
    /// `body.idempotency_key` is present, a replay of the same key
    /// returns the stored close-out view and applies nothing again
    /// — the check runs before the status gate, because a replayed
    /// POD arrives after the delivery is already `delivered` and
    /// the gate would otherwise refuse it. The stored result is
    /// recorded only after a successful close-out, in
    /// `mobile_idempotency_keys` (migration 0022, flow `pod`) —
    /// the same pattern as portal bill pay. A key that was never
    /// applied (e.g. the first attempt failed validation) applies
    /// normally.
    pub async fn submit_pod(
        &self,
        id: Uuid,
        body: SubmitPodRequest,
    ) -> Result<DeliveryView, EdgeError> {
        let key = body
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string);
        if let Some(key) = &key
            && let Some(stored) =
                df_db::get_mobile_idempotency_result(self.pool(), df_db::flow::POD, key).await?
        {
            let view: DeliveryView = serde_json::from_str(&stored.result_json).map_err(|err| {
                EdgeError::InvalidInput(format!(
                    "stored POD result for idempotency key {key} is corrupt: {err}"
                ))
            })?;
            return Ok(view);
        }
        let delivery = self.get_delivery_row(id).await?;
        if delivery.status != DeliveryStatus::OutForDelivery.as_str() {
            return Err(EdgeError::InvalidInput(format!(
                "delivery {id} is {} — a POD can only be submitted while out for delivery",
                delivery.status
            )));
        }
        if body.received_by.trim().is_empty() {
            return Err(EdgeError::InvalidInput(
                "received_by must not be empty".to_string(),
            ));
        }
        if let Some(photo_sha256) = &body.photo_sha256
            && !is_hex64(photo_sha256)
        {
            return Err(EdgeError::InvalidInput(
                "photo_sha256 must be 64 hex characters".to_string(),
            ));
        }
        // A server-stored photo reference is verified against the
        // stored file (exists + SHA-256 matches) before anything
        // is written — a replay that re-sends a ref whose file was
        // deleted, or a tampered hash, fails here instead of
        // closing the delivery out on evidence that is not there.
        if let Some(photo_ref) = &body.photo_ref
            && photo_ref.starts_with(POD_PHOTO_REF_PREFIX)
        {
            self.verify_stored_pod_photo(id, photo_ref, body.photo_sha256.as_deref())
                .await?;
        }
        let signature_bytes = BASE64_STANDARD
            .decode(body.signature_b64.trim())
            .map_err(|_| {
                EdgeError::InvalidInput("signature_b64 is not valid base64".to_string())
            })?;
        let signed_at = body.signed_at.unwrap_or_else(Utc::now);
        let signature =
            PodSignature::capture(signature_bytes, body.received_by.clone(), signed_at)?;
        let mut pod = PodRecord::new(id);
        pod.record_signature(signature, signed_at);
        if let Some(photo_ref) = &body.photo_ref {
            let photo = PodPhoto::record(
                photo_ref.clone(),
                body.photo_sha256.clone().unwrap_or_default(),
                signed_at,
            )?;
            pod.record_photo(photo, signed_at);
        }
        if !pod.is_complete() {
            return Err(EdgeError::InvalidInput(format!(
                "cannot close out delivery {id}: proof of delivery incomplete, missing {}",
                pod.missing_parts().join(", ")
            )));
        }
        // The POD is complete: persist the evidence row, then
        // close out (which re-verifies the stored row through
        // the domain and writes status + audit event + order
        // close-out in one transaction).
        let now = Utc::now();
        let signature = pod.signature.as_ref().expect("pod is complete");
        let photo = pod.photo.as_ref().expect("pod is complete");
        let pod_row = DeliveryPod {
            id: pod.id,
            delivery_id: id,
            signature_sha256: signature.sha256_hex.clone(),
            signature_b64: signature.to_b64(),
            photo_ref: Some(photo.path.clone()),
            photo_sha256: Some(photo.sha256_hex.clone()),
            photo_at: Some(photo.captured_at),
            received_by: signature.signer_name.clone(),
            signed_at: signature.captured_at,
            created_at: now,
        };
        df_db::insert_delivery_pod(self.pool(), &pod_row).await?;
        df_db::close_out_delivery(self.pool(), id, actor_or_nil(body.actor_user_id), now).await?;
        let view = self.get_delivery_view(id).await?;
        if let Some(key) = &key {
            let result_json = serde_json::to_string(&view).map_err(|err| {
                EdgeError::InvalidInput(format!(
                    "POD result for idempotency key {key} could not be serialised: {err}"
                ))
            })?;
            df_db::insert_mobile_idempotency_result(
                self.pool(),
                &df_db::MobileIdempotencyRow {
                    idempotency_key: key.clone(),
                    flow: df_db::flow::POD.to_string(),
                    resource_id: Some(id),
                    result_json,
                    created_at: Utc::now(),
                },
            )
            .await?;
        }
        Ok(view)
    }

    /// The POD for a delivery, when one was submitted.
    pub async fn get_pod(&self, id: Uuid) -> Result<Option<DeliveryPod>, EdgeError> {
        self.get_delivery_row(id).await?;
        Ok(df_db::get_delivery_pod_for_delivery(self.pool(), id).await?)
    }

    // --- POD photo upload / storage -------------------------------------------

    /// Upload a POD photo: decode the base64 bytes, enforce the
    /// size cap and the image content-type allowlist, hash them
    /// (SHA-256), and store them under the POD photo directory as
    /// `{delivery_id}/{sha256}.{ext}`. Re-uploading the same bytes
    /// is a no-op (content-addressed name). The delivery must
    /// exist; any status is fine — the driver uploads the photo
    /// before submitting the POD.
    pub async fn upload_pod_photo(
        &self,
        id: Uuid,
        body: UploadPodPhotoRequest,
    ) -> Result<PodPhotoUploadResult, EdgeError> {
        self.get_delivery_row(id).await?;
        let extension = pod_photo_extension(&body.content_type).ok_or_else(|| {
            EdgeError::InvalidInput(format!(
                "pod photo content_type must be image/jpeg, image/png, or image/webp, got {:?}",
                body.content_type
            ))
        })?;
        if body.filename.trim().is_empty() {
            return Err(EdgeError::InvalidInput(
                "pod photo filename must not be empty".to_string(),
            ));
        }
        let bytes = BASE64_STANDARD
            .decode(body.photo_b64.trim())
            .map_err(|_| EdgeError::InvalidInput("photo_b64 is not valid base64".to_string()))?;
        if bytes.is_empty() {
            return Err(EdgeError::InvalidInput(
                "pod photo must not be empty".to_string(),
            ));
        }
        if bytes.len() > MAX_POD_PHOTO_BYTES {
            return Err(EdgeError::InvalidInput(format!(
                "pod photo is {} bytes, over the {MAX_POD_PHOTO_BYTES}-byte cap",
                bytes.len()
            )));
        }
        let sha256_hex = df_delivery::sha256_hex(&bytes);
        let dir = self.pod_photo_dir().join(id.to_string());
        tokio::fs::create_dir_all(&dir).await?;
        let filename = format!("{sha256_hex}.{extension}");
        let path = dir.join(&filename);
        if !path.exists() {
            tokio::fs::write(&path, &bytes).await?;
        }
        Ok(PodPhotoUploadResult {
            photo_ref: format!("{POD_PHOTO_REF_PREFIX}{id}/{filename}"),
            sha256_hex,
            size_bytes: bytes.len(),
            content_type: body.content_type.trim().to_ascii_lowercase(),
        })
    }

    /// The stored POD photo bytes for a delivery, with their
    /// content type — for verifying (or showing) the evidence
    /// after the fact. Only server-stored photos (ref starts with
    /// `pod-photos/`) can be read back; a legacy device-local
    /// reference has no bytes on this edge. The bytes are
    /// re-hashed on read and must match the POD row's hash.
    pub async fn get_pod_photo(&self, id: Uuid) -> Result<(String, Vec<u8>), EdgeError> {
        let pod = self
            .get_pod(id)
            .await?
            .ok_or_else(|| EdgeError::NotFound(format!("delivery {id} has no submitted POD")))?;
        let photo_ref = pod
            .photo_ref
            .as_deref()
            .ok_or_else(|| EdgeError::NotFound(format!("delivery {id} POD has no photo")))?;
        let Some(rest) = photo_ref.strip_prefix(POD_PHOTO_REF_PREFIX) else {
            return Err(EdgeError::NotFound(format!(
                "delivery {id} POD photo {photo_ref:?} is a device-local reference, not stored on this edge"
            )));
        };
        let (_, content_type) = self.stored_pod_photo_parts(id, rest)?;
        let path = self.pod_photo_dir().join(rest);
        let bytes = tokio::fs::read(&path).await.map_err(|_| {
            EdgeError::NotFound(format!(
                "stored POD photo {photo_ref:?} is missing from the photo directory"
            ))
        })?;
        let actual = df_delivery::sha256_hex(&bytes);
        if Some(actual.as_str()) != pod.photo_sha256.as_deref() {
            return Err(EdgeError::InvalidInput(format!(
                "stored POD photo {photo_ref:?} does not match its recorded SHA-256"
            )));
        }
        Ok((content_type, bytes))
    }

    /// Validate a server-stored photo reference's shape
    /// (`{delivery_id}/{64-hex}.{jpg|png|webp}` for this
    /// delivery) and return the filename + content type. The
    /// strict shape is the path-traversal guard: no `..`, no
    /// slashes beyond the one separator, no other directory.
    fn stored_pod_photo_parts(
        &self,
        delivery_id: Uuid,
        rest: &str,
    ) -> Result<(String, String), EdgeError> {
        let mut parts = rest.split('/');
        let dir_id = parts.next().unwrap_or_default();
        let filename = parts.next().unwrap_or_default();
        if parts.next().is_some() || dir_id != delivery_id.to_string() || filename.is_empty() {
            return Err(EdgeError::InvalidInput(format!(
                "malformed stored POD photo reference: {POD_PHOTO_REF_PREFIX}{rest}"
            )));
        }
        let (stem, extension) = filename.rsplit_once('.').ok_or_else(|| {
            EdgeError::InvalidInput(format!(
                "malformed stored POD photo reference: {POD_PHOTO_REF_PREFIX}{rest}"
            ))
        })?;
        if stem.len() != 64 || !stem.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(EdgeError::InvalidInput(format!(
                "malformed stored POD photo reference: {POD_PHOTO_REF_PREFIX}{rest}"
            )));
        }
        let content_type = match extension {
            "jpg" => "image/jpeg",
            "png" => "image/png",
            "webp" => "image/webp",
            _ => {
                return Err(EdgeError::InvalidInput(format!(
                    "malformed stored POD photo reference: {POD_PHOTO_REF_PREFIX}{rest}"
                )));
            }
        };
        Ok((filename.to_string(), content_type.to_string()))
    }

    /// Verify a server-stored photo reference against the file on
    /// disk before a POD is accepted: the file must exist and its
    /// SHA-256 must equal the claimed `photo_sha256`.
    async fn verify_stored_pod_photo(
        &self,
        delivery_id: Uuid,
        photo_ref: &str,
        expected_sha256: Option<&str>,
    ) -> Result<(), EdgeError> {
        let Some(rest) = photo_ref.strip_prefix(POD_PHOTO_REF_PREFIX) else {
            return Ok(());
        };
        self.stored_pod_photo_parts(delivery_id, rest)?;
        let path = self.pod_photo_dir().join(rest);
        let bytes = tokio::fs::read(&path).await.map_err(|_| {
            EdgeError::InvalidInput(format!(
                "stored POD photo {photo_ref:?} is missing — upload the photo before submitting the POD"
            ))
        })?;
        let actual = df_delivery::sha256_hex(&bytes);
        match expected_sha256 {
            Some(expected) if actual != expected => Err(EdgeError::InvalidInput(format!(
                "stored POD photo {photo_ref:?} SHA-256 does not match photo_sha256"
            ))),
            Some(_) => Ok(()),
            // No hash claimed: the file existing is enough to
            // close out on (the POD row records the hash the
            // server just computed... via the upload response the
            // client echoes — a caller that omits it entirely is
            // still holding a real stored file).
            None => Ok(()),
        }
    }
}
