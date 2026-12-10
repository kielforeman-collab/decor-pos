//! HQ HTTP server mode (`rp-server hq`).

use std::net::SocketAddr;
use std::time::Duration;

use rp_auth_http::HttpHardeningConfig;
use uuid::Uuid;

use crate::db::{migrate_and_report, require_db_url};

/// CLI hardening overrides shared by `rp-server hq` and `rp-server edge`.
#[derive(Debug, Clone, Default)]
pub(crate) struct HardeningFlags {
    pub(crate) cors_origins: Vec<String>,
    pub(crate) auth_rate_limit_max: Option<u32>,
    pub(crate) auth_rate_limit_window_secs: Option<u64>,
    pub(crate) trust_proxy_headers: bool,
}

impl HardeningFlags {
    pub(crate) fn into_config(self, mode: &str) -> HttpHardeningConfig {
        let mut cfg = HttpHardeningConfig::from_env();
        if !self.cors_origins.is_empty() {
            cfg.cors_origins = self.cors_origins;
        }
        if let Some(max) = self.auth_rate_limit_max {
            cfg.auth_rate_limit.max_requests = max;
        }
        if let Some(secs) = self.auth_rate_limit_window_secs
            && secs > 0
        {
            cfg.auth_rate_limit.window = Duration::from_secs(secs);
        }
        if self.trust_proxy_headers {
            cfg.auth_rate_limit.trust_proxy_headers = true;
        }
        if let Err(err) = cfg.validate() {
            eprintln!("rp-server {mode}: invalid HTTP hardening configuration: {err}");
            std::process::exit(2);
        }
        cfg
    }
}

/// `rp-server hq`: connect, migrate, then serve the `rp-api`
/// router (Phase 7 auth gate + F10 HTTP hardening included).
pub(crate) async fn run_hq(
    db_flag: Option<String>,
    listen: SocketAddr,
    org_id: Uuid,
    store_id: Option<Uuid>,
    hardening_flags: HardeningFlags,
) -> ! {
    let hardening = hardening_flags.into_config("hq");
    let db = require_db_url(db_flag, "hq");
    let (pool, report) = migrate_and_report(&db, "hq").await;
    println!(
        "rp-server hq: database {} — {} migration(s) applied in total ({} newly applied this start)",
        rp_db::redact_db_url(&db),
        report.applied.len(),
        report.newly_applied.len()
    );
    if !report.newly_applied.is_empty() {
        println!(
            "rp-server hq: newly applied migrations: {:?}",
            report.newly_applied
        );
    }
    let state = rp_api::ApiState {
        pool: Some(pool),
        org_id: Some(org_id),
        store_id,
        ..rp_api::ApiState::default()
    };
    let router = rp_api::create_router_with_hardening(state, hardening);
    let listener = match tokio::net::TcpListener::bind(listen).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("rp-server hq: cannot bind {listen}: {err}");
            std::process::exit(1);
        }
    };
    println!("rp-server hq listening on http://{listen} (org {org_id})");
    println!("First-run setup: http://{listen}/setup");
    println!("OpenAPI: http://{listen}/api-docs/openapi.json");
    if let Err(err) = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    {
        eprintln!("rp-server hq: serve failed: {err}");
        std::process::exit(1);
    }
    std::process::exit(0);
}
