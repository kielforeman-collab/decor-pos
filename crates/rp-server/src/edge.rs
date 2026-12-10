//! Store edge daemon mode (`rp-server edge`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rp_domain::Currency;
use rp_edge::{Edge, EdgeConfig};
use rp_sync::MemoryHq;
use uuid::Uuid;

use crate::hq::HardeningFlags;

pub(crate) struct EdgeRunArgs {
    pub(crate) db: String,
    pub(crate) store_id: Uuid,
    pub(crate) listen: SocketAddr,
    pub(crate) org_id: Option<Uuid>,
    pub(crate) store_name: String,
    pub(crate) currency: String,
    pub(crate) country: Option<String>,
    pub(crate) region: Option<String>,
    pub(crate) email_outbox: Option<PathBuf>,
    pub(crate) hq_url: Option<String>,
    pub(crate) hq_token_env: String,
    pub(crate) sync_interval_secs: Option<u64>,
    pub(crate) hardening: HardeningFlags,
}

/// The `rp-server edge` daemon.
pub(crate) async fn run_edge(args: EdgeRunArgs) -> ! {
    let hardening = args.hardening.into_config("edge");
    let currency: Currency = match args.currency.parse() {
        Ok(currency) => currency,
        Err(err) => {
            eprintln!("rp-server edge: invalid --currency: {err}");
            std::process::exit(2);
        }
    };
    // Jurisdiction for the first-boot store seed. Only US/CA have
    // tax presets, so anything else is a startup error, not a
    // silent 0% tax. Empty/absent means "not configured": the seed
    // leaves the codes blank (and warns below).
    let country = match args.country.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(code) => match code.to_ascii_uppercase().as_str() {
            "US" | "CA" => Some(code.to_ascii_uppercase()),
            other => {
                eprintln!("rp-server edge: invalid --country {other:?}: expected US or CA");
                std::process::exit(2);
            }
        },
    };
    let region = args
        .region
        .as_deref()
        .map(str::trim)
        .filter(|region| !region.is_empty())
        .map(str::to_ascii_uppercase);
    let org_id = args.org_id.unwrap_or_else(Uuid::now_v7);
    let config = EdgeConfig {
        store_id: args.store_id,
        org_id,
        db_url: args.db,
        store_name: args.store_name,
        currency,
        surcharge_rules: EdgeConfig::default_surcharge_rules(currency),
    };
    // Staged backup restore (Admin screen): swap the file in before
    // any pool opens it. A corrupt staged file must not take the store
    // down — warn loudly, keep the live DB, leave the marker staged.
    if let Ok(db_path) = rp_edge::backup::db_path_for_url(&config.db_url) {
        match rp_edge::backup::apply_pending_restore(&db_path, org_id).await {
            Ok(Some(restored)) => println!(
                "rp-server edge: restored database from backup {restored} (restart applied)"
            ),
            Ok(None) => {}
            Err(err) => eprintln!(
                "rp-server edge: WARNING: staged restore failed ({err}) — starting with the live database"
            ),
        }
    }
    let edge = match Edge::open(config).await {
        Ok(edge) => edge,
        Err(err) => {
            eprintln!("rp-server edge: failed to open edge: {err}");
            std::process::exit(1);
        }
    };
    // First boot seeds the configured org + store rows (a no-op when
    // they already exist). Without this, a fresh database has an empty
    // `stores` table and store-validating flows — e.g. the GUI product
    // import — fail with "row not found".
    match edge
        .ensure_configured_store(country.as_deref(), region.as_deref())
        .await
    {
        Ok(true) => {
            println!(
                "rp-server edge: seeded store {} (org {org_id}) — first boot",
                args.store_id
            );
            if country.is_none() || region.is_none() {
                eprintln!(
                    "rp-server edge: WARNING: no --country/--region given, so the seeded store has blank jurisdiction and tax prices as 0 — pass --country CA --region BC (or set COUNTRY/REGION in .env) and re-seed, or fix the store row"
                );
            }
        }
        Ok(false) => {}
        Err(err) => {
            eprintln!("rp-server edge: failed to seed store: {err}");
            std::process::exit(1);
        }
    };
    // Terminal provider: explicit config only — the saved Admin
    // hardware settings win over `RP_TERMINAL_PROVIDER` (mock,
    // standalone, stripe_terminal, or moneris; unset means mock).
    // A stripe_terminal selection without credentials fails closed
    // and falls back to the mock provider with a loud warning —
    // card tenders then approve locally and NO live terminal is in
    // use. Never attempts a live call without credentials. The
    // saved receipt/ZPL printer targets are installed here too.
    let terminal_install = match edge.apply_hardware_settings().await {
        Ok(outcome) => outcome,
        Err(err) => {
            eprintln!("rp-server edge: failed to apply hardware settings: {err}");
            std::process::exit(1);
        }
    };
    if terminal_install.fell_back_to_mock {
        eprintln!("rp-server edge: WARNING: {}", terminal_install.note);
    } else {
        println!(
            "rp-server edge: payment provider: {}",
            terminal_install.terminal_provider
        );
    }
    if let Some(dir) = args.email_outbox {
        edge.set_email_outbox_dir(dir);
    }
    // POD photo storage (post-v1.3.0 roadmap item 5): the
    // directory the mobile PWA's delivery photos land in.
    // Unset means `./pod-photos` under the working directory.
    if let Some(dir) = std::env::var("RP_POD_PHOTO_DIR")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        edge.set_pod_photo_dir(PathBuf::from(dir));
    }

    // Remote HQ sync: prefer `--hq-url` / `RP_HQ_URL` + token from
    // `--hq-token-env` (default `RP_HQ_TOKEN` — accepts a long-lived
    // store-scoped `rss_` service token or staff `rsp_` session).
    // Falls back to in-process `MemoryHq` when no HQ URL is given.
    let hq_url = args
        .hq_url
        .or_else(|| std::env::var("RP_HQ_URL").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(url) = hq_url {
        let token = std::env::var(&args.hq_token_env)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let Some(token) = token else {
            eprintln!(
                "rp-server edge: HQ URL {url} configured, but env var {} is unset or empty — mint a store service token with `rp-server tokens create`",
                args.hq_token_env
            );
            std::process::exit(2);
        };
        edge.set_remote_hq(&url, token);
        let interval_secs = args
            .sync_interval_secs
            .or_else(|| {
                std::env::var("RP_SYNC_INTERVAL_SECS")
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok())
            })
            .unwrap_or(30);
        println!(
            "rp-server edge: remote HQ sync enabled -> {url} (interval: {}s)",
            interval_secs
        );
        if interval_secs > 0 {
            let sync_edge = edge.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
                // Skip the immediate startup tick so the HTTP server binds first.
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    match sync_edge.sync_now_with_configured_hq().await {
                        Ok(report)
                            if report.applied > 0
                                || report.conflicts > 0
                                || report.duplicates > 0 =>
                        {
                            println!(
                                "rp-server edge: synced batch (applied={}, duplicates={}, conflicts={})",
                                report.applied, report.duplicates, report.conflicts
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            eprintln!("rp-server edge: background HQ sync failed: {err}");
                        }
                    }
                }
            });
        }
    } else {
        // In-process in-memory HQ sink, so `/pos/sync/run` works out of
        // the box in the local dev path.
        edge.set_hq(Arc::new(MemoryHq::new()));
    }

    println!(
        "rp-server edge listening on http://{} (store {}, org {org_id})",
        args.listen, args.store_id
    );
    if let Err(err) = edge.serve_with_hardening(args.listen, hardening).await {
        eprintln!("rp-server edge: serve failed: {err}");
        std::process::exit(1);
    }
    std::process::exit(0);
}
