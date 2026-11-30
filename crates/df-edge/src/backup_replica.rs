//! Off-machine backup replication (post-v1.3.0, roadmap item 4).
//!
//! The daily `daily-sqlite-backup` job (and on-demand backups from
//! the Admin screen) write a verified copy of the edge database
//! into `<db dir>/backups/`. That copy is still on the same disk as
//! the live database — a dead disk, a stolen counter PC, or a shop
//! fire takes both. This module copies each finished backup to an
//! off-machine target, best-effort, **after** the local backup has
//! succeeded, so replication can never fail a local backup:
//!
//! * **Network share / mounted path** — `DF_BACKUP_REPLICA_PATH`
//!   (a directory: a mounted NAS share, a USB drive, any path the
//!   edge host can write). The backup file is copied there, the
//!   copy's SHA-256 is verified against the local backup, and
//!   replicated copies are pruned to the same
//!   [`crate::backup::BACKUP_RETENTION_COUNT`] as local ones.
//! * **S3-compatible object storage** — `DF_BACKUP_S3_ENDPOINT` +
//!   `DF_BACKUP_S3_BUCKET` + `DF_BACKUP_S3_ACCESS_KEY` +
//!   `DF_BACKUP_S3_SECRET_KEY` (optional `DF_BACKUP_S3_REGION`,
//!   default `us-east-1`; `DF_BACKUP_S3_PREFIX`, default
//!   `decor-pos-backups/`; `DF_BACKUP_S3_PATH_STYLE`, default
//!   `true`). Works against AWS S3, Cloudflare R2, Backblaze B2's
//!   S3-compatible API, and MinIO — anything speaking SigV4 PUT /
//!   GET / ListObjectsV2 / DELETE over HTTPS. The object is PUT,
//!   then GET back and SHA-256-verified; stale objects are pruned
//!   via ListObjectsV2 + DELETE to the same retention count. No
//!   account is created and no credentials are invented — all four
//!   values come from the environment, and a partial S3 config is
//!   a recorded error, not a silent skip.
//!
//! Both targets may be configured at once; each is attempted
//! independently and each outcome is recorded. Status is persisted
//! as `<backups dir>/replica-status.json` after every attempt
//! ([`read_replica_status`]) and surfaced in `GET /admin/backups`
//! and the Admin screen's Backups tab, so an operator can see the
//! last replicated file, the target(s), and the last error without
//! the command line. The scheduled job also appends the summary to
//! its run message (see `df-server` `ops.rs`).

use std::path::{Path, PathBuf};

use chrono::Utc;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::backup::{BACKUP_RETENTION_COUNT, BackupInfo, list_backups};

type HmacSha256 = Hmac<Sha256>;

/// File name of the persisted replication status, inside the
/// local backups directory.
pub const REPLICA_STATUS_FILE: &str = "replica-status.json";

/// Default S3 key prefix when `DF_BACKUP_S3_PREFIX` is unset.
pub const DEFAULT_S3_PREFIX: &str = "decor-pos-backups/";

/// Errors replication itself can return. Per-target failures are
/// recorded in the report/status instead — this is only for
/// problems that stop replication before any target runs (the
/// source file cannot be read, the status file cannot be
/// written, …).
#[derive(Debug, Error)]
pub enum ReplicaError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
}

/// S3-compatible target config (all values from the environment;
/// nothing here is ever a default credential). `Debug` is manual
/// and redacts `secret_key`.
#[derive(Clone)]
pub struct S3Config {
    /// Endpoint origin, e.g. `https://<account>.r2.cloudflarestorage.com`
    /// or `https://s3.us-west-2.amazonaws.com` or a MinIO
    /// `http://nas.local:9000`. No trailing slash.
    pub endpoint: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
    /// Key prefix for backup objects (always ends with `/` when
    /// non-empty). Defaults to [`DEFAULT_S3_PREFIX`].
    pub prefix: String,
    /// `true` (default): `{endpoint}/{bucket}/{key}` — what R2,
    /// B2, and MinIO expect. `false`: virtual-host style
    /// `{bucket}.{endpoint-host}/{key}`.
    pub path_style: bool,
}

impl std::fmt::Debug for S3Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Config")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("access_key", &self.access_key)
            .field("secret_key", &"<redacted>")
            .field("region", &self.region)
            .field("prefix", &self.prefix)
            .field("path_style", &self.path_style)
            .finish()
    }
}

impl S3Config {
    /// Human-readable target label — endpoint + bucket, never any
    /// credential.
    pub fn describe(&self) -> String {
        format!("s3://{}/{} ({})", self.bucket, self.prefix, self.endpoint)
    }

    /// Object key for a backup file name.
    pub fn key_for(&self, file_name: &str) -> String {
        format!("{}{file_name}", self.prefix)
    }
}

/// Where finished backups are replicated to. Read from the
/// environment by [`ReplicaConfig::from_env`]; tests build it
/// directly so no test has to mutate process env.
#[derive(Debug, Clone, Default)]
pub struct ReplicaConfig {
    /// `DF_BACKUP_REPLICA_PATH` — a directory (network share /
    /// mounted path). `None` = no path target.
    pub path: Option<PathBuf>,
    /// S3-compatible target, or `None` when the `DF_BACKUP_S3_*`
    /// variables are unset.
    pub s3: Option<S3Config>,
    /// Problems found while reading the environment (e.g. a
    /// partial S3 config: endpoint set but no bucket). Recorded in
    /// the status file; replication of the healthy targets still
    /// runs.
    pub config_errors: Vec<String>,
}

impl ReplicaConfig {
    /// Read the replication config from the environment. Never
    /// fails: a partial S3 config lands in `config_errors` and the
    /// S3 target is left unset, so a typo cannot silently disable
    /// replication — the Admin screen shows the error.
    pub fn from_env() -> Self {
        let mut config = ReplicaConfig::default();
        if let Ok(path) = std::env::var("DF_BACKUP_REPLICA_PATH")
            && !path.trim().is_empty()
        {
            config.path = Some(PathBuf::from(path.trim()));
        }
        let endpoint = std::env::var("DF_BACKUP_S3_ENDPOINT")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let bucket = std::env::var("DF_BACKUP_S3_BUCKET")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let access_key = std::env::var("DF_BACKUP_S3_ACCESS_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let secret_key = std::env::var("DF_BACKUP_S3_SECRET_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty());
        match (endpoint, bucket, access_key, secret_key) {
            (Some(endpoint), Some(bucket), Some(access_key), Some(secret_key)) => {
                let region = std::env::var("DF_BACKUP_S3_REGION")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| "us-east-1".to_string());
                let prefix = std::env::var("DF_BACKUP_S3_PREFIX")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .map(|p| normalize_prefix(&p))
                    .unwrap_or_else(|| DEFAULT_S3_PREFIX.to_string());
                let path_style = std::env::var("DF_BACKUP_S3_PATH_STYLE")
                    .ok()
                    .map(|v| {
                        !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no")
                    })
                    .unwrap_or(true);
                config.s3 = Some(S3Config {
                    endpoint: endpoint.trim().trim_end_matches('/').to_string(),
                    bucket: bucket.trim().to_string(),
                    access_key: access_key.trim().to_string(),
                    secret_key: secret_key.trim().to_string(),
                    region: region.trim().to_string(),
                    prefix,
                    path_style,
                });
            }
            (None, None, None, None) => {}
            (endpoint, bucket, access_key, secret_key) => {
                let missing: Vec<&str> = [
                    ("DF_BACKUP_S3_ENDPOINT", endpoint.is_none()),
                    ("DF_BACKUP_S3_BUCKET", bucket.is_none()),
                    ("DF_BACKUP_S3_ACCESS_KEY", access_key.is_none()),
                    ("DF_BACKUP_S3_SECRET_KEY", secret_key.is_none()),
                ]
                .into_iter()
                .filter(|(_, missing)| *missing)
                .map(|(name, _)| name)
                .collect();
                config.config_errors.push(format!(
                    "partial S3 replication config — missing: {} (set all four of DF_BACKUP_S3_ENDPOINT / DF_BACKUP_S3_BUCKET / DF_BACKUP_S3_ACCESS_KEY / DF_BACKUP_S3_SECRET_KEY, or none)",
                    missing.join(", ")
                ));
            }
        }
        config
    }

    /// Any target configured (a config error alone does not count).
    pub fn is_configured(&self) -> bool {
        self.path.is_some() || self.s3.is_some()
    }

    /// Target labels for status display (no secrets).
    pub fn describe_targets(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(path) = &self.path {
            out.push(format!("path:{}", path.to_string_lossy()));
        }
        if let Some(s3) = &self.s3 {
            out.push(s3.describe());
        }
        out
    }
}

fn normalize_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.ends_with('/') {
        trimmed.to_string()
    } else {
        format!("{trimmed}/")
    }
}

/// Outcome for one replication target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetOutcome {
    /// Target label (path or `s3://bucket/prefix (endpoint)`).
    pub target: String,
    /// `true` when the copy/upload landed and verified.
    pub ok: bool,
    /// Failure reason when `ok` is false (or a note, e.g. the
    /// target was skipped because it is not configured — those
    /// are not recorded here, only attempted targets are).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The persisted replication status (`replica-status.json` in the
/// local backups directory), also embedded in `GET
/// /admin/backups`. `last_success_at` is the last attempt where
/// at least one target verified; per-target detail is in
/// `targets`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplicaStatus {
    pub last_attempt_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub targets: Vec<TargetOutcome>,
}

/// The result of one replication run (returned by
/// [`replicate_backup_file`] and by `POST
/// /admin/backups/{name}/replicate`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplicaReport {
    pub file_name: String,
    pub sha256: String,
    pub targets: Vec<TargetOutcome>,
    /// `true` when at least one target verified the copy.
    pub replicated_any: bool,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Read the persisted replication status, if one was ever
/// written. A missing or unparsable file is `None`, not an error
/// (a fresh install has no replication history yet).
pub fn read_replica_status(backups_dir: &Path) -> Option<ReplicaStatus> {
    let text = std::fs::read_to_string(backups_dir.join(REPLICA_STATUS_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// One-line summary for a status, for the scheduled job's run
/// message (`None` when no replication has ever been attempted).
pub fn replica_summary(backups_dir: &Path) -> Option<String> {
    let status = read_replica_status(backups_dir)?;
    let ok = status.targets.iter().filter(|t| t.ok).count();
    let total = status.targets.len();
    let file = status.file_name.as_deref().unwrap_or("?");
    if ok == total && total > 0 {
        Some(format!("replicated {file} to {ok}/{total} target(s)"))
    } else if total == 0 {
        Some("replication not configured".to_string())
    } else {
        let errors: Vec<String> = status
            .targets
            .iter()
            .filter(|t| !t.ok)
            .map(|t| format!("{}: {}", t.target, t.error.as_deref().unwrap_or("failed")))
            .collect();
        Some(format!(
            "replication of {file} failed on {}/{} target(s): {}",
            total - ok,
            total,
            errors.join("; ")
        ))
    }
}

fn write_replica_status(backups_dir: &Path, status: &ReplicaStatus) -> Result<(), ReplicaError> {
    std::fs::create_dir_all(backups_dir)?;
    std::fs::write(
        backups_dir.join(REPLICA_STATUS_FILE),
        serde_json::to_string_pretty(status)?,
    )?;
    Ok(())
}

/// Delete all but the newest [`BACKUP_RETENTION_COUNT`] backup
/// files in a replica directory (same policy as local pruning —
/// file names sort newest-first, so this is retention by name).
fn prune_replicated_dir(dir: &Path) -> Result<(), ReplicaError> {
    let mut backups =
        list_backups(dir).map_err(|e| ReplicaError::Io(std::io::Error::other(e.to_string())))?;
    backups.sort_by(|a, b| b.file_name.cmp(&a.file_name));
    for stale in backups.into_iter().skip(BACKUP_RETENTION_COUNT) {
        let _ = std::fs::remove_file(dir.join(&stale.file_name));
    }
    Ok(())
}

fn replicate_to_path(
    backup_path: &Path,
    file_name: &str,
    expected_sha256: &str,
    replica_dir: &Path,
) -> TargetOutcome {
    let target = format!("path:{}", replica_dir.to_string_lossy());
    let run = || -> Result<(), String> {
        std::fs::create_dir_all(replica_dir).map_err(|e| e.to_string())?;
        let dest = replica_dir.join(file_name);
        std::fs::copy(backup_path, &dest).map_err(|e| e.to_string())?;
        let copied = std::fs::read(&dest).map_err(|e| e.to_string())?;
        let actual = sha256_hex(&copied);
        if actual != expected_sha256 {
            let _ = std::fs::remove_file(&dest);
            return Err(format!(
                "checksum mismatch after copy (expected {expected_sha256}, got {actual}) — bad copy removed"
            ));
        }
        prune_replicated_dir(replica_dir).map_err(|e| e.to_string())?;
        Ok(())
    };
    match run() {
        Ok(()) => TargetOutcome {
            target,
            ok: true,
            error: None,
        },
        Err(error) => TargetOutcome {
            target,
            ok: false,
            error: Some(error),
        },
    }
}

/// Replicate one finished backup file to every configured target.
/// The source file is read once for the checksum when `sha256` is
/// `None` (callers that already hashed the file — `create_backup`
/// — pass it in). Per-target failures are recorded in the report,
/// never returned as `Err`: replication is best-effort by design.
/// Returns `Err` only when the source file itself cannot be read.
pub async fn replicate_backup_file(
    backup_path: &Path,
    sha256: Option<&str>,
    config: &ReplicaConfig,
) -> Result<ReplicaReport, ReplicaError> {
    let bytes = std::fs::read(backup_path)?;
    let sha256 = match sha256 {
        Some(known) => known.to_string(),
        None => sha256_hex(&bytes),
    };
    let file_name = file_name_of(backup_path);
    let mut targets: Vec<TargetOutcome> = Vec::new();
    for error in &config.config_errors {
        targets.push(TargetOutcome {
            target: "config".to_string(),
            ok: false,
            error: Some(error.clone()),
        });
    }
    if let Some(path) = &config.path {
        targets.push(replicate_to_path(backup_path, &file_name, &sha256, path));
    }
    if let Some(s3) = &config.s3 {
        targets.push(replicate_to_s3(&bytes, &file_name, &sha256, s3).await);
    }
    let replicated_any = targets.iter().any(|t| t.ok);
    Ok(ReplicaReport {
        file_name,
        sha256,
        targets,
        replicated_any,
    })
}

/// Persist a replication report as the current status
/// (`replica-status.json` in the backups directory). A previous
/// `last_success_at` survives a failed run — it still records the
/// last time a copy actually verified. Best-effort: a status file
/// that cannot be written is dropped silently.
pub fn record_replication_status(backups_dir: &Path, report: &ReplicaReport) {
    let status = ReplicaStatus {
        last_attempt_at: Utc::now().to_rfc3339(),
        last_success_at: if report.replicated_any {
            Some(Utc::now().to_rfc3339())
        } else {
            read_replica_status(backups_dir).and_then(|s| s.last_success_at)
        },
        file_name: Some(report.file_name.clone()),
        sha256: Some(report.sha256.clone()),
        targets: report.targets.clone(),
    };
    let _ = write_replica_status(backups_dir, &status);
}

/// Replicate a just-created backup and persist the status file.
/// Called from [`crate::backup::create_backup`] after the local
/// backup succeeds. Never fails the backup: an unconfigured
/// target set writes nothing, and every failure is swallowed into
/// the status file (or dropped when even that cannot be written).
/// Returns the report when replication was attempted.
pub async fn replicate_after_backup(
    backup: &BackupInfo,
    backups_dir: &Path,
) -> Option<ReplicaReport> {
    let config = ReplicaConfig::from_env();
    if !config.is_configured() && config.config_errors.is_empty() {
        return None;
    }
    let backup_path = backups_dir.join(&backup.file_name);
    let sha256 = backup.sha256.clone();
    let report = replicate_backup_file(&backup_path, sha256.as_deref(), &config)
        .await
        .ok()?;
    record_replication_status(backups_dir, &report);
    Some(report)
}

// --- S3-compatible upload (SigV4) -------------------------------------------

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("hmac key length is always valid");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

/// Percent-encode one URI path segment (RFC 3986 unreserved set
/// only — S3 signing requires this exact encoding).
fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn encode_query_value(value: &str) -> String {
    encode_segment(value)
}

/// Build a SigV4-signed request. `method` / `path` / `query` are
/// the canonical request parts; `payload_hash` is the SHA-256 of
/// the request body (empty-string hash for GET/DELETE/LIST).
/// Returns the `Authorization` header value plus the
/// `x-amz-content-sha256` / `x-amz-date` values to send.
fn sign_request(
    config: &S3Config,
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    payload_hash: &str,
    host: &str,
) -> (String, String, String) {
    let now = Utc::now();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();
    let canonical_headers =
        format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let scope = format!("{}/{}/s3/aws4_request", date_stamp, config.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{:x}",
        Sha256::digest(canonical_request.as_bytes())
    );
    let k_date = hmac_sha256(
        format!("AWS4{}", config.secret_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, config.region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_encode(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        config.access_key
    );
    (authorization, payload_hash.to_string(), amz_date)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// The canonical URI + host + full URL for an S3 object (or a
/// bucket-level operation when `key` is `None`).
fn s3_url(config: &S3Config, key: Option<&str>) -> Result<(String, String, String), String> {
    let endpoint = config
        .endpoint
        .parse::<reqwest::Url>()
        .map_err(|e| format!("invalid DF_BACKUP_S3_ENDPOINT {:?}: {e}", config.endpoint))?;
    let scheme = endpoint.scheme();
    let endpoint_host = endpoint.host_str().ok_or_else(|| {
        format!(
            "invalid DF_BACKUP_S3_ENDPOINT {:?}: no host",
            config.endpoint
        )
    })?;
    let port = endpoint.port();
    let host_with_port = match port {
        Some(p) => format!("{endpoint_host}:{p}"),
        None => endpoint_host.to_string(),
    };
    if config.path_style {
        let canonical_uri = match key {
            Some(key) => format!(
                "/{}/{}",
                encode_segment(&config.bucket),
                key.split('/')
                    .map(encode_segment)
                    .collect::<Vec<_>>()
                    .join("/")
            ),
            None => format!("/{}/", encode_segment(&config.bucket)),
        };
        let url = format!(
            "{scheme}://{host_with_port}{canonical_uri}",
            scheme = scheme,
            host_with_port = host_with_port,
            canonical_uri = canonical_uri
        );
        Ok((canonical_uri, host_with_port, url))
    } else {
        let canonical_uri = match key {
            Some(key) => format!(
                "/{}",
                key.split('/')
                    .map(encode_segment)
                    .collect::<Vec<_>>()
                    .join("/")
            ),
            None => "/".to_string(),
        };
        let virtual_host = format!("{}.{host_with_port}", config.bucket);
        let url = format!("{scheme}://{virtual_host}{canonical_uri}");
        Ok((canonical_uri, virtual_host, url))
    }
}

async fn s3_put_object(
    client: &reqwest::Client,
    config: &S3Config,
    key: &str,
    bytes: &[u8],
    payload_hash: &str,
) -> Result<(), String> {
    let (canonical_uri, host, url) =
        s3_url(config, Some(key)).map_err(|e| format!("S3 PUT {key}: {e}"))?;
    let (authorization, content_sha256, amz_date) =
        sign_request(config, "PUT", &canonical_uri, "", payload_hash, &host);
    let response = client
        .put(&url)
        .header("Authorization", authorization)
        .header("x-amz-content-sha256", content_sha256)
        .header("x-amz-date", amz_date)
        .header("content-type", "application/octet-stream")
        .body(bytes.to_vec())
        .send()
        .await
        .map_err(|e| format!("S3 PUT {key}: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(format!(
            "S3 PUT {key} failed ({status}): {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    Ok(())
}

async fn s3_get_object(
    client: &reqwest::Client,
    config: &S3Config,
    key: &str,
) -> Result<Vec<u8>, String> {
    let (canonical_uri, host, url) =
        s3_url(config, Some(key)).map_err(|e| format!("S3 GET {key}: {e}"))?;
    let (authorization, content_sha256, amz_date) =
        sign_request(config, "GET", &canonical_uri, "", EMPTY_SHA256, &host);
    let response = client
        .get(&url)
        .header("Authorization", authorization)
        .header("x-amz-content-sha256", content_sha256)
        .header("x-amz-date", amz_date)
        .send()
        .await
        .map_err(|e| format!("S3 GET {key}: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(format!(
            "S3 GET {key} failed ({status}): {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    response
        .bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| format!("S3 GET {key}: cannot read body: {e}"))
}

/// List backup object keys under the prefix (ListObjectsV2). The
/// XML is scanned for `<Key>…</Key>` — keys are the controlled
/// `decor-pos-backup-*.db` names, so no XML parser is needed.
async fn s3_list_backup_keys(
    client: &reqwest::Client,
    config: &S3Config,
) -> Result<Vec<String>, String> {
    let (canonical_uri, host, base_url) =
        s3_url(config, None).map_err(|e| format!("S3 LIST: {e}"))?;
    let query = format!(
        "list-type=2&max-keys=1000&prefix={}",
        encode_query_value(&config.prefix)
    );
    let (authorization, content_sha256, amz_date) =
        sign_request(config, "GET", &canonical_uri, &query, EMPTY_SHA256, &host);
    let url = format!("{base_url}?{query}");
    let response = client
        .get(&url)
        .header("Authorization", authorization)
        .header("x-amz-content-sha256", content_sha256)
        .header("x-amz-date", amz_date)
        .send()
        .await
        .map_err(|e| format!("S3 LIST: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(format!(
            "S3 LIST failed ({status}): {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    let xml = response
        .text()
        .await
        .map_err(|e| format!("S3 LIST: cannot read body: {e}"))?;
    let mut keys = Vec::new();
    let mut rest = xml.as_str();
    while let Some(start) = rest.find("<Key>") {
        let after = &rest[start + 5..];
        let Some(end) = after.find("</Key>") else {
            break;
        };
        keys.push(after[..end].to_string());
        rest = &after[end + 6..];
    }
    Ok(keys)
}

async fn s3_delete_object(
    client: &reqwest::Client,
    config: &S3Config,
    key: &str,
) -> Result<(), String> {
    let (canonical_uri, host, url) =
        s3_url(config, Some(key)).map_err(|e| format!("S3 DELETE {key}: {e}"))?;
    let (authorization, content_sha256, amz_date) =
        sign_request(config, "DELETE", &canonical_uri, "", EMPTY_SHA256, &host);
    let response = client
        .delete(&url)
        .header("Authorization", authorization)
        .header("x-amz-content-sha256", content_sha256)
        .header("x-amz-date", amz_date)
        .send()
        .await
        .map_err(|e| format!("S3 DELETE {key}: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(format!(
            "S3 DELETE {key} failed ({status}): {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    Ok(())
}

/// Is this an S3 key holding a decor-pos backup file (prefix +
/// `decor-pos-backup-*.db` name, no path separators past the
/// prefix)? Only such keys are ever pruned.
fn is_backup_key(config: &S3Config, key: &str) -> bool {
    let Some(name) = key.strip_prefix(&config.prefix) else {
        return false;
    };
    crate::backup::is_backup_file_name(name)
}

async fn replicate_to_s3(
    bytes: &[u8],
    file_name: &str,
    expected_sha256: &str,
    config: &S3Config,
) -> TargetOutcome {
    let target = config.describe();
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            return TargetOutcome {
                target,
                ok: false,
                error: Some(format!("cannot build HTTP client: {e}")),
            };
        }
    };
    let run = async {
        let key = config.key_for(file_name);
        s3_put_object(&client, config, &key, bytes, expected_sha256).await?;
        // Verify the object that landed: GET it back and compare
        // SHA-256 (an S3 ETag is an MD5, not a SHA-256, so a
        // re-read is the honest check).
        let back = s3_get_object(&client, config, &key).await?;
        let actual = sha256_hex(&back);
        if actual != expected_sha256 {
            let _ = s3_delete_object(&client, config, &key).await;
            return Err(format!(
                "checksum mismatch after S3 upload (expected {expected_sha256}, got {actual}) — bad object deleted"
            ));
        }
        // Prune stale objects to the same retention count as local
        // backups (keys sort newest-first: the file name carries
        // the UTC timestamp).
        let mut keys = s3_list_backup_keys(&client, config)
            .await?
            .into_iter()
            .filter(|k| is_backup_key(config, k))
            .collect::<Vec<_>>();
        keys.sort_by(|a, b| b.cmp(a));
        for stale in keys.into_iter().skip(BACKUP_RETENTION_COUNT) {
            // Best-effort: one stale delete failing must not fail
            // the replication that already verified.
            let _ = s3_delete_object(&client, config, &stale).await;
        }
        Ok::<(), String>(())
    };
    match run.await {
        Ok(()) => TargetOutcome {
            target,
            ok: true,
            error: None,
        },
        Err(error) => TargetOutcome {
            target,
            ok: false,
            error: Some(error),
        },
    }
}
