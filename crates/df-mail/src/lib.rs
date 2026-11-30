//! `df-mail` — optional SMTP delivery behind the `df-reports`
//! file-based email outbox (post-v1.3.0 roadmap item 2).
//!
//! The outbox (`manifest.json` + rendered files) is the record of
//! what should be sent. This crate is the sender that reads it:
//!
//! * [`SmtpConfig::from_env`] — `DF_SMTP_*` environment variables
//!   only (`DF_SMTP_HOST`, `DF_SMTP_PORT`, `DF_SMTP_USERNAME`,
//!   `DF_SMTP_PASSWORD`, `DF_SMTP_TLS`, `DF_SMTP_FROM`). No
//!   credentials are stored anywhere in the repo, no provider is
//!   hardcoded, and nothing is signed up for. When `DF_SMTP_HOST`
//!   is unset the config is `None` — SMTP is **opt-in** — and
//!   callers must keep today's behaviour: the manifest stays
//!   `queued` and `mailto:` still works.
//! * [`send_queued_mail`] — sends every `queued` (and retries
//!   every `failed`) manifest entry through a [`MailTransport`],
//!   verifying the rendered file's SHA-256 against the manifest
//!   before sending, then marks the entry `sent` or `failed` (with
//!   the reason) via `df-reports`.
//! * [`LettreTransport`] — the real transport, built on lettre's
//!   async SMTP transport (STARTTLS on 587, implicit TLS on 465,
//!   or plaintext for a local relay).
//!
//! The trait seam is what makes this testable without a real mail
//! server: tests use a stub transport, plus a loopback SMTP server
//! for the lettre transport itself. Delivery against a real mail
//! server is **untested** — no SMTP credentials exist in this
//! environment — and the plan records that plainly.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use uuid::Uuid;

pub mod lettre_transport;

pub use lettre_transport::LettreTransport;

/// Errors sending mail: bad configuration, a transport failure, or
/// an outbox read/write failure.
#[derive(Debug, thiserror::Error)]
pub enum MailError {
    #[error("SMTP configuration error: {0}")]
    Config(String),
    #[error("SMTP send failed: {0}")]
    Transport(String),
    #[error("email outbox error: {0}")]
    Outbox(#[from] df_reports::ReportError),
}

/// How the SMTP connection is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpTls {
    /// Plaintext (local relay only — never for a public server).
    Off,
    /// STARTTLS upgrade on the submission port (587). The default.
    StartTls,
    /// Implicit TLS from connect (SMTPS, port 465).
    Tls,
}

impl SmtpTls {
    fn parse(text: &str) -> Result<Self, MailError> {
        match text.to_ascii_lowercase().as_str() {
            "off" | "none" | "plaintext" => Ok(SmtpTls::Off),
            "starttls" | "start-tls" | "tls-start" => Ok(SmtpTls::StartTls),
            "tls" | "smtps" | "implicit" => Ok(SmtpTls::Tls),
            other => Err(MailError::Config(format!(
                "DF_SMTP_TLS must be off, starttls or tls, got {other:?}"
            ))),
        }
    }
}

/// SMTP server configuration, from environment variables only.
///
/// * `DF_SMTP_HOST` — the server (unset = SMTP not configured).
/// * `DF_SMTP_PORT` — default 587 for STARTTLS, 465 for implicit
///   TLS, 25 for plaintext.
/// * `DF_SMTP_USERNAME` / `DF_SMTP_PASSWORD` — both or neither;
///   one without the other is a configuration error.
/// * `DF_SMTP_TLS` — `off` | `starttls` (default) | `tls`.
/// * `DF_SMTP_FROM` — the envelope sender (required when a host
///   is set).
#[derive(Clone, PartialEq, Eq)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub tls: SmtpTls,
    pub from: String,
}

impl std::fmt::Debug for SmtpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("tls", &self.tls)
            .field("from", &self.from)
            .finish()
    }
}

impl SmtpConfig {
    /// Read the configuration from the process environment.
    /// Returns `Ok(None)` when `DF_SMTP_HOST` is unset or empty —
    /// SMTP is opt-in, and that is not an error.
    pub fn from_env() -> Result<Option<Self>, MailError> {
        let vars: HashMap<String, String> = std::env::vars().collect();
        Self::from_vars(&vars)
    }

    /// Parse the configuration from a variable map (the testable
    /// core of [`SmtpConfig::from_env`]).
    pub fn from_vars(vars: &HashMap<String, String>) -> Result<Option<Self>, MailError> {
        let host = vars
            .get("DF_SMTP_HOST")
            .map(|h| h.trim().to_string())
            .unwrap_or_default();
        if host.is_empty() {
            return Ok(None);
        }
        let tls = match vars.get("DF_SMTP_TLS") {
            Some(text) => SmtpTls::parse(text)?,
            None => SmtpTls::StartTls,
        };
        let port = match vars.get("DF_SMTP_PORT") {
            Some(text) => text.trim().parse::<u16>().map_err(|_| {
                MailError::Config(format!("DF_SMTP_PORT must be a port number, got {text:?}"))
            })?,
            None => match tls {
                SmtpTls::Tls => 465,
                SmtpTls::StartTls => 587,
                SmtpTls::Off => 25,
            },
        };
        let username = vars
            .get("DF_SMTP_USERNAME")
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty());
        let password = vars
            .get("DF_SMTP_PASSWORD")
            .map(|p| p.to_string())
            .filter(|p| !p.is_empty());
        match (&username, &password) {
            (Some(_), None) | (None, Some(_)) => {
                return Err(MailError::Config(
                    "DF_SMTP_USERNAME and DF_SMTP_PASSWORD must be set together".to_string(),
                ));
            }
            _ => {}
        }
        let from = vars
            .get("DF_SMTP_FROM")
            .map(|f| f.trim().to_string())
            .unwrap_or_default();
        if from.is_empty() {
            return Err(MailError::Config(
                "DF_SMTP_FROM is required when DF_SMTP_HOST is set".to_string(),
            ));
        }
        Ok(Some(SmtpConfig {
            host,
            port,
            username,
            password,
            tls,
            from,
        }))
    }
}

/// One file attached to an outgoing message.
#[derive(Debug, Clone)]
pub struct MailAttachment {
    pub file_name: String,
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

impl MailAttachment {
    /// The MIME type for an outbox file, by extension. Rendered
    /// reports are PDFs and CSVs; anything else goes out as a
    /// generic binary attachment rather than being refused.
    pub fn content_type_for(file_name: &str) -> &'static str {
        if file_name.ends_with(".pdf") {
            "application/pdf"
        } else if file_name.ends_with(".csv") {
            "text/csv"
        } else {
            "application/octet-stream"
        }
    }
}

/// One outgoing message: a recipient, a subject, a plain-text
/// body, and the rendered report file(s) attached.
#[derive(Debug, Clone)]
pub struct OutgoingMail {
    pub to: String,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<MailAttachment>,
}

/// A mail sender. The trait is the seam that lets tests (and the
/// `df-server mail` / job callers) send without a real server: a
/// stub records the messages, [`LettreTransport`] really sends.
pub trait MailTransport {
    fn send(
        &self,
        mail: &OutgoingMail,
    ) -> impl std::future::Future<Output = Result<(), MailError>> + Send;
}

/// One delivery that failed in this run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedDelivery {
    pub id: Uuid,
    pub recipient: String,
    pub file_name: String,
    pub reason: String,
}

/// The outcome of one [`send_queued_mail`] run. `sent` +
/// `failed.len()` + `skipped` == `total`. A run that sent nothing
/// because SMTP is not configured is still a successful run — the
/// caller reports `smtp_configured: false` instead of erroring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SendQueuedSummary {
    pub smtp_configured: bool,
    pub total: usize,
    pub sent: usize,
    pub failed: Vec<FailedDelivery>,
    pub skipped: usize,
}

/// Send every `queued` manifest entry in `outbox_dir` (and retry
/// every `failed` one — a transient outage marks entries failed,
/// the next run retries them) through `transport`.
///
/// For each entry the rendered file is read back and its SHA-256
/// verified against the manifest before sending, so a tampered or
/// truncated file is never mailed. A sent entry is marked `sent`;
/// a send failure, a missing file, or a hash mismatch marks it
/// `failed` with the reason and the run continues with the next
/// entry. Entries already `sent` are skipped. A failure to *mark*
/// an entry after sending aborts the run with an error — the send
/// happened but is not recorded, and silently continuing would
/// risk a double-send on the next run.
pub async fn send_queued_mail(
    outbox_dir: &Path,
    transport: &impl MailTransport,
) -> Result<SendQueuedSummary, MailError> {
    let deliveries = df_reports::read_outbox_manifest(outbox_dir)?;
    let mut summary = SendQueuedSummary {
        smtp_configured: true,
        total: deliveries.len(),
        sent: 0,
        failed: Vec::new(),
        skipped: 0,
    };
    for delivery in &deliveries {
        if delivery.status != "queued" && delivery.status != "failed" {
            summary.skipped += 1;
            continue;
        }
        let file_path: PathBuf = outbox_dir.join(&delivery.file_name);
        let bytes = match std::fs::read(&file_path) {
            Ok(bytes) => bytes,
            Err(err) => {
                let reason = format!("cannot read {}: {err}", delivery.file_name);
                df_reports::update_outbox_delivery(
                    outbox_dir,
                    delivery.id,
                    "failed",
                    Some(&reason),
                )?;
                summary.failed.push(FailedDelivery {
                    id: delivery.id,
                    recipient: delivery.recipient.clone(),
                    file_name: delivery.file_name.clone(),
                    reason,
                });
                continue;
            }
        };
        if df_reports::file_sha256(&bytes) != delivery.file_sha256 {
            let reason = format!(
                "file {} SHA-256 does not match the manifest — not sent",
                delivery.file_name
            );
            df_reports::update_outbox_delivery(outbox_dir, delivery.id, "failed", Some(&reason))?;
            summary.failed.push(FailedDelivery {
                id: delivery.id,
                recipient: delivery.recipient.clone(),
                file_name: delivery.file_name.clone(),
                reason,
            });
            continue;
        }
        let body = format!(
            "Decor POS report: {}.\n\nAttached: {} (scheduled {}).\n",
            delivery.report_kind, delivery.file_name, delivery.scheduled_at
        );
        let mail = OutgoingMail {
            to: delivery.recipient.clone(),
            subject: delivery.subject.clone(),
            body,
            attachments: vec![MailAttachment {
                content_type: MailAttachment::content_type_for(&delivery.file_name),
                file_name: delivery.file_name.clone(),
                bytes,
            }],
        };
        match transport.send(&mail).await {
            Ok(()) => {
                df_reports::update_outbox_delivery(outbox_dir, delivery.id, "sent", None)?;
                summary.sent += 1;
            }
            Err(err) => {
                let reason = err.to_string();
                df_reports::update_outbox_delivery(
                    outbox_dir,
                    delivery.id,
                    "failed",
                    Some(&reason),
                )?;
                summary.failed.push(FailedDelivery {
                    id: delivery.id,
                    recipient: delivery.recipient.clone(),
                    file_name: delivery.file_name.clone(),
                    reason,
                });
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A stub transport: records every message, optionally fails.
    #[derive(Debug, Default)]
    struct StubTransport {
        sent: Arc<Mutex<Vec<OutgoingMail>>>,
        fail_with: Option<String>,
    }

    impl MailTransport for StubTransport {
        async fn send(&self, mail: &OutgoingMail) -> Result<(), MailError> {
            if let Some(reason) = &self.fail_with {
                return Err(MailError::Transport(reason.clone()));
            }
            self.sent.lock().unwrap().push(mail.clone());
            Ok(())
        }
    }

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn temp_outbox() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("df-mail-test-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn smtp_config_defaults_by_tls_mode() {
        // No host at all: not configured, not an error.
        assert_eq!(SmtpConfig::from_vars(&vars(&[])).unwrap(), None);
        assert_eq!(
            SmtpConfig::from_vars(&vars(&[("DF_SMTP_HOST", "  ")])).unwrap(),
            None
        );
        // STARTTLS default, port 587.
        let cfg = SmtpConfig::from_vars(&vars(&[
            ("DF_SMTP_HOST", "smtp.example.com"),
            ("DF_SMTP_FROM", "pos@example.com"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(cfg.port, 587);
        assert_eq!(cfg.tls, SmtpTls::StartTls);
        assert_eq!(cfg.username, None);
        // Implicit TLS defaults to 465.
        let cfg = SmtpConfig::from_vars(&vars(&[
            ("DF_SMTP_HOST", "smtp.example.com"),
            ("DF_SMTP_TLS", "tls"),
            ("DF_SMTP_FROM", "pos@example.com"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(cfg.port, 465);
        assert_eq!(cfg.tls, SmtpTls::Tls);
        // Explicit port wins; auth pair accepted.
        let cfg = SmtpConfig::from_vars(&vars(&[
            ("DF_SMTP_HOST", "smtp.example.com"),
            ("DF_SMTP_PORT", "2525"),
            ("DF_SMTP_TLS", "off"),
            ("DF_SMTP_USERNAME", "user"),
            ("DF_SMTP_PASSWORD", "secret"),
            ("DF_SMTP_FROM", "pos@example.com"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(cfg.port, 2525);
        assert_eq!(cfg.tls, SmtpTls::Off);
        assert_eq!(cfg.username.as_deref(), Some("user"));
    }

    #[test]
    fn smtp_config_rejects_partial_configuration() {
        // Missing FROM with a host set.
        assert!(
            SmtpConfig::from_vars(&vars(&[("DF_SMTP_HOST", "smtp.example.com")]))
                .unwrap_err()
                .to_string()
                .contains("DF_SMTP_FROM is required")
        );
        // Username without password.
        assert!(
            SmtpConfig::from_vars(&vars(&[
                ("DF_SMTP_HOST", "smtp.example.com"),
                ("DF_SMTP_FROM", "pos@example.com"),
                ("DF_SMTP_USERNAME", "user"),
            ]))
            .unwrap_err()
            .to_string()
            .contains("must be set together")
        );
        // Bad TLS mode and bad port.
        assert!(
            SmtpConfig::from_vars(&vars(&[
                ("DF_SMTP_HOST", "smtp.example.com"),
                ("DF_SMTP_FROM", "pos@example.com"),
                ("DF_SMTP_TLS", "smoke-signals"),
            ]))
            .unwrap_err()
            .to_string()
            .contains("DF_SMTP_TLS must be")
        );
        assert!(
            SmtpConfig::from_vars(&vars(&[
                ("DF_SMTP_HOST", "smtp.example.com"),
                ("DF_SMTP_FROM", "pos@example.com"),
                ("DF_SMTP_PORT", "not-a-port"),
            ]))
            .unwrap_err()
            .to_string()
            .contains("DF_SMTP_PORT must be")
        );
    }

    #[tokio::test]
    async fn send_queued_marks_sent_and_records_the_message() {
        let dir = temp_outbox();
        let delivery = df_reports::deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard 2026-01-10",
            chrono::Utc::now(),
            "kpi-2026-01-10.pdf",
            b"%PDF-1.4 fake pdf",
        )
        .unwrap();
        let stub = StubTransport::default();
        let summary = send_queued_mail(&dir, &stub).await.unwrap();
        assert_eq!(summary.total, 1);
        assert_eq!(summary.sent, 1);
        assert!(summary.failed.is_empty());
        assert_eq!(summary.skipped, 0);
        {
            let sent = stub.sent.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].to, "manager@example.com");
            assert_eq!(sent[0].subject, "KPI dashboard 2026-01-10");
            assert_eq!(sent[0].attachments.len(), 1);
            assert_eq!(sent[0].attachments[0].file_name, "kpi-2026-01-10.pdf");
            assert_eq!(sent[0].attachments[0].content_type, "application/pdf");
            assert_eq!(sent[0].attachments[0].bytes, b"%PDF-1.4 fake pdf");
        }
        let manifest = df_reports::read_outbox_manifest(&dir).unwrap();
        assert_eq!(manifest.len(), 1);
        assert_eq!(manifest[0].status, "sent");
        assert!(manifest[0].sent_at.is_some());
        assert_eq!(manifest[0].error, None);
        assert_eq!(manifest[0].id, delivery.id);
        // A second run skips the sent entry — no double-send.
        let summary = send_queued_mail(&dir, &stub).await.unwrap();
        assert_eq!(summary.sent, 0);
        assert_eq!(summary.skipped, 1);
        assert_eq!(stub.sent.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn send_queued_marks_failed_and_continues() {
        let dir = temp_outbox();
        df_reports::deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard",
            chrono::Utc::now(),
            "kpi.pdf",
            b"%PDF-1.4",
        )
        .unwrap();
        df_reports::deliver_to_outbox(
            &dir,
            "eco-remittance",
            "accounts@example.com",
            "Eco remittance",
            chrono::Utc::now(),
            "eco.csv",
            b"country_code,region_code\n",
        )
        .unwrap();
        let stub = StubTransport {
            fail_with: Some("550 relay refused".to_string()),
            ..Default::default()
        };
        let summary = send_queued_mail(&dir, &stub).await.unwrap();
        assert_eq!(summary.total, 2);
        assert_eq!(summary.sent, 0);
        assert_eq!(summary.failed.len(), 2);
        assert!(
            summary
                .failed
                .iter()
                .all(|f| f.reason.contains("550 relay refused")),
            "{summary:?}"
        );
        assert!(stub.sent.lock().unwrap().is_empty());
        let manifest = df_reports::read_outbox_manifest(&dir).unwrap();
        assert!(manifest.iter().all(|d| d.status == "failed"));
        assert!(
            manifest
                .iter()
                .all(|d| d.error.as_deref() == Some("SMTP send failed: 550 relay refused"))
        );
        // A retry with a working transport sends both failed entries.
        let retry = StubTransport::default();
        let summary = send_queued_mail(&dir, &retry).await.unwrap();
        assert_eq!(summary.sent, 2);
        assert!(summary.failed.is_empty());
        assert!(
            df_reports::read_outbox_manifest(&dir)
                .unwrap()
                .iter()
                .all(|d| d.status == "sent")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn send_queued_refuses_a_tampered_file() {
        let dir = temp_outbox();
        df_reports::deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard",
            chrono::Utc::now(),
            "kpi.pdf",
            b"%PDF-1.4 original",
        )
        .unwrap();
        // Tamper with the file after queueing: the manifest hash
        // no longer matches.
        std::fs::write(dir.join("kpi.pdf"), b"%PDF-1.4 tampered").unwrap();
        let stub = StubTransport::default();
        let summary = send_queued_mail(&dir, &stub).await.unwrap();
        assert_eq!(summary.sent, 0);
        assert_eq!(summary.failed.len(), 1);
        assert!(summary.failed[0].reason.contains("SHA-256 does not match"));
        assert!(stub.sent.lock().unwrap().is_empty());
        assert_eq!(
            df_reports::read_outbox_manifest(&dir).unwrap()[0].status,
            "failed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn send_queued_on_an_empty_outbox_sends_nothing() {
        let dir = temp_outbox();
        let stub = StubTransport::default();
        let summary = send_queued_mail(&dir, &stub).await.unwrap();
        assert_eq!(summary.total, 0);
        assert_eq!(summary.sent, 0);
        assert!(summary.failed.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
