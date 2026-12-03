//! Finance charges on overdue accounts (decompile feature idea
//! #2, `FrmCustomerFinanceCharge`).
//!
//! Seeds five charge accounts and asserts, through the `Edge`
//! methods the HTTP routes call:
//! * the preview is a dry run (per-account overdue / rate /
//!   would-be charge / skip reason, nothing posted);
//! * a run posts one `finance_charge` ledger entry per overdue
//!   account (account rate wins, else the store default), is
//!   idempotent per statement period, and posts again for a new
//!   period;
//! * the journal lists exactly what the run posted for the month;
//! * the store policy guards (grace days, minimum balance,
//!   minimum assessment, store default rate) are honoured, and a
//!   rate of 0 exempts an account.

use chrono::{NaiveDate, TimeZone, Utc};
use df_ar::FinanceChargePolicy;
use df_db::models::{ArLedgerEntry, Customer, FinanceChargeSettings, Organization, Store};
use df_domain::{Currency, Money};
use df_edge::{Edge, EdgeConfig};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const CUSTOMER_A: u128 = 0x4001;
const CUSTOMER_B: u128 = 0x4002;
const CUSTOMER_C: u128 = 0x4003;
const CUSTOMER_D: u128 = 0x4004;
const CUSTOMER_E: u128 = 0x4005;

/// As of 2026-10-31: A $500/47d, B $20/47d, C $200/47d,
/// D $100/16d (current), E $900/47d but rate 0 (exempt).
fn customer(id: Uuid, org_id: Uuid, number: &str, rate: Option<&str>) -> Customer {
    Customer {
        id,
        org_id,
        account_number: number.to_string(),
        customer_type: "contractor".to_string(),
        company_name: Some(format!("{number} Painting")),
        first_name: None,
        last_name: None,
        email: None,
        phone: None,
        price_level_id: None,
        salesperson_id: None,
        tax_exempt_cert: None,
        tax_exempt_expires: None,
        charge_enabled: true,
        credit_limit: dec("5000"),
        payment_terms: "NET30".to_string(),
        terms_days: None,
        finance_rate_pct_monthly: rate.map(dec),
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

fn charge_entry(org_id: Uuid, customer_id: Uuid, amount: &str, due: NaiveDate) -> ArLedgerEntry {
    ArLedgerEntry {
        id: Uuid::now_v7(),
        org_id,
        store_id: Uuid::from_u128(STORE_ID),
        customer_id,
        job_id: None,
        entry_type: "charge".to_string(),
        reference_type: "transaction".to_string(),
        reference_id: Uuid::now_v7(),
        amount: dec(amount),
        due_date: Some(due),
        statement_id: None,
        created_at: Utc.with_ymd_and_hms(2026, 8, 15, 0, 0, 0).unwrap(),
    }
}

async fn test_edge() -> Edge {
    let config = EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Test Paint Co".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    };
    let edge = Edge::open(config).await.unwrap();
    let pool = edge.pool();
    df_db::insert_organization(
        pool,
        &Organization {
            id: Uuid::from_u128(ORG_ID),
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
        pool,
        &Store {
            id: Uuid::from_u128(STORE_ID),
            org_id: Uuid::from_u128(ORG_ID),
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
    let org_id = Uuid::from_u128(ORG_ID);
    for (id, number, rate) in [
        (CUSTOMER_A, "C-A", Some("1.5")),
        (CUSTOMER_B, "C-B", Some("1.5")),
        (CUSTOMER_C, "C-C", None),
        (CUSTOMER_D, "C-D", Some("1.5")),
        (CUSTOMER_E, "C-E", Some("0")),
    ] {
        df_db::insert_customer(pool, &customer(Uuid::from_u128(id), org_id, number, rate))
            .await
            .unwrap();
    }
    for (id, amount, due) in [
        (CUSTOMER_A, "500.0000", date(2026, 9, 14)),
        (CUSTOMER_B, "20.0000", date(2026, 9, 14)),
        (CUSTOMER_C, "200.0000", date(2026, 9, 14)),
        (CUSTOMER_D, "100.0000", date(2026, 10, 15)),
        (CUSTOMER_E, "900.0000", date(2026, 9, 14)),
    ] {
        df_db::insert_ar_entry(
            pool,
            &charge_entry(org_id, Uuid::from_u128(id), amount, due),
        )
        .await
        .unwrap();
    }
    edge
}

fn preview_for<'a>(
    preview: &'a [df_edge::ar::FinanceChargePreview],
    account: &str,
) -> &'a df_edge::ar::FinanceChargePreview {
    preview
        .iter()
        .find(|p| p.account_number == account)
        .unwrap_or_else(|| panic!("no preview row for {account}"))
}

async fn finance_charge_entry_count(edge: &Edge) -> usize {
    df_db::list_ar_entries_for_store(edge.pool(), Uuid::from_u128(STORE_ID))
        .await
        .unwrap()
        .iter()
        .filter(|e| e.entry_type == "finance_charge")
        .count()
}

#[tokio::test]
async fn preview_is_a_dry_run() {
    let edge = test_edge().await;
    let as_of = date(2026, 10, 31);
    let policy = FinanceChargePolicy::default();
    let preview = edge.preview_finance_charges(as_of, &policy).await.unwrap();
    assert_eq!(preview.len(), 5);

    let a = preview_for(&preview, "C-A");
    assert!(a.skipped_reason.is_none());
    assert_eq!(
        a.overdue_balance,
        Money::from_str_amount("500.0000", Currency::Usd).unwrap()
    );
    assert_eq!(
        a.amount,
        Money::from_str_amount("7.5000", Currency::Usd).unwrap()
    );

    // B: $20 overdue at 1.5% = $0.30 — posts under the default policy.
    let b = preview_for(&preview, "C-B");
    assert!(b.skipped_reason.is_none());
    assert_eq!(
        b.amount,
        Money::from_str_amount("0.3000", Currency::Usd).unwrap()
    );

    // C sets no own rate, so the store default (1.5%) applies.
    let c = preview_for(&preview, "C-C");
    assert!(c.skipped_reason.is_none());
    assert_eq!(c.rate_pct, dec("1.5"));
    assert_eq!(
        c.amount,
        Money::from_str_amount("3.0000", Currency::Usd).unwrap()
    );

    // D is current (16 days past due) — nothing to charge.
    let d = preview_for(&preview, "C-D");
    assert_eq!(
        d.amount,
        Money::from_str_amount("0.0000", Currency::Usd).unwrap()
    );
    assert!(
        d.skipped_reason
            .as_deref()
            .unwrap()
            .contains("no overdue balance")
    );

    // E set its rate to 0 — exempt.
    let e = preview_for(&preview, "C-E");
    assert!(
        e.skipped_reason
            .as_deref()
            .unwrap()
            .contains("no finance rate")
    );

    // And the preview posted nothing.
    assert_eq!(finance_charge_entry_count(&edge).await, 0);
}

#[tokio::test]
async fn run_posts_once_then_is_a_noop_and_journals() {
    let edge = test_edge().await;
    let as_of = date(2026, 10, 31);
    let policy = FinanceChargePolicy::default();

    let run = edge.run_finance_charges(as_of, &policy).await.unwrap();
    assert_eq!(run.period_start, date(2026, 10, 1));
    assert_eq!(run.period_end, date(2026, 10, 31));
    assert_eq!(run.posted.len(), 3);
    assert_eq!(run.skipped, 2);
    let total: Decimal = run.posted.iter().map(|p| p.amount.amount()).sum();
    assert_eq!(total, dec("10.8000"));
    assert_eq!(finance_charge_entry_count(&edge).await, 3);

    // The journal for October lists exactly what the run posted.
    let journal = edge
        .finance_charge_journal(date(2026, 10, 1), date(2026, 10, 31))
        .await
        .unwrap();
    assert_eq!(journal.len(), 3);
    let mut accounts: Vec<&str> = journal.iter().map(|j| j.account_number.as_str()).collect();
    accounts.sort_unstable();
    assert_eq!(accounts, ["C-A", "C-B", "C-C"]);
    let journal_total: Decimal = journal.iter().map(|j| j.amount.amount()).sum();
    assert_eq!(journal_total, dec("10.8000"));
    assert!(journal.iter().all(|j| j.period_start == date(2026, 10, 1)));

    // Re-running the same month posts nothing: the period key
    // finds the existing entries.
    let rerun = edge.run_finance_charges(as_of, &policy).await.unwrap();
    assert_eq!(rerun.posted.len(), 0);
    assert_eq!(rerun.skipped, 5);
    assert_eq!(finance_charge_entry_count(&edge).await, 3);

    // A new period posts again — the October finance charges
    // themselves are only 30 days past due on Nov 30, so they do
    // not compound into November's overdue balance. D's $100
    // charge (due Oct 15) is 46 days past due by now, so it joins
    // the run too: A $7.50 + B $0.30 + C $3.00 + D $1.50.
    let november = edge
        .run_finance_charges(date(2026, 11, 30), &policy)
        .await
        .unwrap();
    assert_eq!(november.posted.len(), 4);
    let november_total: Decimal = november.posted.iter().map(|p| p.amount.amount()).sum();
    assert_eq!(november_total, dec("12.3000"));
}

#[tokio::test]
async fn store_policy_guards_apply() {
    let edge = test_edge().await;
    // No row yet: blank settings, built-in defaults.
    let settings = edge.finance_charge_settings().await.unwrap();
    assert_eq!(settings.default_rate_pct_monthly, None);
    let policy = edge.finance_charge_policy(None).await.unwrap();
    assert_eq!(policy, FinanceChargePolicy::default());

    // Save the store policy: 2%/month, 20 grace days, $25 minimum
    // balance, $1 minimum assessment.
    df_db::upsert_finance_charge_settings(
        edge.pool(),
        &FinanceChargeSettings {
            store_id: Uuid::from_u128(STORE_ID),
            default_rate_pct_monthly: Some(dec("2.0")),
            grace_days: Some(20),
            min_balance: Some(dec("25")),
            min_assessment: Some(dec("1")),
            description: Some("Finance charge 2% per month".to_string()),
        },
    )
    .await
    .unwrap();
    let saved = edge.finance_charge_settings().await.unwrap();
    assert_eq!(saved.default_rate_pct_monthly, Some(dec("2.0")));
    assert_eq!(saved.grace_days, Some(20));
    assert_eq!(
        saved.description.as_deref(),
        Some("Finance charge 2% per month")
    );

    let policy = edge.finance_charge_policy(None).await.unwrap();
    assert_eq!(policy.default_rate_pct, dec("2.0"));
    assert_eq!(policy.grace_days, 20);
    assert_eq!(policy.min_balance, dec("25"));
    assert_eq!(policy.min_assessment, dec("1"));

    // As of Oct 31 the charges are 47 days past due — inside the
    // 30 + 20 grace days, so nobody is overdue yet.
    let preview = edge
        .preview_finance_charges(date(2026, 10, 31), &policy)
        .await
        .unwrap();
    assert!(
        preview.iter().all(|p| p.skipped_reason.is_some()),
        "grace days should skip every account: {preview:?}"
    );

    // As of Nov 30 the same charges are 77 days past due: A ($500
    // at its own 1.5% = $7.50 — the account rate wins over the
    // store default) and C ($200 at the 2% store default = $4)
    // post; B ($20) is below the $25 minimum balance.
    let preview = edge
        .preview_finance_charges(date(2026, 11, 30), &policy)
        .await
        .unwrap();
    let a = preview_for(&preview, "C-A");
    assert!(a.skipped_reason.is_none());
    assert_eq!(
        a.amount,
        Money::from_str_amount("7.5000", Currency::Usd).unwrap()
    );
    let b = preview_for(&preview, "C-B");
    assert!(
        b.skipped_reason
            .as_deref()
            .unwrap()
            .contains("minimum balance")
    );
    let c = preview_for(&preview, "C-C");
    assert!(c.skipped_reason.is_none());
    assert_eq!(
        c.amount,
        Money::from_str_amount("4.0000", Currency::Usd).unwrap()
    );

    let run = edge
        .run_finance_charges(date(2026, 11, 30), &policy)
        .await
        .unwrap();
    assert_eq!(run.posted.len(), 2);
    assert_eq!(run.skipped, 3);

    // Minimum assessment: a $40 overdue balance at 2% is $0.80,
    // below the $1 floor, so it is skipped, not posted smaller.
    let policy_small = FinanceChargePolicy {
        min_assessment: dec("1"),
        ..FinanceChargePolicy::default()
    };
    let preview = edge
        .preview_finance_charges(date(2026, 10, 31), &policy_small)
        .await
        .unwrap();
    let b = preview_for(&preview, "C-B");
    assert!(
        b.skipped_reason
            .as_deref()
            .unwrap()
            .contains("minimum assessment")
    );
}
