//! The `send-queued-mail` job (post-v1.3.0 roadmap item 2).
//!
//! Runs daily at 07:30 UTC, after the 07:00
//! `scheduled-report-email` job has queued the day's reports:
//! it sends every `queued` (and retries every `failed`) entry in
//! the file-based email outbox through [`rp_mail`] when SMTP is
//! configured (`JobContext::smtp_config`, from the `RP_SMTP_*`
//! environment variables — see [`rp_mail::SmtpConfig`]).
//!
//! SMTP is opt-in: when no SMTP is configured the job still
//! **succeeds** and reports how many deliveries are left queued
//! — an unconfigured relay is the default state, not a broken
//! schedule, and the manifest stays the honest record (plus
//! `mailto:` still works). The job fails loudly only when there
//! is no outbox directory at all, or when any delivery failed in
//! this run (the manifest records the per-entry reason, and the
//! next run retries the failed entries).

use std::sync::Arc;

use serde_json::json;

use crate::runner::{JobContext, JobDefinition, JobError, JobRunner, Schedule};

/// Job name (stable — the `rp-server jobs run` CLI takes it).
pub const SEND_QUEUED_MAIL_JOB: &str = "send-queued-mail";

/// Register the `send-queued-mail` job on a runner.
pub fn register_mail_jobs(runner: &JobRunner) {
    runner.register(
        JobDefinition {
            name: SEND_QUEUED_MAIL_JOB,
            description: "Send queued mail: deliver every queued (and retry every failed) entry in the file-based email outbox over SMTP when RP_SMTP_* is configured; succeeds with a count left queued when it is not",
            schedule: Schedule::Daily { hour: 7, minute: 30 },
        },
        Arc::new(|ctx: &JobContext| {
            Box::pin(async move {
                let outbox_dir = ctx.email_outbox_dir.clone().ok_or_else(|| {
                    JobError::Failed(
                        "send-queued-mail: no email outbox configured \
                         (set JobContext::email_outbox_dir / rp-server jobs run --email-outbox)"
                            .to_string(),
                    )
                })?;
                let Some(config) = ctx.smtp_config.clone() else {
                    let queued = rp_reports::read_outbox_manifest(&outbox_dir)
                        .map_err(JobError::Report)?
                        .iter()
                        .filter(|d| d.status == "queued" || d.status == "failed")
                        .count();
                    return Ok((
                        format!(
                            "send-queued-mail: SMTP not configured (RP_SMTP_HOST unset); {queued} deliverable(s) left queued in {}",
                            outbox_dir.display()
                        ),
                        json!({ "smtp_configured": false, "queued": queued }),
                    ));
                };
                let transport = rp_mail::LettreTransport::new(&config)
                    .map_err(|err| JobError::Failed(err.to_string()))?;
                let summary = rp_mail::send_queued_mail(&outbox_dir, &transport)
                    .await
                    .map_err(|err| JobError::Failed(err.to_string()))?;
                let output = serde_json::to_value(&summary)
                    .expect("send summary serialises");
                if summary.failed.is_empty() {
                    Ok((
                        format!(
                            "send-queued-mail: sent {} of {} deliverable(s) from {} ({} already sent, skipped)",
                            summary.sent,
                            summary.total,
                            outbox_dir.display(),
                            summary.skipped
                        ),
                        output,
                    ))
                } else {
                    Err(JobError::Failed(format!(
                        "send-queued-mail: {} of {} deliverable(s) failed: {}",
                        summary.failed.len(),
                        summary.total,
                        summary
                            .failed
                            .iter()
                            .map(|f| format!("{} ({})", f.file_name, f.reason))
                            .collect::<Vec<_>>()
                            .join("; ")
                    )))
                }
            })
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use rp_db::models::{Organization, Store};

    async fn test_pool() -> rp_db::AnyPool {
        let pool = rp_db::connect("sqlite::memory:").await.unwrap();
        rp_db::migrate(&pool, rp_db::Dialect::Sqlite).await.unwrap();
        pool
    }

    async fn test_ctx(pool: rp_db::AnyPool, outbox_dir: Option<std::path::PathBuf>) -> JobContext {
        let org_id = uuid::Uuid::from_u128(0x2000);
        let store_id = uuid::Uuid::from_u128(0x1000);
        rp_db::insert_organization(
            &pool,
            &Organization {
                id: org_id,
                name: "Test Paint Co".to_string(),
                default_currency: "USD".to_string(),
                enabled_modules: serde_json::json!({}),
                settings_json: serde_json::json!({}),
                created_at: Utc::now(),
            },
        )
        .await
        .unwrap();
        rp_db::insert_store(
            &pool,
            &Store {
                id: store_id,
                org_id,
                code: "MAIN".to_string(),
                name: "Main Store".to_string(),
                country_code: "US".to_string(),
                region_code: "CA".to_string(),
                postal_code: "90210".to_string(),
                currency: "USD".to_string(),
                tax_zone_id: uuid::Uuid::now_v7(),
                timezone: "America/Los_Angeles".to_string(),
                is_warehouse: false,
            },
        )
        .await
        .unwrap();
        let mut ctx = JobContext::new(pool, org_id, store_id, rp_domain::Currency::Usd);
        ctx.email_outbox_dir = outbox_dir;
        ctx
    }

    #[tokio::test]
    async fn send_queued_mail_job_succeeds_unconfigured_and_leaves_queue() {
        let pool = test_pool().await;
        let dir = std::env::temp_dir().join(format!("rp-mail-job-{}", uuid::Uuid::now_v7()));
        rp_reports::deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard",
            Utc::now(),
            "kpi.pdf",
            b"%PDF-1.4",
        )
        .unwrap();
        let ctx = test_ctx(pool, Some(dir.clone())).await;
        // No SMTP config: the job succeeds, nothing is sent.
        let runner = JobRunner::new();
        register_mail_jobs(&runner);
        let run = runner.run_now(&ctx, SEND_QUEUED_MAIL_JOB).await.unwrap();
        assert!(run.success, "{run:?}");
        assert!(run.summary.contains("SMTP not configured"));
        assert!(run.summary.contains("1 deliverable(s) left queued"));
        assert_eq!(run.output.unwrap()["queued"], 1);
        assert_eq!(
            rp_reports::read_outbox_manifest(&dir).unwrap()[0].status,
            "queued"
        );
        // And with no outbox at all the job fails loudly.
        let ctx = test_ctx(test_pool().await, None).await;
        let run = runner.run_now(&ctx, SEND_QUEUED_MAIL_JOB).await.unwrap();
        assert!(!run.success);
        assert!(run.error.as_deref().unwrap().contains("no email outbox"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn send_queued_mail_job_fails_when_the_server_is_unreachable() {
        let pool = test_pool().await;
        let dir = std::env::temp_dir().join(format!("rp-mail-job-{}", uuid::Uuid::now_v7()));
        rp_reports::deliver_to_outbox(
            &dir,
            "kpi-dashboard",
            "manager@example.com",
            "KPI dashboard",
            Utc::now(),
            "kpi.pdf",
            b"%PDF-1.4",
        )
        .unwrap();
        let mut ctx = test_ctx(pool, Some(dir.clone())).await;
        // SMTP configured, but port 1 on loopback refuses: the
        // real lettre transport fails, the manifest records it,
        // and the job fails so the run history shows it.
        ctx.smtp_config = Some(rp_mail::SmtpConfig {
            host: "127.0.0.1".to_string(),
            port: 1,
            username: None,
            password: None,
            tls: rp_mail::SmtpTls::Off,
            from: "pos@example.com".to_string(),
        });
        let runner = JobRunner::new();
        register_mail_jobs(&runner);
        let run = runner.run_now(&ctx, SEND_QUEUED_MAIL_JOB).await.unwrap();
        assert!(!run.success, "{run:?}");
        assert!(
            run.error
                .as_deref()
                .unwrap()
                .contains("1 of 1 deliverable(s) failed")
        );
        let manifest = rp_reports::read_outbox_manifest(&dir).unwrap();
        assert_eq!(manifest[0].status, "failed");
        assert!(
            manifest[0]
                .error
                .as_deref()
                .unwrap()
                .contains("SMTP send failed")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
