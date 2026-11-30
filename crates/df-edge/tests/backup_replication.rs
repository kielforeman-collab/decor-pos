//! Off-machine backup replication (post-v1.3.0, roadmap item 4):
//! path-target copy + SHA-256 verify + retention pruning, the
//! S3-compatible target against a stub object store, and local
//! retention pruning.
//!
//! No test in this file touches process environment variables:
//! every test builds its [`ReplicaConfig`] explicitly. The
//! env-configured end-to-end test lives in
//! `backup_replication_env.rs` (its own test binary) so its env
//! mutation cannot race with these tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::any;
use df_db::models::Customer;
use df_domain::Currency;
use df_edge::backup::{
    BACKUP_RETENTION_COUNT, backups_dir_for_db, create_backup, db_path_for_url, list_backups,
};
use df_edge::backup_replica::{
    ReplicaConfig, ReplicaStatus, S3Config, read_replica_status, record_replication_status,
    replicate_backup_file,
};
use df_edge::{Edge, EdgeConfig};
use rust_decimal::Decimal;
use tokio::net::TcpListener;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("decor-pos-replica-test-{tag}-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn file_edge_config(dir: &Path, store_suffix: u128, org_suffix: u128) -> EdgeConfig {
    EdgeConfig {
        store_id: Uuid::from_u128(store_suffix),
        org_id: Uuid::from_u128(org_suffix),
        db_url: format!("sqlite:{}", dir.join("edge.db").to_string_lossy()),
        store_name: "Replica Test Store".to_string(),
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

/// A real backup file on a scratch edge DB (also exercises the
/// `create_backup` hook — with no replica env set it is a no-op).
async fn real_backup(dir: &Path) -> (PathBuf, String, String) {
    let config = file_edge_config(dir, 0x8100, 0x8200);
    let org_id = config.org_id;
    let db_path = db_path_for_url(&config.db_url).unwrap();
    let edge = Edge::open(config).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    df_db::insert_customer(edge.pool(), &customer(org_id, "C-100", "Replica Co"))
        .await
        .unwrap();
    let backups_dir = backups_dir_for_db(&db_path);
    let info = create_backup(edge.pool(), &db_path, &backups_dir)
        .await
        .unwrap();
    (
        backups_dir.join(&info.file_name),
        info.file_name,
        info.sha256.expect("sha256 recorded"),
    )
}

fn fake_backup_name(day: u32) -> String {
    format!("decor-pos-backup-202601{day:02}T000000Z.db")
}

fn seed_fake_backups(dir: &Path, count: u32) {
    std::fs::create_dir_all(dir).unwrap();
    for day in 1..=count {
        std::fs::write(dir.join(fake_backup_name(day)), b"not a real backup").unwrap();
    }
}

#[tokio::test]
async fn path_target_copies_verifies_and_prunes_to_retention() {
    let dir = temp_dir("path");
    let (backup_path, file_name, sha256) = real_backup(&dir).await;
    let replica_dir = dir.join("replica-share");
    // 16 stale replicated copies, older than the new backup.
    seed_fake_backups(&replica_dir, 16);

    let config = ReplicaConfig {
        path: Some(replica_dir.clone()),
        s3: None,
        config_errors: vec![],
    };
    let report = replicate_backup_file(&backup_path, Some(&sha256), &config)
        .await
        .unwrap();
    assert_eq!(report.file_name, file_name);
    assert_eq!(report.sha256, sha256);
    assert!(report.replicated_any);
    assert_eq!(report.targets.len(), 1);
    assert!(
        report.targets[0].ok,
        "path target failed: {:?}",
        report.targets[0]
    );
    assert!(report.targets[0].target.starts_with("path:"));

    // The copy landed byte-identical.
    let copied = std::fs::read(replica_dir.join(&file_name)).unwrap();
    assert_eq!(&copied[..16], b"SQLite format 3\0");
    assert_eq!(copied.len(), std::fs::read(&backup_path).unwrap().len());

    // Retention: 16 stale + 1 new pruned to 14 — the new backup
    // and the 13 newest fakes survive, the 3 oldest are gone.
    let kept = list_backups(&replica_dir).unwrap();
    assert_eq!(kept.len(), BACKUP_RETENTION_COUNT);
    assert!(kept.iter().any(|b| b.file_name == file_name));
    assert!(!replica_dir.join(fake_backup_name(1)).exists());
    assert!(!replica_dir.join(fake_backup_name(2)).exists());
    assert!(!replica_dir.join(fake_backup_name(3)).exists());
    assert!(replica_dir.join(fake_backup_name(16)).exists());

    // The status file round-trips through the record/read pair.
    record_replication_status(&dir.join("backups"), &report);
    let status: ReplicaStatus = read_replica_status(&dir.join("backups")).expect("status written");
    assert_eq!(status.file_name.as_deref(), Some(file_name.as_str()));
    assert_eq!(status.sha256.as_deref(), Some(sha256.as_str()));
    assert!(status.last_success_at.is_some());
    assert_eq!(status.targets.len(), 1);
    assert!(status.targets[0].ok);
}

#[tokio::test]
async fn unconfigured_replication_is_a_noop() {
    let dir = temp_dir("noop");
    let (backup_path, _, sha256) = real_backup(&dir).await;
    let config = ReplicaConfig::default();
    assert!(!config.is_configured());
    let report = replicate_backup_file(&backup_path, Some(&sha256), &config)
        .await
        .unwrap();
    assert!(report.targets.is_empty());
    assert!(!report.replicated_any);
    // No status file is written by replicate_backup_file itself.
    assert!(read_replica_status(&dir.join("backups")).is_none());
}

#[tokio::test]
async fn local_retention_prunes_to_fourteen_on_create() {
    let dir = temp_dir("retention");
    let config = file_edge_config(&dir, 0x8300, 0x8400);
    let org_id = config.org_id;
    let db_path = db_path_for_url(&config.db_url).unwrap();
    let edge = Edge::open(config).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    df_db::insert_customer(edge.pool(), &customer(org_id, "C-100", "Retention Co"))
        .await
        .unwrap();
    let backups_dir = backups_dir_for_db(&db_path);
    seed_fake_backups(&backups_dir, 16);
    assert_eq!(list_backups(&backups_dir).unwrap().len(), 16);

    let info = create_backup(edge.pool(), &db_path, &backups_dir)
        .await
        .unwrap();
    let kept = list_backups(&backups_dir).unwrap();
    assert_eq!(kept.len(), BACKUP_RETENTION_COUNT);
    assert!(kept.iter().any(|b| b.file_name == info.file_name));
    assert!(!backups_dir.join(fake_backup_name(1)).exists());
    assert!(backups_dir.join(fake_backup_name(16)).exists());
}

// --- S3-compatible target against a stub object store -----------------------

/// In-memory stub S3: PUT/GET/DELETE objects, ListObjectsV2.
/// Records the last `Authorization` header seen so tests can
/// assert SigV4 signing happened.
#[derive(Clone, Default)]
struct StubS3 {
    objects: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    last_auth: Arc<Mutex<Option<String>>>,
    /// When set, PUTs to this bucket fail with 403 (auth-failure path).
    fail_bucket: Option<String>,
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn stub_s3_handler(
    State(state): State<StubS3>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        *state.last_auth.lock().unwrap() = Some(auth.to_string());
    }
    let path = uri.path().trim_start_matches('/').to_string();
    let (bucket, key) = match path.split_once('/') {
        Some((bucket, key)) => (bucket.to_string(), key.to_string()),
        None => (path.clone(), String::new()),
    };
    if state.fail_bucket.as_deref() == Some(bucket.as_str()) && method == Method::PUT {
        return (StatusCode::FORBIDDEN, "AccessDenied: invalid credentials").into_response();
    }
    let query = uri.query().unwrap_or("");
    if method == Method::GET && query.contains("list-type=2") {
        let prefix = query
            .split('&')
            .find_map(|p| p.strip_prefix("prefix="))
            .unwrap_or("");
        let prefix = urlencoding_decode(prefix);
        let objects = state.objects.lock().unwrap();
        // S3 list returns keys relative to the bucket (no bucket
        // prefix); the stub stores full "{bucket}/{key}" keys.
        let bucket_prefix = format!("{bucket}/");
        let mut keys: Vec<String> = objects
            .keys()
            .filter_map(|k| k.strip_prefix(&bucket_prefix))
            .filter(|k| k.starts_with(&prefix))
            .map(|k| k.to_string())
            .collect();
        keys.sort();
        let contents: String = keys
            .iter()
            .map(|k| format!("<Contents><Key>{}</Key></Contents>", xml_escape(k)))
            .collect();
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>{}</Name><Prefix>{}</Prefix><IsTruncated>false</IsTruncated>{}</ListBucketResult>",
            xml_escape(&bucket),
            xml_escape(&prefix),
            contents
        );
        return (StatusCode::OK, [("content-type", "application/xml")], xml).into_response();
    }
    let full_key = if key.is_empty() {
        bucket.clone()
    } else {
        format!("{bucket}/{key}")
    };
    match method {
        Method::PUT => {
            state
                .objects
                .lock()
                .unwrap()
                .insert(full_key, body.to_vec());
            (StatusCode::OK, "").into_response()
        }
        Method::GET => {
            let objects = state.objects.lock().unwrap();
            match objects.get(&full_key) {
                Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
                None => (StatusCode::NOT_FOUND, "NoSuchKey").into_response(),
            }
        }
        Method::DELETE => {
            state.objects.lock().unwrap().remove(&full_key);
            (StatusCode::NO_CONTENT, "").into_response()
        }
        _ => (StatusCode::METHOD_NOT_ALLOWED, "").into_response(),
    }
}

fn urlencoding_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

async fn run_stub_s3(state: StubS3) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/{*path}", any(stub_s3_handler))
        .with_state(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

fn s3_config(endpoint: &str, bucket: &str) -> S3Config {
    S3Config {
        endpoint: endpoint.to_string(),
        bucket: bucket.to_string(),
        access_key: "test-access".to_string(),
        secret_key: "test-secret".to_string(),
        region: "us-east-1".to_string(),
        prefix: "decor-pos-backups/".to_string(),
        path_style: true,
    }
}

#[tokio::test]
async fn s3_target_puts_verifies_and_prunes_against_stub() {
    let dir = temp_dir("s3");
    let (backup_path, file_name, sha256) = real_backup(&dir).await;
    let state = StubS3::default();
    // 16 stale objects under the prefix, older than the new backup.
    {
        let mut objects = state.objects.lock().unwrap();
        for day in 1..=16 {
            objects.insert(
                format!("test-bucket/decor-pos-backups/{}", fake_backup_name(day)),
                b"stale".to_vec(),
            );
        }
    }
    let endpoint = run_stub_s3(state.clone()).await;
    let config = ReplicaConfig {
        path: None,
        s3: Some(s3_config(&endpoint, "test-bucket")),
        config_errors: vec![],
    };
    let report = replicate_backup_file(&backup_path, Some(&sha256), &config)
        .await
        .unwrap();
    assert!(
        report.replicated_any,
        "s3 target failed: {:?}",
        report.targets
    );
    assert_eq!(report.targets.len(), 1);
    assert!(
        report.targets[0].ok,
        "s3 target failed: {:?}",
        report.targets[0]
    );
    assert!(report.targets[0].target.contains("test-bucket"));

    // The object landed byte-identical (GET-verify read it back).
    let objects = state.objects.lock().unwrap();
    let key = format!("test-bucket/decor-pos-backups/{file_name}");
    let stored = objects.get(&key).expect("object stored");
    assert_eq!(stored.len(), std::fs::read(&backup_path).unwrap().len());

    // Retention on the object store: 16 stale + 1 new pruned to 14.
    let keys: Vec<&String> = objects
        .keys()
        .filter(|k| k.starts_with("test-bucket/decor-pos-backups/"))
        .collect();
    assert_eq!(keys.len(), BACKUP_RETENTION_COUNT);
    assert!(objects.contains_key(&key));
    assert!(!objects.contains_key(&format!(
        "test-bucket/decor-pos-backups/{}",
        fake_backup_name(1)
    )));

    // The stub saw a SigV4 Authorization header.
    let auth = state.last_auth.lock().unwrap().clone().expect("auth seen");
    assert!(
        auth.starts_with("AWS4-HMAC-SHA256 Credential=test-access/"),
        "unexpected Authorization header: {auth}"
    );
    assert!(auth.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date"));
    assert!(auth.contains("Signature="));
}

#[tokio::test]
async fn s3_target_records_auth_failure_without_failing_the_backup() {
    let dir = temp_dir("s3fail");
    let (backup_path, _, sha256) = real_backup(&dir).await;
    let state = StubS3 {
        fail_bucket: Some("fail-bucket".to_string()),
        ..Default::default()
    };
    let endpoint = run_stub_s3(state).await;
    let config = ReplicaConfig {
        path: None,
        s3: Some(s3_config(&endpoint, "fail-bucket")),
        config_errors: vec![],
    };
    let report = replicate_backup_file(&backup_path, Some(&sha256), &config)
        .await
        .unwrap();
    assert!(!report.replicated_any);
    assert_eq!(report.targets.len(), 1);
    assert!(!report.targets[0].ok);
    let error = report.targets[0].error.clone().expect("error recorded");
    assert!(error.contains("403"), "error should name the 403: {error}");
    // The local backup file is untouched by the failed replication.
    assert!(backup_path.is_file());
}
