//! Operational CLI subcommands: reports, scheduled jobs, monthly statements,
//! and accounting exports.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use chrono::{Datelike, NaiveDate};
use rp_jobs::{
    JobContext, JobDefinition, JobError, JobRunner, Schedule, register_mail_jobs,
    register_phase2_jobs, register_phase3_jobs, register_phase6_jobs,
};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::db::{open_pool, parse_date, store_currency};

pub(crate) async fn run_reports(
    db: String,
    org_id: Uuid,
    store_id: Uuid,
    kind: String,
    date: Option<String>,
    currency_flag: Option<String>,
) -> ! {
    let date = match parse_date(date) {
        Ok(date) => date,
        Err(err) => {
            eprintln!("rp-server reports: {err}");
            std::process::exit(2);
        }
    };
    let pool = open_pool(&db).await;
    let value = match kind.as_str() {
        "daily-usage" => {
            let currency = store_currency(&pool, store_id, currency_flag).await;
            match rp_reports::daily_usage_report(&pool, org_id, store_id, date, currency).await {
                Ok(report) => serde_json::to_value(report).expect("report serialises"),
                Err(err) => {
                    eprintln!("rp-server reports: {err}");
                    std::process::exit(1);
                }
            }
        }
        "low-stock" => {
            eprintln!(
                "rp-server reports: low-stock without product thresholds — products will be empty (no min-level table yet)"
            );
            match rp_reports::low_stock_report(&pool, store_id, date, &[]).await {
                Ok(report) => serde_json::to_value(report).expect("report serialises"),
                Err(err) => {
                    eprintln!("rp-server reports: {err}");
                    std::process::exit(1);
                }
            }
        }
        "kpi" => {
            let currency = store_currency(&pool, store_id, currency_flag).await;
            match rp_reports::kpi_dashboard(&pool, org_id, store_id, date, date, date, currency)
                .await
            {
                Ok(report) => serde_json::to_value(report).expect("report serialises"),
                Err(err) => {
                    eprintln!("rp-server reports: {err}");
                    std::process::exit(1);
                }
            }
        }
        "eco" => {
            let currency = store_currency(&pool, store_id, currency_flag).await;
            let month_start =
                chrono::NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap();
            match rp_reports::eco_remittance_report(&pool, org_id, month_start, date, currency)
                .await
            {
                Ok(report) => serde_json::to_value(report).expect("report serialises"),
                Err(err) => {
                    eprintln!("rp-server reports: {err}");
                    std::process::exit(1);
                }
            }
        }
        other => {
            eprintln!(
                "rp-server reports: unknown --kind {other:?} (daily-usage | low-stock | kpi | eco)"
            );
            std::process::exit(2);
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&value).expect("report serialises")
    );
    std::process::exit(0);
}

/// Arguments for `jobs run` (a struct so `run_jobs` stays under
/// clippy's argument limit).
pub(crate) struct JobsRunArgs {
    pub(crate) db: String,
    pub(crate) org_id: Uuid,
    pub(crate) store_id: Uuid,
    pub(crate) job: Option<String>,
    pub(crate) date: Option<String>,
    pub(crate) currency_flag: Option<String>,
    pub(crate) typst_bin: Option<PathBuf>,
    pub(crate) finance_rate: Option<String>,
    pub(crate) email_outbox: Option<PathBuf>,
    pub(crate) email_recipients: Vec<String>,
}

/// Daily local SQLite backup (post-v1.2.9 roadmap item 5): runs at
/// 03:00 UTC via `rp-server jobs run` and writes a verified copy of
/// the edge database into `<db dir>/backups/`, pruned to the newest
/// 14. Restores are staged from the Admin screen and applied on the
/// next `rp-server edge` restart — never live.
fn register_daily_sqlite_backup_job(runner: &JobRunner) {
    runner.register(
        JobDefinition {
            name: rp_edge::backup::BACKUP_JOB_NAME,
            description: "Daily local SQLite backup (Admin restores from the Admin screen)",
            schedule: Schedule::Daily { hour: 3, minute: 0 },
        },
        Arc::new(|ctx: &JobContext| {
            Box::pin(async move {
                let info = rp_edge::backup::run_scheduled_backup(&ctx.pool, None)
                    .await
                    .map_err(|e| JobError::Failed(e.to_string()))?;
                // Off-machine replication runs inside create_backup
                // (post-v1.3.0, roadmap item 4); surface its outcome
                // in the run message so a cron log shows whether the
                // copy left the machine. A missing status file just
                // means replication is not configured.
                let mut message = format!("backed up to {}", info.file_name);
                if let Ok(Some(db_path)) = rp_edge::backup::sqlite_db_path(&ctx.pool).await {
                    let dir = rp_edge::backup::backups_dir_for_db(&db_path);
                    if let Some(summary) = rp_edge::backup_replica::replica_summary(&dir) {
                        message.push_str(&format!("; {summary}"));
                    }
                }
                Ok((message, serde_json::to_value(info).unwrap()))
            })
        }),
    );
}

pub(crate) async fn run_jobs(args: JobsRunArgs) -> ! {
    let JobsRunArgs {
        db,
        org_id,
        store_id,
        job,
        date,
        currency_flag,
        typst_bin,
        finance_rate,
        email_outbox,
        email_recipients,
    } = args;
    let report_date = match parse_date(date) {
        Ok(date) => date,
        Err(err) => {
            eprintln!("rp-server jobs run: {err}");
            std::process::exit(2);
        }
    };
    let finance_rate = match finance_rate {
        Some(text) => match Decimal::from_str(&text) {
            Ok(rate) => rate,
            Err(_) => {
                eprintln!(
                    "rp-server jobs run: --finance-rate must be a decimal percent, got {text:?}"
                );
                std::process::exit(2);
            }
        },
        None => Decimal::from_str("1.5").unwrap(),
    };
    let pool = open_pool(&db).await;
    let currency = store_currency(&pool, store_id, currency_flag).await;
    let mut ctx = JobContext::new(pool, org_id, store_id, currency);
    ctx.report_date = Some(report_date);
    ctx.typst_bin = typst_bin;
    ctx.finance_charge_rate_pct = finance_rate;
    ctx.email_outbox_dir = email_outbox;
    ctx.email_recipients = email_recipients;
    ctx.smtp_config = match rp_mail::SmtpConfig::from_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("rp-server jobs run: {err}");
            std::process::exit(2);
        }
    };
    let runner = JobRunner::new();
    register_phase2_jobs(&runner);
    register_phase3_jobs(&runner);
    register_phase6_jobs(&runner);
    register_mail_jobs(&runner);
    register_daily_sqlite_backup_job(&runner);
    let runs = match job.as_deref() {
        Some(name) => match runner.run_now(&ctx, name).await {
            Ok(run) => vec![run],
            Err(err) => {
                eprintln!("rp-server jobs run: {err}");
                std::process::exit(2);
            }
        },
        None => runner.run_all(&ctx).await,
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&runs).expect("runs serialise")
    );
    if runs.iter().any(|run| !run.success) {
        std::process::exit(1);
    }
    std::process::exit(0);
}

pub(crate) fn default_period() -> String {
    let today = chrono::Utc::now().date_naive();
    let (year, month) = if today.month() == 1 {
        (today.year() - 1, 12)
    } else {
        (today.year(), today.month() - 1)
    };
    format!("{year:04}-{month:02}")
}

pub(crate) async fn run_statements(
    db: String,
    org_id: Uuid,
    store_id: Uuid,
    period: Option<String>,
    out: Option<PathBuf>,
    typst_bin: Option<PathBuf>,
) -> ! {
    let period = period.unwrap_or_else(default_period);
    if NaiveDate::parse_from_str(&format!("{period}-01"), "%Y-%m-%d").is_err() {
        eprintln!("rp-server statements run: --period must be YYYY-MM, got {period:?}");
        std::process::exit(2);
    }
    let pool = open_pool(&db).await;
    let currency = store_currency(&pool, store_id, None).await;
    let (org_name, store_name) = match (
        rp_db::get_organization(&pool, org_id).await,
        rp_db::get_store(&pool, store_id).await,
    ) {
        (Ok(org), Ok(store)) => (org.name, store.name),
        (Err(err), _) | (_, Err(err)) => {
            eprintln!("rp-server statements run: cannot read org/store: {err}");
            std::process::exit(1);
        }
    };
    let statements =
        match rp_reports::build_statements(&pool, org_id, store_id, &period, currency).await {
            Ok(statements) => statements,
            Err(err) => {
                eprintln!("rp-server statements run: {err}");
                std::process::exit(1);
            }
        };
    let out_dir = out.unwrap_or_else(|| PathBuf::from(format!("statements-{period}")));
    if let Err(err) = std::fs::create_dir_all(&out_dir) {
        eprintln!(
            "rp-server statements run: cannot create {}: {err}",
            out_dir.display()
        );
        std::process::exit(1);
    }
    let mut summaries = Vec::new();
    let mut failed = false;
    for statement in &statements {
        // Freeze the statement row first (idempotent on re-run),
        // then render the PDF and record its hash on the row.
        let row_id = match rp_reports::persist_statement(&pool, statement).await {
            Ok(id) => id,
            Err(err) => {
                eprintln!(
                    "rp-server statements run: cannot persist statement {}: {err}",
                    statement.account_number
                );
                failed = true;
                continue;
            }
        };
        let customer = match rp_db::get_customer(&pool, statement.customer_id).await {
            Ok(customer) => customer,
            Err(err) => {
                eprintln!(
                    "rp-server statements run: cannot read customer {}: {err}",
                    statement.customer_id
                );
                failed = true;
                continue;
            }
        };
        let header =
            rp_reports::header_for(&customer, &org_name, &store_name, statement.period_end);
        let file_name = format!("{}-{}.pdf", statement.account_number, period);
        let path = out_dir.join(&file_name);
        match rp_reports::render_statement_pdf(statement, &header, typst_bin.as_deref()) {
            Ok(pdf) => {
                let sha256 = rp_reports::statement_pdf_sha256(&pdf);
                if let Err(err) = std::fs::write(&path, &pdf) {
                    eprintln!(
                        "rp-server statements run: cannot write {}: {err}",
                        path.display()
                    );
                    failed = true;
                    continue;
                }
                if let Err(err) = rp_db::set_statement_pdf_sha256(&pool, row_id, &sha256).await {
                    eprintln!(
                        "rp-server statements run: cannot record PDF hash for {}: {err}",
                        statement.account_number
                    );
                    failed = true;
                    continue;
                }
                summaries.push(serde_json::json!({
                    "account_number": statement.account_number,
                    "customer_name": header.customer_name,
                    "closing_balance": statement.closing_balance.amount().to_string(),
                    "statement_row_id": row_id,
                    "pdf_path": path.to_string_lossy(),
                    "pdf_bytes": pdf.len(),
                    "pdf_sha256": sha256,
                }));
            }
            Err(err) => {
                eprintln!(
                    "rp-server statements run: statement {} failed to render: {err}",
                    statement.account_number
                );
                failed = true;
            }
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "period": period,
            "statements": summaries,
        }))
        .expect("summaries serialise")
    );
    std::process::exit(i32::from(failed));
}

/// Arguments for `accounting export` (a struct so
/// `run_accounting_export` stays under clippy's argument limit).
pub(crate) struct AccountingExportArgs {
    pub(crate) db: String,
    pub(crate) org_id: Uuid,
    pub(crate) store_id: Uuid,
    pub(crate) kind: String,
    pub(crate) ledger: String,
    pub(crate) journal: Option<String>,
    pub(crate) start: Option<String>,
    pub(crate) end: Option<String>,
    pub(crate) out: PathBuf,
}

pub(crate) async fn run_accounting_export(args: AccountingExportArgs) -> ! {
    let AccountingExportArgs {
        db,
        org_id,
        store_id,
        kind,
        ledger,
        journal,
        start,
        end,
        out,
    } = args;
    let _ = org_id;
    let pool = open_pool(&db).await;
    // Journal exports (post-v1.3.0 roadmap item 2) render through
    // rp-accounting's journal builder instead of the ledger
    // plugins.
    if ledger == "journal" {
        run_journal_export(pool, store_id, kind, journal, start, end, out).await;
    }
    let summary = match (kind.as_str(), ledger.as_str()) {
        ("csv", "ar") => match rp_accounting::load_ar_entries_for_store(&pool, store_id).await {
            Ok(entries) => {
                let plugin = rp_accounting::CsvAccountingPlugin;
                match rp_accounting::AccountingPlugin::export_ar_ledger(&plugin, &entries, &out) {
                    Ok(summary) => summary,
                    Err(err) => {
                        eprintln!("rp-server accounting export: {err}");
                        std::process::exit(1);
                    }
                }
            }
            Err(err) => {
                eprintln!("rp-server accounting export: {err}");
                std::process::exit(1);
            }
        },
        ("csv", "inventory") => {
            match rp_accounting::load_inventory_entries_for_store(&pool, store_id).await {
                Ok(entries) => {
                    let plugin = rp_accounting::CsvAccountingPlugin;
                    match rp_accounting::AccountingPlugin::export_inventory_ledger(
                        &plugin, &entries, &out,
                    ) {
                        Ok(summary) => summary,
                        Err(err) => {
                            eprintln!("rp-server accounting export: {err}");
                            std::process::exit(1);
                        }
                    }
                }
                Err(err) => {
                    eprintln!("rp-server accounting export: {err}");
                    std::process::exit(1);
                }
            }
        }
        ("iif", "ar") => match rp_accounting::load_ar_entries_for_store(&pool, store_id).await {
            Ok(entries) => {
                let plugin = rp_accounting::IifAccountingPlugin::default();
                match rp_accounting::AccountingPlugin::export_ar_ledger(&plugin, &entries, &out) {
                    Ok(summary) => summary,
                    Err(err) => {
                        eprintln!("rp-server accounting export: {err}");
                        std::process::exit(1);
                    }
                }
            }
            Err(err) => {
                eprintln!("rp-server accounting export: {err}");
                std::process::exit(1);
            }
        },
        ("iif", "inventory") => {
            match rp_accounting::load_inventory_entries_for_store(&pool, store_id).await {
                Ok(entries) => {
                    let plugin = rp_accounting::IifAccountingPlugin::default();
                    match rp_accounting::AccountingPlugin::export_inventory_ledger(
                        &plugin, &entries, &out,
                    ) {
                        Ok(summary) => summary,
                        Err(err) => {
                            eprintln!("rp-server accounting export: {err}");
                            std::process::exit(1);
                        }
                    }
                }
                Err(err) => {
                    eprintln!("rp-server accounting export: {err}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!(
                "rp-server accounting export: unknown --kind {kind:?} / --ledger {ledger:?} (csv|iif, ar|inventory|journal)"
            );
            std::process::exit(2);
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "kind": kind,
            "ledger": ledger,
            "rows": summary.rows,
            "bytes": summary.bytes,
            "path": summary.path.to_string_lossy(),
        }))
        .expect("summary serialises")
    );
    std::process::exit(0);
}

/// `accounting export --ledger journal`: render one balanced
/// journal for `[start, end]` (defaults: current month to date)
/// and write it to `--out`. Never returns — prints the summary
/// JSON and exits.
async fn run_journal_export(
    pool: rp_db::AnyPool,
    store_id: Uuid,
    kind: String,
    journal: Option<String>,
    start: Option<String>,
    end: Option<String>,
    out: PathBuf,
) -> ! {
    let journal_name = journal.as_deref().unwrap_or("daily-sales");
    let journal = match rp_accounting::AccountingJournal::parse(journal_name) {
        Ok(journal) => journal,
        Err(err) => {
            eprintln!("rp-server accounting export: {err}");
            std::process::exit(2);
        }
    };
    let format = match rp_accounting::ExportFormat::parse(&kind) {
        Ok(format) => format,
        Err(err) => {
            eprintln!("rp-server accounting export: {err}");
            std::process::exit(2);
        }
    };
    let today = chrono::Utc::now().date_naive();
    let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    let start = match start {
        None => month_start,
        Some(text) => match NaiveDate::from_str(&text) {
            Ok(date) => date,
            Err(_) => {
                eprintln!("rp-server accounting export: --start must be YYYY-MM-DD, got {text:?}");
                std::process::exit(2);
            }
        },
    };
    let end = match end {
        None => today,
        Some(text) => match NaiveDate::from_str(&text) {
            Ok(date) => date,
            Err(_) => {
                eprintln!("rp-server accounting export: --end must be YYYY-MM-DD, got {text:?}");
                std::process::exit(2);
            }
        },
    };
    let store = match rp_db::get_store(&pool, store_id).await {
        Ok(store) => store,
        Err(err) => {
            eprintln!("rp-server accounting export: cannot read store: {err}");
            std::process::exit(1);
        }
    };
    match rp_accounting::export_journal(&pool, store_id, &store.code, journal, format, start, end)
        .await
    {
        Ok((file_name, body)) => {
            if let Err(err) = std::fs::write(&out, &body) {
                eprintln!(
                    "rp-server accounting export: cannot write {}: {err}",
                    out.display()
                );
                std::process::exit(1);
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "kind": kind,
                    "ledger": "journal",
                    "journal": journal.slug(),
                    "file_name": file_name,
                    "start": start.to_string(),
                    "end": end.to_string(),
                    "bytes": body.len(),
                    "path": out.to_string_lossy(),
                }))
                .expect("summary serialises")
            );
            std::process::exit(0);
        }
        Err(err) => {
            eprintln!("rp-server accounting export: {err}");
            std::process::exit(1);
        }
    }
}

/// `rp-server mail send-queued`: send the outbox's queued entries
/// over SMTP from `RP_SMTP_*`. Prints the send summary as JSON;
/// exits 1 when any delivery failed, 0 otherwise (including
/// unconfigured SMTP, which leaves the manifest queued).
pub(crate) async fn run_mail_send_queued(outbox: PathBuf, from: Option<String>) -> ! {
    let config = match rp_mail::SmtpConfig::from_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("rp-server mail send-queued: {err}");
            std::process::exit(2);
        }
    };
    let Some(mut config) = config else {
        let (total, skipped) = match rp_reports::read_outbox_manifest(&outbox) {
            Ok(deliveries) => {
                let total = deliveries.len();
                let skipped = deliveries.iter().filter(|d| d.status == "sent").count();
                (total, skipped)
            }
            Err(err) => {
                eprintln!("rp-server mail send-queued: {err}");
                std::process::exit(1);
            }
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "smtp_configured": false,
                "total": total,
                "sent": 0,
                "failed": [],
                "skipped": skipped,
                "note": "SMTP not configured (RP_SMTP_HOST unset); deliveries left queued",
            }))
            .expect("summary serialises")
        );
        std::process::exit(0);
    };
    if let Some(from) = from {
        config.from = from;
    }
    let transport = match rp_mail::LettreTransport::new(&config) {
        Ok(transport) => transport,
        Err(err) => {
            eprintln!("rp-server mail send-queued: {err}");
            std::process::exit(2);
        }
    };
    match rp_mail::send_queued_mail(&outbox, &transport).await {
        Ok(summary) => {
            let failed = !summary.failed.is_empty();
            println!(
                "{}",
                serde_json::to_string_pretty(&summary).expect("summary serialises")
            );
            std::process::exit(i32::from(failed));
        }
        Err(err) => {
            eprintln!("rp-server mail send-queued: {err}");
            std::process::exit(1);
        }
    }
}
