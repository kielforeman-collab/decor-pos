//! Load ledger entries from the database for export (Phase 3, v0.4).
//!
//! Inventory entries come from `df-db`'s own repo
//! ([`df_db::list_inventory_entries_for_store`]). AR entries have no
//! store-scoped repo in `df-db` yet (only per-customer), so
//! [`load_ar_entries_for_store`] queries `ar_ledger` directly and
//! parses the rows itself — the same text encoding `df-db` uses
//! (UUIDs / decimals / timestamps as text). If `df-db` gains a
//! store-scoped AR list, switch this loader to it and delete the
//! local parsing.

use std::collections::HashMap;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use df_db::models::{ArLedgerEntry, InventoryLedgerEntry};
use rust_decimal::Decimal;
use sqlx::{AnyPool, Row};
use uuid::Uuid;

use crate::error::AccountingError;
use crate::iif::IifAccounts;
use crate::journal::{
    DailySalesAggregate, JournalEntry, aggregate_daily_sales, cogs_journal_entry,
    daily_sales_journal_entry, entry_dates, tax_journal_entry,
};

/// Which journal an export renders (post-v1.3.0 roadmap item 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountingJournal {
    /// Per-day balanced sales journal (sales, tax, eco, POS fees).
    DailySales,
    /// Per-day balanced tax-collected journal.
    Tax,
    /// AR ledger `payment` entries via the existing exporters.
    ArPayments,
    /// Per-day balanced COGS journal from sale/return stock moves.
    Cogs,
}

impl AccountingJournal {
    /// Parse the `journal` query / CLI value.
    pub fn parse(text: &str) -> Result<Self, AccountingError> {
        match text {
            "daily-sales" => Ok(AccountingJournal::DailySales),
            "tax" => Ok(AccountingJournal::Tax),
            "ar-payments" => Ok(AccountingJournal::ArPayments),
            "cogs" => Ok(AccountingJournal::Cogs),
            other => Err(AccountingError::InvalidInput(format!(
                "unknown journal {other:?} (daily-sales | tax | ar-payments | cogs)"
            ))),
        }
    }

    /// The URL / CLI slug for this journal.
    pub fn slug(self) -> &'static str {
        match self {
            AccountingJournal::DailySales => "daily-sales",
            AccountingJournal::Tax => "tax",
            AccountingJournal::ArPayments => "ar-payments",
            AccountingJournal::Cogs => "cogs",
        }
    }
}

/// CSV or QuickBooks IIF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Iif,
}

impl ExportFormat {
    /// Parse the `format` query / CLI value.
    pub fn parse(text: &str) -> Result<Self, AccountingError> {
        match text {
            "csv" => Ok(ExportFormat::Csv),
            "iif" => Ok(ExportFormat::Iif),
            other => Err(AccountingError::InvalidInput(format!(
                "unknown export format {other:?} (csv | iif)"
            ))),
        }
    }

    /// The file extension for this format.
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Iif => "iif",
        }
    }
}

/// The download file name for a journal export, e.g.
/// `daily-sales-2026-11-01-to-2026-11-30.csv`.
pub fn journal_file_name(
    journal: AccountingJournal,
    format: ExportFormat,
    start: NaiveDate,
    end: NaiveDate,
) -> String {
    format!("{}-{start}-to-{end}.{}", journal.slug(), format.extension())
}

/// All AR ledger entries for a store, oldest first.
pub async fn load_ar_entries_for_store(
    pool: &AnyPool,
    store_id: Uuid,
) -> Result<Vec<ArLedgerEntry>, AccountingError> {
    let rows =
        sqlx::query("SELECT * FROM ar_ledger WHERE store_id = $1 ORDER BY created_at ASC, id ASC")
            .bind(store_id.to_string())
            .fetch_all(pool)
            .await?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        entries.push(ar_entry_from_row(&row)?);
    }
    Ok(entries)
}

/// All inventory ledger entries for a store, oldest first.
pub async fn load_inventory_entries_for_store(
    pool: &AnyPool,
    store_id: Uuid,
) -> Result<Vec<InventoryLedgerEntry>, AccountingError> {
    Ok(df_db::list_inventory_entries_for_store(pool, store_id).await?)
}

/// Daily sales aggregates for a store over `[start, end]`
/// (inclusive, UTC date of `created_at`). The charge-account
/// tender split comes from the `payments` rows of each completed
/// sale/return (`tender = "charge_account"`).
pub async fn load_daily_sales_aggregates(
    pool: &AnyPool,
    store_id: Uuid,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<DailySalesAggregate>, AccountingError> {
    let transactions = df_db::list_transactions_for_store(pool, store_id).await?;
    let in_range: Vec<_> = transactions
        .into_iter()
        .filter(|tx| {
            let date = tx.created_at.date_naive();
            date >= start && date <= end
        })
        .collect();
    let mut charge_grand_by_txn: HashMap<Uuid, Decimal> = HashMap::new();
    for tx in &in_range {
        let payments = df_db::list_payments_for_transaction(pool, tx.id).await?;
        let charge: Decimal = payments
            .iter()
            .filter(|payment| payment.tender == "charge_account")
            .map(|payment| payment.amount)
            .fold(Decimal::ZERO, |acc, amount| acc + amount);
        if charge != Decimal::ZERO {
            charge_grand_by_txn.insert(tx.id, charge);
        }
    }
    Ok(aggregate_daily_sales(&in_range, &charge_grand_by_txn))
}

/// AR ledger `payment` entries for a store over `[start, end]`
/// (inclusive, UTC date of `created_at`), oldest first — the
/// AR-payments journal.
pub async fn load_ar_payments(
    pool: &AnyPool,
    store_id: Uuid,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<ArLedgerEntry>, AccountingError> {
    let entries = load_ar_entries_for_store(pool, store_id).await?;
    Ok(entries
        .into_iter()
        .filter(|entry| {
            entry.entry_type == "payment"
                && entry.created_at.date_naive() >= start
                && entry.created_at.date_naive() <= end
        })
        .collect())
}

/// Inventory `sale` / `return` entries for a store over `[start,
/// end]` (inclusive, UTC date of `created_at`), oldest first —
/// the stock moves the COGS journal values.
pub async fn load_cogs_entries(
    pool: &AnyPool,
    store_id: Uuid,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<InventoryLedgerEntry>, AccountingError> {
    let entries = load_inventory_entries_for_store(pool, store_id).await?;
    Ok(entries
        .into_iter()
        .filter(|entry| {
            (entry.reason_type == "sale" || entry.reason_type == "return")
                && entry.created_at.date_naive() >= start
                && entry.created_at.date_naive() <= end
        })
        .collect())
}

/// Render one journal for a store over `[start, end]` as a
/// downloadable file: returns `(file_name, body)`. `store_code`
/// names the journal lines (the IIF `NAME` column). `start > end`
/// is refused rather than silently exporting nothing.
pub async fn export_journal(
    pool: &AnyPool,
    store_id: Uuid,
    store_code: &str,
    journal: AccountingJournal,
    format: ExportFormat,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<(String, String), AccountingError> {
    if start > end {
        return Err(AccountingError::InvalidInput(format!(
            "journal export start {start} is after end {end}"
        )));
    }
    let accounts = IifAccounts::default();
    let file_name = journal_file_name(journal, format, start, end);
    let body = match journal {
        AccountingJournal::DailySales | AccountingJournal::Tax => {
            let aggregates = load_daily_sales_aggregates(pool, store_id, start, end).await?;
            let mut entries: Vec<JournalEntry> = Vec::new();
            for agg in &aggregates {
                let entry = match journal {
                    AccountingJournal::DailySales => {
                        daily_sales_journal_entry(agg, &accounts, store_code)?
                    }
                    _ => tax_journal_entry(agg, &accounts, store_code)?,
                };
                if let Some(entry) = entry {
                    entries.push(entry);
                }
            }
            render_journal(&entries, format)
        }
        AccountingJournal::ArPayments => {
            let payments = load_ar_payments(pool, store_id, start, end).await?;
            match format {
                ExportFormat::Csv => crate::csv::export_ar_ledger_csv(&payments),
                ExportFormat::Iif => crate::iif::export_ar_ledger_iif(&payments, &accounts),
            }
        }
        AccountingJournal::Cogs => {
            let cogs_entries = load_cogs_entries(pool, store_id, start, end).await?;
            let mut entries: Vec<JournalEntry> = Vec::new();
            for date in entry_dates(&cogs_entries) {
                if let Some(entry) = cogs_journal_entry(date, &cogs_entries, &accounts, store_code)?
                {
                    entries.push(entry);
                }
            }
            render_journal(&entries, format)
        }
    };
    Ok((file_name, body))
}

/// Render balanced journal entries as CSV or IIF.
fn render_journal(entries: &[JournalEntry], format: ExportFormat) -> String {
    match format {
        ExportFormat::Csv => crate::csv::export_journal_csv(entries),
        ExportFormat::Iif => crate::iif::export_journal_iif(entries),
    }
}

fn ar_entry_from_row(row: &sqlx::any::AnyRow) -> Result<ArLedgerEntry, AccountingError> {
    let text = |name: &str| -> Result<String, AccountingError> {
        row.try_get::<String, _>(name)
            .map_err(|e| AccountingError::InvalidInput(format!("ar_ledger.{name}: {e}")))
    };
    let opt_text = |name: &str| -> Result<Option<String>, AccountingError> {
        row.try_get::<Option<String>, _>(name)
            .map_err(|e| AccountingError::InvalidInput(format!("ar_ledger.{name}: {e}")))
    };
    let uuid = |name: &str| -> Result<Uuid, AccountingError> {
        Uuid::from_str(&text(name)?)
            .map_err(|_| AccountingError::InvalidInput(format!("ar_ledger.{name} is not a UUID")))
    };
    let opt_uuid = |name: &str| -> Result<Option<Uuid>, AccountingError> {
        match opt_text(name)? {
            Some(value) => Ok(Some(Uuid::from_str(&value).map_err(|_| {
                AccountingError::InvalidInput(format!("ar_ledger.{name} is not a UUID: {value}"))
            })?)),
            None => Ok(None),
        }
    };
    Ok(ArLedgerEntry {
        id: uuid("id")?,
        org_id: uuid("org_id")?,
        store_id: uuid("store_id")?,
        customer_id: uuid("customer_id")?,
        job_id: opt_uuid("job_id")?,
        entry_type: text("entry_type")?,
        reference_type: text("reference_type")?,
        reference_id: uuid("reference_id")?,
        amount: Decimal::from_str(&text("amount")?).map_err(|_| {
            AccountingError::InvalidInput("ar_ledger.amount is not a decimal".to_string())
        })?,
        due_date: match opt_text("due_date")? {
            Some(value) => Some(NaiveDate::from_str(&value).map_err(|_| {
                AccountingError::InvalidInput(format!("ar_ledger.due_date is not a date: {value}"))
            })?),
            None => None,
        },
        statement_id: opt_uuid("statement_id")?,
        created_at: DateTime::parse_from_rfc3339(&text("created_at")?)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| {
                AccountingError::InvalidInput(
                    "ar_ledger.created_at is not an RFC 3339 timestamp".to_string(),
                )
            })?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use df_db::Dialect;
    use df_db::models::Organization;

    #[tokio::test]
    async fn load_ar_entries_for_store_reads_the_ledger() {
        let pool = df_db::connect("sqlite::memory:").await.unwrap();
        df_db::migrate(&pool, Dialect::Sqlite).await.unwrap();
        let org_id = Uuid::from_u128(0x2000);
        let store_id = Uuid::from_u128(0x1000);
        df_db::insert_organization(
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
        let entry = ArLedgerEntry {
            id: Uuid::from_u128(0x1),
            org_id,
            store_id,
            customer_id: Uuid::from_u128(0x4000),
            job_id: None,
            entry_type: "charge".to_string(),
            reference_type: "transaction".to_string(),
            reference_id: Uuid::from_u128(0x5000),
            amount: Decimal::from_str("1200.0000").unwrap(),
            due_date: Some(NaiveDate::from_str("2026-12-05").unwrap()),
            statement_id: None,
            created_at: DateTime::parse_from_rfc3339("2026-11-05T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        df_db::insert_ar_entry(&pool, &entry).await.unwrap();
        let loaded = load_ar_entries_for_store(&pool, store_id).await.unwrap();
        assert_eq!(loaded, vec![entry]);
        // Another store sees nothing.
        assert!(
            load_ar_entries_for_store(&pool, Uuid::from_u128(0x1001))
                .await
                .unwrap()
                .is_empty()
        );
    }

    // --- journal exports (post-v1.3.0 roadmap item 2) ------------------------

    fn dt(day: u32) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&format!("2026-11-{day:02}T10:00:00Z"))
            .unwrap()
            .with_timezone(&Utc)
    }

    async fn journal_pool() -> (df_db::AnyPool, Uuid, Uuid) {
        let pool = df_db::connect("sqlite::memory:").await.unwrap();
        df_db::migrate(&pool, Dialect::Sqlite).await.unwrap();
        let org_id = Uuid::from_u128(0x2000);
        let store_id = Uuid::from_u128(0x1000);
        df_db::insert_organization(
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
        df_db::insert_store(
            &pool,
            &df_db::models::Store {
                id: store_id,
                org_id,
                code: "MAIN".to_string(),
                name: "Main Store".to_string(),
                country_code: "US".to_string(),
                region_code: "CA".to_string(),
                postal_code: "90210".to_string(),
                currency: "USD".to_string(),
                tax_zone_id: Uuid::now_v7(),
                timezone: "America/Los_Angeles".to_string(),
                is_warehouse: false,
            },
        )
        .await
        .unwrap();
        (pool, org_id, store_id)
    }

    /// Spec for one [`sale_tx`] helper transaction; unspecified
    /// money fields default to zero, `doc_type` to `"sale"`,
    /// `status` to `"completed"`, `day` to 5.
    #[derive(Debug, Clone, Copy)]
    struct SaleSpec {
        id: u128,
        day: u32,
        doc_type: &'static str,
        status: &'static str,
        subtotal: &'static str,
        tax: &'static str,
        eco: &'static str,
        grand: &'static str,
    }

    impl Default for SaleSpec {
        fn default() -> Self {
            SaleSpec {
                id: 0,
                day: 5,
                doc_type: "sale",
                status: "completed",
                subtotal: "0",
                tax: "0",
                eco: "0",
                grand: "0",
            }
        }
    }

    fn sale_tx(org_id: Uuid, store_id: Uuid, spec: SaleSpec) -> df_db::models::Transaction {
        df_db::models::Transaction {
            id: Uuid::from_u128(spec.id),
            org_id,
            store_id,
            till_session_id: None,
            doc_number: format!("TX-{}", spec.id),
            doc_type: spec.doc_type.to_string(),
            status: spec.status.to_string(),
            customer_id: None,
            job_id: None,
            po_number: None,
            salesperson_id: None,
            cashier_id: None,
            currency: "USD".to_string(),
            subtotal: Decimal::from_str(spec.subtotal).unwrap(),
            tax_total: Decimal::from_str(spec.tax).unwrap(),
            eco_fee_total: Decimal::from_str(spec.eco).unwrap(),
            pos_fee_total: Decimal::ZERO,
            grand_total: Decimal::from_str(spec.grand).unwrap(),
            deposit_paid: Decimal::ZERO,
            fulfillment_mode: "counter".to_string(),
            scheduled_at: None,
            completed_at: Some(dt(spec.day)),
            created_at: dt(spec.day),
            job_name: None,
        }
    }

    async fn seed_journal_sales(pool: &df_db::AnyPool, org_id: Uuid, store_id: Uuid) {
        // Nov 5: a $200 cash sale and a $100 charge sale; a draft
        // sale and a Nov 20 sale are both out of the Nov 5 export.
        let cash = sale_tx(
            org_id,
            store_id,
            SaleSpec {
                id: 1,
                subtotal: "200.0000",
                tax: "14.6088",
                eco: "1.5000",
                grand: "216.1088",
                ..Default::default()
            },
        );
        let charge = sale_tx(
            org_id,
            store_id,
            SaleSpec {
                id: 2,
                subtotal: "100.0000",
                tax: "7.2500",
                eco: "0.7500",
                grand: "108.0000",
                ..Default::default()
            },
        );
        let draft = sale_tx(
            org_id,
            store_id,
            SaleSpec {
                id: 3,
                status: "draft",
                subtotal: "999.0000",
                grand: "999.0000",
                ..Default::default()
            },
        );
        let later = sale_tx(
            org_id,
            store_id,
            SaleSpec {
                id: 4,
                day: 20,
                subtotal: "50.0000",
                tax: "3.6250",
                grand: "53.6250",
                ..Default::default()
            },
        );
        for tx in [cash, charge, draft, later] {
            df_db::insert_transaction(pool, &tx).await.unwrap();
        }
        df_db::insert_payment(
            pool,
            &df_db::models::PaymentRow {
                id: Uuid::from_u128(0x9001),
                transaction_id: Uuid::from_u128(2),
                tender: "charge_account".to_string(),
                amount: Decimal::from_str("108.0000").unwrap(),
                reference: String::new(),
                authorization: None,
                created_at: dt(5),
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn export_journal_daily_sales_csv_and_iif() {
        let (pool, org_id, store_id) = journal_pool().await;
        seed_journal_sales(&pool, org_id, store_id).await;
        let start = NaiveDate::from_ymd_opt(2026, 11, 5).unwrap();
        let (name, csv) = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::DailySales,
            ExportFormat::Csv,
            start,
            start,
        )
        .await
        .unwrap();
        assert_eq!(name, "daily-sales-2026-11-05-to-2026-11-05.csv");
        // One entry, five lines: the draft and the Nov 20 sale are out.
        let entries = crate::parse_journal_csv(&csv).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].lines.len(), 5);
        assert!(entries[0].is_balanced());
        assert!(csv.contains("Undeposited Funds,MAIN,216.1088"));
        assert!(csv.contains("Accounts Receivable,MAIN,108.0000"));
        assert!(csv.contains("Sales Income,MAIN,-300.0000"));
        assert!(csv.contains("Tax Payable,MAIN,-21.8588"));
        assert!(csv.contains("Eco Fee Payable,MAIN,-2.2500"));

        let (name, iif) = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::DailySales,
            ExportFormat::Iif,
            start,
            start,
        )
        .await
        .unwrap();
        assert_eq!(name, "daily-sales-2026-11-05-to-2026-11-05.iif");
        let parsed = crate::parse_iif_transactions(&iif).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].trns_type, "GENERAL JOURNAL");
        assert_eq!(parsed[0].splits.len(), 4);
    }

    #[tokio::test]
    async fn export_journal_tax_is_the_collected_tax_slice() {
        let (pool, org_id, store_id) = journal_pool().await;
        seed_journal_sales(&pool, org_id, store_id).await;
        let start = NaiveDate::from_ymd_opt(2026, 11, 5).unwrap();
        let (_, csv) = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::Tax,
            ExportFormat::Csv,
            start,
            start,
        )
        .await
        .unwrap();
        let entries = crate::parse_journal_csv(&csv).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_balanced());
        assert!(csv.contains("Undeposited Funds,MAIN,14.6088"));
        assert!(csv.contains("Accounts Receivable,MAIN,7.2500"));
        assert!(csv.contains("Tax Payable,MAIN,-21.8588"));
        // No sales-income line in the tax journal.
        assert!(!csv.contains("Sales Income"));
    }

    #[tokio::test]
    async fn export_journal_ar_payments_filters_to_payments() {
        let (pool, org_id, store_id) = journal_pool().await;
        let mk = |id: u128, entry_type: &str, amount: &str| ArLedgerEntry {
            id: Uuid::from_u128(id),
            org_id,
            store_id,
            customer_id: Uuid::from_u128(0x4000),
            job_id: None,
            entry_type: entry_type.to_string(),
            reference_type: "transaction".to_string(),
            reference_id: Uuid::from_u128(0x5000),
            amount: Decimal::from_str(amount).unwrap(),
            due_date: None,
            statement_id: None,
            created_at: dt(5),
        };
        df_db::insert_ar_entry(&pool, &mk(1, "charge", "108.0000"))
            .await
            .unwrap();
        df_db::insert_ar_entry(&pool, &mk(2, "payment", "50.0000"))
            .await
            .unwrap();
        let start = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let (_, csv) = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::ArPayments,
            ExportFormat::Csv,
            start,
            end,
        )
        .await
        .unwrap();
        let back = crate::parse_ar_ledger_csv(&csv).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].entry_type, "payment");
        assert_eq!(back[0].amount, Decimal::from_str("50.0000").unwrap());
        let (_, iif) = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::ArPayments,
            ExportFormat::Iif,
            start,
            end,
        )
        .await
        .unwrap();
        let parsed = crate::parse_iif_transactions(&iif).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].trns_type, "PAYMENT");
    }

    #[tokio::test]
    async fn export_journal_cogs_values_sale_moves_only() {
        let (pool, org_id, store_id) = journal_pool().await;
        let mk = |id: u128, reason: &str, delta: &str, cost: &str| InventoryLedgerEntry {
            id: Uuid::from_u128(id),
            org_id,
            store_id,
            product_id: Uuid::from_u128(0x3000),
            lot_number: None,
            delta_on_hand: Decimal::from_str(delta).unwrap(),
            delta_committed: Decimal::ZERO,
            delta_on_order: Decimal::ZERO,
            delta_in_transit: Decimal::ZERO,
            unit_cost: Decimal::from_str(cost).unwrap(),
            reason_type: reason.to_string(),
            reference_id: Uuid::from_u128(0x5000),
            created_at: dt(5),
        };
        for entry in [
            mk(1, "sale", "-2.0000", "50.0000"),
            mk(2, "sale", "-1.0000", "50.0000"),
            mk(3, "po_receive", "10.0000", "50.0000"),
        ] {
            df_db::insert_inventory_delta(&pool, &entry).await.unwrap();
        }
        let start = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let (_, csv) = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::Cogs,
            ExportFormat::Csv,
            start,
            end,
        )
        .await
        .unwrap();
        let entries = crate::parse_journal_csv(&csv).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_balanced());
        assert!(csv.contains("Cost of Goods Sold,MAIN,150.0000"));
        assert!(csv.contains("Inventory Asset,MAIN,-150.0000"));
        let (_, iif) = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::Cogs,
            ExportFormat::Iif,
            start,
            end,
        )
        .await
        .unwrap();
        assert_eq!(crate::parse_iif_transactions(&iif).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn export_journal_rejects_a_reversed_range() {
        let (pool, _, store_id) = journal_pool().await;
        let start = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let err = export_journal(
            &pool,
            store_id,
            "MAIN",
            AccountingJournal::DailySales,
            ExportFormat::Csv,
            start,
            end,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("start 2026-11-30 is after end"));
    }
}
