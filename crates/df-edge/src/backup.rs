//! Local SQLite backup & restore for the edge (post-v1.2.9
//! roadmap item 5).
//!
//! The edge is the store's system of record while offline, so its
//! SQLite file needs a backup an operator can take from the Admin
//! screen without the command line:
//!
//! * **Backup** ([`create_backup`]): WAL-checkpoint the live pool,
//!   copy the database file to `<db dir>/backups/` with a
//!   timestamped name, verify the copy (SQLite header magic +
//!   `PRAGMA integrity_check`), and prune older backups to
//!   [`BACKUP_RETENTION_COUNT`]. A scheduled run is
//!   [`run_scheduled_backup`], shaped for the `df-jobs` registry
//!   (see its docs — the registry + `df-server jobs run` wiring is
//!   a coordinator step, the function + job name are here).
//! * **Restore** is deliberately **staged, not live**:
//!   [`stage_restore`] validates the backup (SQLite header +
//!   integrity check + the file holds this edge's org row) and
//!   stages it beside the live file with a marker; the restore
//!   takes effect on the **next restart** via
//!   [`apply_pending_restore`] (wired into `df-server edge`
//!   startup by the coordinator, before `Edge::open`). Replacing
//!   the file under the live pool would corrupt it — the pool
//!   keeps the old inode and the `-wal` sidecar would disagree
//!   with the new file — so no in-place restore is offered. The
//!   current file is kept as `<db>.pre-restore-<ts>.db` before the
//!   swap, and stale `-wal` / `-shm` sidecars are removed with it.
//!
//! Backups live next to the database file by default
//! (`<db dir>/backups/`); an in-memory database (`sqlite::memory:`)
//! cannot be backed up and fails with a clear error. Backup files
//! are named `decor-pos-backup-YYYYMMDDTHHMMSSZ.db` — only names
//! matching that shape, with no path separators, are restorable,
//! so a restore request can never escape the backups directory.
//! No credentials or session material ever lands in a backup
//! beyond what the database itself already holds (sessions are
//! hashes; raw tokens are never stored).

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{AnyPool, Row};
use thiserror::Error;
use uuid::Uuid;

/// Name under which the scheduled backup job is registered in
/// `df-jobs` (see [`run_scheduled_backup`]).
pub const BACKUP_JOB_NAME: &str = "daily-sqlite-backup";

/// How many timestamped backups are kept; older ones are pruned
/// after every successful backup.
pub const BACKUP_RETENTION_COUNT: usize = 14;

/// Filename prefix for backup files (restores only accept this shape).
const BACKUP_PREFIX: &str = "decor-pos-backup-";
/// Filename suffix for backup files.
const BACKUP_SUFFIX: &str = ".db";

/// Errors a backup / restore operation can return. Mapped to
/// [`crate::error::EdgeError`] by the Admin handlers (validation
/// failures are 400s, missing files are 404s).
#[derive(Debug, Error)]
pub enum BackupError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("backup needs a file-backed SQLite database, got {0}")]
    NotAFileDb(String),
    #[error("cannot back up an in-memory database")]
    InMemoryDb,
    #[error("invalid backup file: {0}")]
    InvalidBackup(String),
    #[error("backup file not found: {0}")]
    NotFound(String),
    #[error("backup is for a different org (no org {0} row in the file)")]
    OrgMismatch(Uuid),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// One backup file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupInfo {
    /// File name only (no directory) — the restore key.
    pub file_name: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Creation time (RFC 3339, from the file's mtime).
    pub created_at: String,
    /// SHA-256 hex of the file, when computed (create + scheduled
    /// runs; listings omit it rather than re-reading every file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Directory the file lives in (operator guidance, not a path
    /// the client may traverse — restores take `file_name` only).
    pub backups_dir: String,
}

/// A staged restore, waiting for a restart to take effect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingRestore {
    pub backup_name: String,
    pub staged_at: String,
    /// Always true: a staged restore applies on restart, never live.
    pub restart_required: bool,
}

/// The live database file for a `sqlite:` URL, or an error when
/// the URL is not a file-backed SQLite database. Accepts the forms
/// `EdgeConfig` documents (`sqlite:edge.db`,
/// `sqlite:/abs/path.db`, `sqlite:///abs/path.db`).
/// `sqlite::memory:` is an [`BackupError::InMemoryDb`].
pub fn db_path_for_url(db_url: &str) -> Result<PathBuf, BackupError> {
    let Some(rest) = db_url.strip_prefix("sqlite:") else {
        return Err(BackupError::NotAFileDb(db_url.to_string()));
    };
    if rest == ":memory:" || rest == "memory:" {
        return Err(BackupError::InMemoryDb);
    }
    let path = rest.strip_prefix("//").unwrap_or(rest);
    if path.is_empty() {
        return Err(BackupError::NotAFileDb(db_url.to_string()));
    }
    Ok(PathBuf::from(path))
}

/// The backups directory for a database file: `<db dir>/backups/`.
pub fn backups_dir_for_db(db_path: &Path) -> PathBuf {
    match db_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("backups"),
        _ => PathBuf::from("backups"),
    }
}

/// The live database file behind a pool, via
/// `PRAGMA database_list` (the main entry's `file`). Returns
/// `None` for an in-memory database. Lets the scheduled job find
/// the file without a `JobContext` field for it.
pub async fn sqlite_db_path(pool: &AnyPool) -> Result<Option<PathBuf>, BackupError> {
    let rows = sqlx::query("PRAGMA database_list").fetch_all(pool).await?;
    for row in rows {
        let name: String = row
            .try_get("name")
            .map_err(|e| BackupError::InvalidBackup(format!("PRAGMA database_list name: {e}")))?;
        if name == "main" {
            let file: String = row.try_get("file").map_err(|e| {
                BackupError::InvalidBackup(format!("PRAGMA database_list file: {e}"))
            })?;
            if file.is_empty() {
                return Ok(None);
            }
            return Ok(Some(PathBuf::from(file)));
        }
    }
    Ok(None)
}

/// Checkpoint the WAL so the database file alone is a complete,
/// consistent snapshot (a copy taken mid-WAL would miss committed
/// rows still in `-wal`).
async fn checkpoint(pool: &AnyPool) -> Result<(), BackupError> {
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(pool)
        .await?;
    Ok(())
}

/// Is this a backup file name (`decor-pos-backup-*.db`, no path
/// separators)? The only names a restore accepts. Shared with the
/// replication module, which prunes only such names.
pub(crate) fn is_backup_file_name(name: &str) -> bool {
    name.starts_with(BACKUP_PREFIX)
        && name.ends_with(BACKUP_SUFFIX)
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
}

fn backup_info_for(
    path: &Path,
    backups_dir: &Path,
    sha256: Option<String>,
) -> Result<BackupInfo, BackupError> {
    let meta = std::fs::metadata(path)?;
    let created_at = meta
        .modified()
        .ok()
        .map(|t| DateTime::<Utc>::from(t).to_rfc3339())
        .unwrap_or_default();
    Ok(BackupInfo {
        file_name: path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        size_bytes: meta.len(),
        created_at,
        sha256,
        backups_dir: backups_dir.to_string_lossy().to_string(),
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Validate a candidate backup file: SQLite header magic, `PRAGMA
/// integrity_check` == `ok`, and the file holds `org_id`'s org row.
/// The file is opened on a throwaway pool (no migrations — the
/// file must already be a decor-pos database) and any `-wal` /
/// `-shm` sidecars the open creates beside it are removed after.
/// The file itself is never modified.
async fn validate_backup_file(path: &Path, org_id: Uuid) -> Result<(), BackupError> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 16 || &bytes[..16] != b"SQLite format 3\0" {
        return Err(BackupError::InvalidBackup(format!(
            "{} is not a SQLite database file (bad header)",
            path.display()
        )));
    }
    let url = format!("sqlite:{}", path.to_string_lossy());
    let pool = df_db::connect(&url)
        .await
        .map_err(|e| BackupError::InvalidBackup(format!("cannot open {}: {e}", path.display())))?;
    let result = validate_backup_pool(&pool, org_id).await;
    drop(pool);
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.to_string_lossy()));
    }
    result
}

async fn validate_backup_pool(pool: &AnyPool, org_id: Uuid) -> Result<(), BackupError> {
    let row = sqlx::query("PRAGMA integrity_check")
        .fetch_one(pool)
        .await
        .map_err(|e| BackupError::InvalidBackup(format!("integrity_check failed: {e}")))?;
    let verdict: String = row
        .try_get(0)
        .map_err(|e| BackupError::InvalidBackup(format!("integrity_check result: {e}")))?;
    if verdict != "ok" {
        return Err(BackupError::InvalidBackup(format!(
            "integrity_check reported: {verdict}"
        )));
    }
    let org = df_db::get_organization(pool, org_id).await;
    match org {
        Ok(_) => Ok(()),
        Err(df_db::DbError::NotFound(_)) => Err(BackupError::OrgMismatch(org_id)),
        Err(e) => Err(BackupError::InvalidBackup(format!(
            "cannot read organizations table: {e}"
        ))),
    }
}

/// Create a timestamped backup of the live database file:
/// checkpoint, copy, verify the copy, prune to
/// [`BACKUP_RETENTION_COUNT`]. Returns the new backup's info
/// (including its SHA-256).
pub async fn create_backup(
    pool: &AnyPool,
    db_path: &Path,
    backups_dir: &Path,
) -> Result<BackupInfo, BackupError> {
    checkpoint(pool).await?;
    std::fs::create_dir_all(backups_dir)?;
    let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let file_name = format!("{BACKUP_PREFIX}{stamp}{BACKUP_SUFFIX}");
    let dest = backups_dir.join(&file_name);
    if dest.exists() {
        return Err(BackupError::InvalidBackup(format!(
            "backup {file_name} already exists — retry in a second"
        )));
    }
    std::fs::copy(db_path, &dest)?;
    let bytes = std::fs::read(&dest)?;
    let sha256 = sha256_hex(&bytes);
    // Verify the copy, not just the live file: a short read or a
    // concurrent write would otherwise ship a corrupt backup.
    if bytes.len() < 16 || &bytes[..16] != b"SQLite format 3\0" {
        let _ = std::fs::remove_file(&dest);
        return Err(BackupError::InvalidBackup(
            "backup copy failed header validation".to_string(),
        ));
    }
    let copy_pool = df_db::connect(&format!("sqlite:{}", dest.to_string_lossy())).await;
    if let Ok(copy_pool) = copy_pool {
        let checked = sqlx::query("PRAGMA integrity_check")
            .fetch_one(&copy_pool)
            .await;
        drop(copy_pool);
        for suffix in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", dest.to_string_lossy()));
        }
        let ok = match checked {
            Ok(row) => row
                .try_get::<String, _>(0)
                .map(|s| s == "ok")
                .unwrap_or(false),
            Err(_) => false,
        };
        if !ok {
            let _ = std::fs::remove_file(&dest);
            return Err(BackupError::InvalidBackup(
                "backup copy failed integrity_check".to_string(),
            ));
        }
    }
    prune_backups(backups_dir)?;
    let info = backup_info_for(&dest, backups_dir, Some(sha256))?;
    // Off-machine replication (post-v1.3.0, roadmap item 4):
    // best-effort, after the local backup has succeeded — a
    // replication failure can never fail this backup. Unconfigured
    // targets are a no-op.
    let _ = crate::backup_replica::replicate_after_backup(&info, backups_dir).await;
    Ok(info)
}

/// List backups in a directory, newest first. A missing directory
/// is an empty list, not an error (a fresh install has none yet).
pub fn list_backups(backups_dir: &Path) -> Result<Vec<BackupInfo>, BackupError> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(backups_dir) else {
        return Ok(out);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        if !is_backup_file_name(&name) || !path.is_file() {
            continue;
        }
        out.push(backup_info_for(&path, backups_dir, None)?);
    }
    out.sort_by(|a, b| b.file_name.cmp(&a.file_name));
    Ok(out)
}

/// Delete all but the newest [`BACKUP_RETENTION_COUNT`] backups.
fn prune_backups(backups_dir: &Path) -> Result<(), BackupError> {
    let mut backups = list_backups(backups_dir)?;
    backups.sort_by(|a, b| b.file_name.cmp(&a.file_name));
    for stale in backups.into_iter().skip(BACKUP_RETENTION_COUNT) {
        let _ = std::fs::remove_file(backups_dir.join(&stale.file_name));
    }
    Ok(())
}

/// Stage a restore: validate the named backup (header, integrity,
/// and this org's row) and copy it beside the live file as
/// `<db>.restore-pending` with a `<db>.restore-pending.json`
/// marker. Nothing about the live database changes until the next
/// restart, when [`apply_pending_restore`] swaps it in. Returns
/// the staged restore (restart required).
pub async fn stage_restore(
    db_path: &Path,
    backups_dir: &Path,
    file_name: &str,
    org_id: Uuid,
) -> Result<PendingRestore, BackupError> {
    if !is_backup_file_name(file_name) {
        return Err(BackupError::InvalidBackup(format!(
            "{file_name:?} is not a decor-pos backup file name"
        )));
    }
    let source = backups_dir.join(file_name);
    if !source.is_file() {
        return Err(BackupError::NotFound(file_name.to_string()));
    }
    validate_backup_file(&source, org_id).await?;
    let staged_path = staged_restore_path(db_path);
    std::fs::copy(&source, &staged_path)?;
    let staged = PendingRestore {
        backup_name: file_name.to_string(),
        staged_at: Utc::now().to_rfc3339(),
        restart_required: true,
    };
    std::fs::write(
        pending_marker_path(db_path),
        serde_json::to_string_pretty(&staged)?,
    )?;
    Ok(staged)
}

/// The pending restore staged for a database file, if one exists.
pub fn pending_restore(db_path: &Path) -> Option<PendingRestore> {
    let text = std::fs::read_to_string(pending_marker_path(db_path)).ok()?;
    serde_json::from_str(&text).ok()
}

fn staged_restore_path(db_path: &Path) -> PathBuf {
    let mut name = db_path.as_os_str().to_os_string();
    name.push(".restore-pending");
    PathBuf::from(name)
}

fn pending_marker_path(db_path: &Path) -> PathBuf {
    let mut name = db_path.as_os_str().to_os_string();
    name.push(".restore-pending.json");
    PathBuf::from(name)
}

/// Apply a staged restore (call once at `df-server edge` startup,
/// **before** `Edge::open`, while no pool holds the file): if a
/// marker exists, move the live file to
/// `<db>.pre-restore-<ts>.db` (safety net), remove stale `-wal` /
/// `-shm` sidecars, copy the staged file into place, and clear the
/// marker + staged file. Returns the restored backup's name, or
/// `None` when nothing was staged. A corrupt staged file (failing
/// re-validation) aborts the restore and leaves the live file
/// untouched.
pub async fn apply_pending_restore(
    db_path: &Path,
    org_id: Uuid,
) -> Result<Option<String>, BackupError> {
    let Some(staged) = pending_restore(db_path) else {
        return Ok(None);
    };
    let staged_path = staged_restore_path(db_path);
    if !staged_path.is_file() {
        let _ = std::fs::remove_file(pending_marker_path(db_path));
        return Err(BackupError::NotFound(format!(
            "staged restore file for {} is missing",
            staged.backup_name
        )));
    }
    validate_backup_file(&staged_path, org_id).await?;
    let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let mut safety = db_path.as_os_str().to_os_string();
    safety.push(format!(".pre-restore-{stamp}.db"));
    let safety = PathBuf::from(safety);
    if db_path.is_file() {
        std::fs::rename(db_path, &safety)?;
    }
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.to_string_lossy()));
    }
    if let Err(err) = std::fs::copy(&staged_path, db_path) {
        // Best-effort rollback: put the safety copy back.
        let _ = std::fs::rename(&safety, db_path);
        return Err(err.into());
    }
    let _ = std::fs::remove_file(&staged_path);
    let _ = std::fs::remove_file(pending_marker_path(db_path));
    Ok(Some(staged.backup_name))
}

/// The scheduled-backup job body, shaped for the `df-jobs`
/// registry: resolves the live database file from the pool
/// (`PRAGMA database_list` — no `JobContext` field needed),
/// backs it up into `<db dir>/backups/` (or `backups_dir` when
/// given), and returns the new backup. Fails clearly on an
/// in-memory database. Registered in `df-server jobs run` by
/// `register_daily_sqlite_backup_job` (`crates/df-server/src/ops.rs` —
/// this crate does not depend on `df-jobs`, so the `JobFn` lives
/// there):
///
/// ```ignore
/// // df-server ops.rs:
/// runner.register(
///     JobDefinition {
///         name: df_edge::backup::BACKUP_JOB_NAME,
///         description: "Daily local SQLite backup (Admin restores from the Admin screen)",
///         schedule: Schedule::Daily { hour: 3, minute: 0 },
///     },
///     Arc::new(|ctx: &JobContext| {
///         Box::pin(async move {
///             let info = df_edge::backup::run_scheduled_backup(&ctx.pool, None)
///                 .await
///                 .map_err(|e| JobError::Failed(e.to_string()))?;
///             Ok((
///                 format!("backed up to {}", info.file_name),
///                 serde_json::to_value(info).unwrap(),
///             ))
///         })
///     }),
/// );
/// ```
///
/// `df-server jobs run` is the existing invocation path (manual /
/// cron / systemd — there is no in-process job daemon), so the
/// schedule above runs whenever the operator's `jobs run` cadence
/// runs it.
pub async fn run_scheduled_backup(
    pool: &AnyPool,
    backups_dir: Option<PathBuf>,
) -> Result<BackupInfo, BackupError> {
    let Some(db_path) = sqlite_db_path(pool).await? else {
        return Err(BackupError::InMemoryDb);
    };
    let dir = backups_dir.unwrap_or_else(|| backups_dir_for_db(&db_path));
    create_backup(pool, &db_path, &dir).await
}
