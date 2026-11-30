//! Scheduled report delivery: a file-based email outbox (Phase 6,
//! v1.0; spec §7).
//!
//! There is **no live SMTP send** in this module — deliberately. A
//! scheduled email job renders a report (Typst PDF and/or CSV) and
//! records the send intent in an outbox directory on disk:
//!
//! * the rendered file, e.g. `kpi-2026-01-10-<id>.pdf`;
//! * `manifest.json` — one [`EmailDelivery`] per queued file,
//!   recording the recipient, subject, rendered file name, its
//!   SHA-256, and the scheduled time.
//!
//! The sender lives in `df-mail`: it reads the manifest, delivers
//! each `queued` entry over SMTP when configured, and marks the
//! entry `sent` (or `failed`, with the reason in [`EmailDelivery::error`])
//! via [`update_outbox_delivery`]. Until a sender exists the manifest
//! is the honest record of what *would* have been sent, and `status`
//! stays `"queued"`. Nothing in this module opens a socket.
//!
//! The manifest is read-modify-written as one JSON array. That is
//! safe for the single-process edge daemon / `df-server jobs run`
//! writer; concurrent writers from two processes are not guarded
//! (no file lock) — run one delivery writer per outbox directory.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use uuid::Uuid;

use crate::error::ReportError;

/// One queued report email: the send intent plus the rendered
/// file it carries. `status` starts as `"queued"`; the `df-mail`
/// sender moves it to `"sent"` (recording [`EmailDelivery::sent_at`])
/// or `"failed"` (recording the reason in [`EmailDelivery::error`]).
/// Both new fields default when absent, so manifests written before
/// they existed still parse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailDelivery {
    pub id: Uuid,
    pub report_kind: String,
    pub recipient: String,
    pub subject: String,
    pub file_name: String,
    pub file_sha256: String,
    pub scheduled_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub status: String,
    /// When the sender marked this entry `sent` (`None` otherwise).
    #[serde(default)]
    pub sent_at: Option<DateTime<Utc>>,
    /// Why the sender marked this entry `failed` (`None` otherwise).
    #[serde(default)]
    pub error: Option<String>,
}

fn manifest_path(outbox_dir: &Path) -> PathBuf {
    outbox_dir.join("manifest.json")
}

/// SHA-256 hex of rendered bytes — the value the manifest stores
/// so a relay (or an auditor) can verify the file it sends.
pub fn file_sha256(bytes: &[u8]) -> String {
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Read the outbox manifest (`manifest.json` in `outbox_dir`).
/// An absent manifest reads as an empty outbox; a present but
/// malformed one is an error, never silently dropped.
pub fn read_outbox_manifest(outbox_dir: &Path) -> Result<Vec<EmailDelivery>, ReportError> {
    let path = manifest_path(outbox_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            ReportError::InvalidInput(format!("outbox manifest {path:?} is not valid JSON: {e}"))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(ReportError::Io(e)),
    }
}

/// Write the whole manifest back to `manifest.json` in
/// `outbox_dir` (created if needed).
fn write_outbox_manifest(
    outbox_dir: &Path,
    deliveries: &[EmailDelivery],
) -> Result<(), ReportError> {
    std::fs::create_dir_all(outbox_dir)?;
    std::fs::write(
        manifest_path(outbox_dir),
        serde_json::to_string_pretty(deliveries).map_err(|e| {
            ReportError::InvalidInput(format!("outbox manifest did not serialise: {e}"))
        })?,
    )?;
    Ok(())
}

/// Mark one manifest entry `sent` or `failed` (the `df-mail`
/// sender's record of a delivery attempt). `status` must be
/// `"sent"` or `"failed"`; anything else is refused rather than
/// written. A `sent` entry records `sent_at = now` and clears any
/// earlier error; a `failed` entry clears `sent_at` and records
/// the `error` reason (empty when `None` is passed — pass the
/// reason). An unknown `id` is an error, never a silent no-op, so
/// a sender cannot believe it delivered a message it did not mark.
pub fn update_outbox_delivery(
    outbox_dir: &Path,
    id: Uuid,
    status: &str,
    error: Option<&str>,
) -> Result<EmailDelivery, ReportError> {
    if status != "sent" && status != "failed" {
        return Err(ReportError::InvalidInput(format!(
            "outbox delivery status must be \"sent\" or \"failed\", got {status:?}"
        )));
    }
    let mut deliveries = read_outbox_manifest(outbox_dir)?;
    let Some(delivery) = deliveries.iter_mut().find(|d| d.id == id) else {
        return Err(ReportError::InvalidInput(format!(
            "outbox manifest has no delivery {id}"
        )));
    };
    delivery.status = status.to_string();
    if status == "sent" {
        delivery.sent_at = Some(Utc::now());
        delivery.error = None;
    } else {
        delivery.sent_at = None;
        delivery.error = Some(error.unwrap_or_default().to_string());
    }
    let updated = delivery.clone();
    write_outbox_manifest(outbox_dir, &deliveries)?;
    Ok(updated)
}
/// file into `outbox_dir` (created if needed), then append the
/// delivery record to `manifest.json` and return it.
///
/// `file_name` must be a bare file name (no separators, no `..`)
/// — a path in it is refused rather than written outside the
/// outbox.
pub fn deliver_to_outbox(
    outbox_dir: &Path,
    report_kind: &str,
    recipient: &str,
    subject: &str,
    scheduled_at: DateTime<Utc>,
    file_name: &str,
    bytes: &[u8],
) -> Result<EmailDelivery, ReportError> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains("..")
    {
        return Err(ReportError::InvalidInput(format!(
            "outbox file_name must be a bare file name, got {file_name:?}"
        )));
    }
    std::fs::create_dir_all(outbox_dir)?;
    std::fs::write(outbox_dir.join(file_name), bytes)?;
    let mut deliveries = read_outbox_manifest(outbox_dir)?;
    let delivery = EmailDelivery {
        id: Uuid::now_v7(),
        report_kind: report_kind.to_string(),
        recipient: recipient.to_string(),
        subject: subject.to_string(),
        file_name: file_name.to_string(),
        file_sha256: file_sha256(bytes),
        scheduled_at,
        created_at: Utc::now(),
        status: "queued".to_string(),
        sent_at: None,
        error: None,
    };
    deliveries.push(delivery.clone());
    write_outbox_manifest(outbox_dir, &deliveries)?;
    Ok(delivery)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_outbox() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("df-outbox-test-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn outbox_writes_file_and_manifest_entry() {
        let dir = temp_outbox();
        let bytes = b"%PDF-1.4 fake pdf bytes";
        let scheduled_at = Utc::now();
        let delivery = deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard 2026-01-10",
            scheduled_at,
            "kpi-2026-01-10.pdf",
            bytes,
        )
        .unwrap();
        assert_eq!(delivery.report_kind, "kpi-dashboard");
        assert_eq!(delivery.recipient, "manager@example.com");
        assert_eq!(delivery.file_name, "kpi-2026-01-10.pdf");
        assert_eq!(delivery.file_sha256, file_sha256(bytes));
        assert_eq!(delivery.scheduled_at, scheduled_at);
        // The status is honest: queued, not sent — no SMTP exists.
        assert_eq!(delivery.status, "queued");
        assert_eq!(
            std::fs::read(dir.join("kpi-2026-01-10.pdf")).unwrap(),
            bytes
        );

        let manifest = read_outbox_manifest(&dir).unwrap();
        assert_eq!(manifest.len(), 1);
        assert_eq!(manifest[0], delivery);

        // A second delivery appends; the first entry is untouched.
        let second = deliver_to_outbox(
            &dir,
            "eco-remittance",
            "accounts@example.com",
            "Eco remittance Feb 2026",
            scheduled_at,
            "eco-2026-02.csv",
            b"country_code,region_code\n",
        )
        .unwrap();
        let manifest = read_outbox_manifest(&dir).unwrap();
        assert_eq!(manifest.len(), 2);
        assert_eq!(manifest[0], delivery);
        assert_eq!(manifest[1], second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outbox_rejects_path_traversal_file_names() {
        let dir = temp_outbox();
        for bad in ["../escape.pdf", "sub/file.pdf", ""] {
            let err = deliver_to_outbox(
                &dir,
                "kpi-dashboard",
                "a@example.com",
                "subject",
                Utc::now(),
                bad,
                b"x",
            )
            .unwrap_err();
            assert!(err.to_string().contains("bare file name"));
        }
        // Nothing was written outside the outbox.
        assert!(read_outbox_manifest(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_outbox_reads_as_no_deliveries() {
        let dir = temp_outbox();
        assert!(read_outbox_manifest(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_marks_sent_then_failed_and_round_trips() {
        let dir = temp_outbox();
        let delivery = deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard",
            Utc::now(),
            "kpi.pdf",
            b"%PDF-1.4",
        )
        .unwrap();
        assert_eq!(delivery.sent_at, None);
        assert_eq!(delivery.error, None);

        let sent = update_outbox_delivery(&dir, delivery.id, "sent", None).unwrap();
        assert_eq!(sent.status, "sent");
        assert!(sent.sent_at.is_some());
        assert_eq!(sent.error, None);
        // The manifest on disk agrees.
        let manifest = read_outbox_manifest(&dir).unwrap();
        assert_eq!(manifest.len(), 1);
        assert_eq!(manifest[0], sent);

        // A later failure overwrites the sent mark (a retry that
        // failed is a failure, not a sent delivery).
        let failed =
            update_outbox_delivery(&dir, delivery.id, "failed", Some("550 relay refused")).unwrap();
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.sent_at, None);
        assert_eq!(failed.error.as_deref(), Some("550 relay refused"));
        assert_eq!(read_outbox_manifest(&dir).unwrap()[0], failed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_refuses_other_statuses_and_unknown_ids() {
        let dir = temp_outbox();
        let delivery = deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard",
            Utc::now(),
            "kpi.pdf",
            b"%PDF-1.4",
        )
        .unwrap();
        assert!(
            update_outbox_delivery(&dir, delivery.id, "queued", None)
                .unwrap_err()
                .to_string()
                .contains("must be \"sent\" or \"failed\"")
        );
        assert!(
            update_outbox_delivery(&dir, Uuid::now_v7(), "sent", None)
                .unwrap_err()
                .to_string()
                .contains("has no delivery")
        );
        // Nothing was rewritten by the refused updates.
        assert_eq!(read_outbox_manifest(&dir).unwrap()[0].status, "queued");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_manifest_without_sent_at_and_error_still_parses() {
        // Manifests written before the sent/failed fields existed
        // must keep parsing (the fields default).
        let dir = temp_outbox();
        let id = Uuid::now_v7();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!([{
                "id": id,
                "report_kind": "kpi-dashboard",
                "recipient": "manager@example.com",
                "subject": "KPI dashboard",
                "file_name": "kpi.pdf",
                "file_sha256": "abc",
                "scheduled_at": "2026-01-10T00:00:00Z",
                "created_at": "2026-01-10T00:00:00Z",
                "status": "queued",
            }])
            .to_string(),
        )
        .unwrap();
        let manifest = read_outbox_manifest(&dir).unwrap();
        assert_eq!(manifest.len(), 1);
        assert_eq!(manifest[0].sent_at, None);
        assert_eq!(manifest[0].error, None);
        // And the entry can still be marked sent.
        assert_eq!(
            update_outbox_delivery(&dir, id, "sent", None)
                .unwrap()
                .status,
            "sent"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
