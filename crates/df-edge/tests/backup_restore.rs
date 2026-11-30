//! Local SQLite backup & restore (post-v1.2.9, roadmap item 5).
//!
//! These tests exercise `df_edge::backup` directly. The HTTP
//! handlers in `http::admin` are `pub(super)` and the backup
//! routes are wired by the coordinator in `http/mod.rs`, so the
//! Admin-gated HTTP surface (401/403/201/202) is verified once
//! those routes land — not here.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use df_db::models::Customer;
use df_domain::Currency;
use df_edge::backup::{
    BackupError, apply_pending_restore, backups_dir_for_db, create_backup, db_path_for_url,
    list_backups, pending_restore, run_scheduled_backup, stage_restore,
};
use df_edge::{Edge, EdgeConfig};
use rust_decimal::Decimal;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("decor-pos-backup-test-{tag}-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn file_edge_config(dir: &Path, store_suffix: u128, org_suffix: u128) -> EdgeConfig {
    EdgeConfig {
        store_id: Uuid::from_u128(store_suffix),
        org_id: Uuid::from_u128(org_suffix),
        db_url: format!("sqlite:{}", dir.join("edge.db").to_string_lossy()),
        store_name: "Backup Test Store".to_string(),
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

#[tokio::test]
async fn backup_create_list_stage_apply_round_trip() {
    let dir = temp_dir("roundtrip");
    let config = file_edge_config(&dir, 0x7100, 0x7200);
    let org_id = config.org_id;
    let db_path = db_path_for_url(&config.db_url).unwrap();
    let edge = Edge::open(config).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let cust = customer(org_id, "C-100", "Before Backup");
    df_db::insert_customer(edge.pool(), &cust).await.unwrap();

    // Create + list: verified copy with a SHA-256.
    let backups_dir = backups_dir_for_db(&db_path);
    let info = create_backup(edge.pool(), &db_path, &backups_dir)
        .await
        .unwrap();
    assert!(info.file_name.starts_with("decor-pos-backup-"));
    assert!(info.file_name.ends_with(".db"));
    assert!(backups_dir.join(&info.file_name).is_file());
    let sha = info.sha256.clone().expect("sha256 recorded");
    assert_eq!(sha.len(), 64);
    let bytes = std::fs::read(backups_dir.join(&info.file_name)).unwrap();
    assert_eq!(&bytes[..16], b"SQLite format 3\0");
    let listed = list_backups(&backups_dir).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].file_name, info.file_name);

    // The scheduled job body works on the same pool (a second
    // backup a second later — same-second names collide by design,
    // so wait for the timestamp to roll over).
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let scheduled = run_scheduled_backup(edge.pool(), None).await.unwrap();
    assert_ne!(scheduled.file_name, info.file_name);
    assert_eq!(list_backups(&backups_dir).unwrap().len(), 2);

    // Edit after the backup, then stage a restore of the first
    // backup: the live database is untouched until restart.
    let mut edited = cust.clone();
    edited.company_name = Some("After Backup".to_string());
    df_db::update_customer(edge.pool(), &edited).await.unwrap();
    let staged = stage_restore(&db_path, &backups_dir, &info.file_name, org_id)
        .await
        .unwrap();
    assert_eq!(staged.backup_name, info.file_name);
    assert!(staged.restart_required);
    assert_eq!(
        pending_restore(&db_path).unwrap().backup_name,
        info.file_name
    );
    assert_eq!(
        df_db::get_customer(edge.pool(), cust.id)
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("After Backup")
    );

    // Restart semantics: drop the edge (close its pool), apply the
    // staged restore, reopen — the backed-up row is back, and the
    // pre-restore file was kept as a safety net.
    drop(edge);
    let applied = apply_pending_restore(&db_path, org_id).await.unwrap();
    assert_eq!(applied.as_deref(), Some(info.file_name.as_str()));
    assert!(pending_restore(&db_path).is_none());
    let safety: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("edge.db.pre-restore-")
        })
        .collect();
    assert_eq!(safety.len(), 1);

    let edge = Edge::open(file_edge_config(&dir, 0x7100, 0x7200))
        .await
        .unwrap();
    assert_eq!(
        df_db::get_customer(edge.pool(), cust.id)
            .await
            .unwrap()
            .company_name
            .as_deref(),
        Some("Before Backup")
    );
    // Nothing staged anymore: a second apply is a no-op.
    drop(edge);
    assert_eq!(apply_pending_restore(&db_path, org_id).await.unwrap(), None);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn restore_rejects_bad_names_unknown_files_and_foreign_orgs() {
    let dir = temp_dir("rejects");
    let config = file_edge_config(&dir, 0x7300, 0x7400);
    let org_id = config.org_id;
    let db_path = db_path_for_url(&config.db_url).unwrap();
    let edge = Edge::open(config).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let backups_dir = backups_dir_for_db(&db_path);
    let info = create_backup(edge.pool(), &db_path, &backups_dir)
        .await
        .unwrap();

    // Path traversal / non-backup names are rejected before any I/O.
    for bad in ["../edge.db", "edge.db", "decor-pos-backup-x.db/..", ""] {
        assert!(
            matches!(
                stage_restore(&db_path, &backups_dir, bad, org_id).await,
                Err(BackupError::InvalidBackup(_))
            ),
            "name {bad:?} must be rejected"
        );
    }
    // Unknown backup name is a 404-style error.
    assert!(matches!(
        stage_restore(
            &db_path,
            &backups_dir,
            "decor-pos-backup-20000101T000000Z.db",
            org_id
        )
        .await,
        Err(BackupError::NotFound(_))
    ));
    // A backup from a different org is rejected (org row missing).
    let dir2 = temp_dir("foreign");
    let config2 = file_edge_config(&dir2, 0x7500, 0x7600);
    let db_path2 = db_path_for_url(&config2.db_url).unwrap();
    let edge2 = Edge::open(config2).await.unwrap();
    edge2.ensure_configured_store(None, None).await.unwrap();
    let backups_dir2 = backups_dir_for_db(&db_path2);
    std::fs::create_dir_all(&backups_dir2).unwrap();
    std::fs::copy(
        backups_dir.join(&info.file_name),
        backups_dir2.join(&info.file_name),
    )
    .unwrap();
    assert!(matches!(
        stage_restore(
            &db_path2,
            &backups_dir2,
            &info.file_name,
            Uuid::from_u128(0x7600)
        )
        .await,
        Err(BackupError::OrgMismatch(_))
    ));

    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&dir2).unwrap();
}

#[tokio::test]
async fn in_memory_database_cannot_be_backed_up() {
    // URL parsing fails first (no file to copy).
    assert!(matches!(
        db_path_for_url("sqlite::memory:"),
        Err(BackupError::InMemoryDb)
    ));
    assert!(matches!(
        db_path_for_url("sqlite:memory:"),
        Err(BackupError::InMemoryDb)
    ));
    // And the scheduled job fails the same way on a live
    // in-memory pool.
    let config = EdgeConfig {
        store_id: Uuid::from_u128(0x7700),
        org_id: Uuid::from_u128(0x7800),
        db_url: "sqlite::memory:".to_string(),
        store_name: "In-Memory Store".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    };
    let edge = Edge::open(config).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    assert!(matches!(
        run_scheduled_backup(edge.pool(), None).await,
        Err(BackupError::InMemoryDb)
    ));
}
