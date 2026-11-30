//! Env-configured replication end-to-end (post-v1.3.0, roadmap
//! item 4): partial S3 config is a recorded error, the
//! `create_backup` hook replicates to `DF_BACKUP_REPLICA_PATH` and
//! persists the status, and the on-demand HTTP replicate endpoint
//! reports per-target outcomes with Admin-only RBAC.
//!
//! Lives in its own test binary on purpose: it mutates process
//! environment variables, and tests in another binary cannot
//! observe them mid-flight.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use axum::Router;
use axum::http::{Method, StatusCode};
use df_auth_http::test_support::seed_test_users;
use df_db::models::Customer;
use df_domain::Currency;
use df_edge::backup::{backups_dir_for_db, create_backup, db_path_for_url};
use df_edge::backup_replica::{ReplicaConfig, read_replica_status};
use df_edge::{Edge, EdgeConfig};
use rust_decimal::Decimal;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("decor-pos-replica-env-{tag}-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn file_edge_config(dir: &Path, store_suffix: u128, org_suffix: u128) -> EdgeConfig {
    EdgeConfig {
        store_id: Uuid::from_u128(store_suffix),
        org_id: Uuid::from_u128(org_suffix),
        db_url: format!("sqlite:{}", dir.join("edge.db").to_string_lossy()),
        store_name: "Replica Env Test Store".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    }
}

fn customer(org_id: Uuid, account: &str, company: &str) -> Customer {
    Customer {
        id: Uuid::now_v7(),
        org_id,
        account_number: account.to_string(),
        customer_type: "contractor".to_string(),
        company_name: Some(company.to_string()),
        first_name: None,
        last_name: None,
        email: None,
        phone: None,
        price_level_id: None,
        salesperson_id: None,
        tax_exempt_cert: None,
        tax_exempt_expires: None,
        charge_enabled: true,
        credit_limit: dec("1000.0000"),
        payment_terms: "NET30".to_string(),
        terms_days: None,
        finance_rate_pct_monthly: None,
        credit_hold: false,
        require_po_number: false,
        require_job_name: false,
        portal_enabled: false,
        address_line1: None,
        address_line2: None,
        city: None,
        province: None,
        postal_code: None,
        notes: None,
    }
}

async fn http_req(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let body = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, value)
}

#[tokio::test]
async fn env_configured_replication_end_to_end() {
    // 1. A partial S3 config is a recorded error, not a silent skip.
    unsafe {
        std::env::set_var("DF_BACKUP_S3_ENDPOINT", "https://s3.example.invalid");
    }
    unsafe {
        std::env::set_var("DF_BACKUP_S3_BUCKET", "test-bucket");
    }
    let partial = ReplicaConfig::from_env();
    assert!(partial.s3.is_none());
    assert_eq!(partial.config_errors.len(), 1);
    assert!(
        partial.config_errors[0].contains("DF_BACKUP_S3_ACCESS_KEY"),
        "error should name the missing vars: {:?}",
        partial.config_errors
    );
    unsafe {
        std::env::remove_var("DF_BACKUP_S3_ENDPOINT");
        std::env::remove_var("DF_BACKUP_S3_BUCKET");
    }

    // 2. The create_backup hook replicates to the configured path
    // target and persists the status file — and the backup itself
    // still succeeds even though replication is configured.
    let dir = temp_dir("hook");
    let replica_dir = dir.join("replica-share");
    unsafe {
        std::env::set_var(
            "DF_BACKUP_REPLICA_PATH",
            replica_dir.to_string_lossy().to_string(),
        );
    }
    let config = file_edge_config(&dir, 0x8500, 0x8600);
    let org_id = config.org_id;
    let db_path = db_path_for_url(&config.db_url).unwrap();
    let edge = Edge::open(config).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    df_db::insert_customer(edge.pool(), &customer(org_id, "C-100", "Hook Co"))
        .await
        .unwrap();
    let backups_dir = backups_dir_for_db(&db_path);
    let info = create_backup(edge.pool(), &db_path, &backups_dir)
        .await
        .unwrap();
    assert!(replica_dir.join(&info.file_name).is_file());
    let status = read_replica_status(&backups_dir).expect("status written by hook");
    assert_eq!(status.file_name.as_deref(), Some(info.file_name.as_str()));
    assert!(status.last_success_at.is_some());
    assert_eq!(status.targets.len(), 1);
    assert!(status.targets[0].ok);
    assert!(status.targets[0].target.starts_with("path:"));

    // 3. The on-demand HTTP endpoint re-replicates the newest
    // backup and reports per-target outcomes (Admin only).
    let users = seed_test_users(edge.pool(), org_id).await;
    let app = df_edge::http::router(edge);
    let (status_code, body) = http_req(
        &app,
        Method::POST,
        &format!("/admin/backups/{}/replicate", info.file_name),
        Some(&users.admin.token),
        None,
    )
    .await;
    assert_eq!(status_code, StatusCode::OK, "replicate endpoint: {body}");
    assert_eq!(body["replicated_any"], true);
    assert_eq!(body["file_name"], info.file_name);
    assert_eq!(body["targets"][0]["ok"], true);

    // Cashier may not replicate; anon may not either.
    let (status_code, _) = http_req(
        &app,
        Method::POST,
        &format!("/admin/backups/{}/replicate", info.file_name),
        Some(&users.cashier.token),
        None,
    )
    .await;
    assert_eq!(status_code, StatusCode::FORBIDDEN);
    let (status_code, _) = http_req(
        &app,
        Method::POST,
        &format!("/admin/backups/{}/replicate", info.file_name),
        None,
        None,
    )
    .await;
    assert_eq!(status_code, StatusCode::UNAUTHORIZED);

    // Unknown names are 404, non-backup names are 400.
    let (status_code, _) = http_req(
        &app,
        Method::POST,
        "/admin/backups/decor-pos-backup-19990101T000000Z.db/replicate",
        Some(&users.admin.token),
        None,
    )
    .await;
    assert_eq!(status_code, StatusCode::NOT_FOUND);
    let (status_code, _) = http_req(
        &app,
        Method::POST,
        "/admin/backups/edge.db/replicate",
        Some(&users.admin.token),
        None,
    )
    .await;
    assert_eq!(status_code, StatusCode::BAD_REQUEST);

    unsafe {
        std::env::remove_var("DF_BACKUP_REPLICA_PATH");
    }
}
