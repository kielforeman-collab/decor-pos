//! Credit-hold report (Wave 4 #16): every customer currently on
//! credit hold (`customers.credit_hold`, present since migration
//! `0001`) for one org, as of one date.
//!
//! The hold flag itself is the only selection criterion — a held
//! customer appears even with no AR entries, a zero balance, or a
//! credit (negative) balance, because the report answers "who is
//! on hold right now", not "who owes money". Non-held customers
//! never appear, however overdue, and neither do held customers
//! of another org. There are no hold-since / hold-reason columns
//! in the schema, so the report carries neither.
//!
//! Money semantics, stated plainly because the columns do not
//! always reconcile with each other:
//!
//! * `balance` is the ledger sum (every `ar_ledger` entry dated
//!   on or before `as_of`, signed) — the same derivation the
//!   Accounts screen shows. It may be negative (credit balance).
//! * `overdue` and the `aging` buckets come from the
//!   allocation-aware open charges ([`rp_ar::open_charges`] +
//!   [`rp_ar::AgingSummary::from_open`] +
//!   [`rp_ar::overdue_balance`]): payments reduce a charge only
//!   through `ar_allocations`, credit memos oldest-first.
//! * An unallocated payment or credit therefore lowers `balance`
//!   without lowering the buckets, so the buckets may sum to
//!   more than `balance`. That gap is real (money received but
//!   not applied), not an error.
//! * `available_credit` is `credit_limit - balance`; while the
//!   hold stands it is informational only — charging is blocked
//!   regardless (see `rp-ar`'s `check_charge`).
//!
//! Rows sort most-overdue first, then largest balance, then
//! account number, so the accounts needing attention are on top
//! and the order is deterministic. Empty comes back as `[]` /
//! zeros, never `null`. All money is [`rp_domain::Money`] —
//! never floats.

use chrono::NaiveDate;
use rp_ar::AgingSummary;
use rp_domain::{Currency, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ReportError;

/// One held customer: identity, contact, credit terms, and the
/// AR position as of the report date.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditHoldRow {
    pub customer_id: Uuid,
    pub account_number: String,
    pub company_name: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub charge_enabled: bool,
    pub credit_limit: Money,
    /// Explicit terms in days; `None` means "parse the customer's
    /// `payment_terms` string" (see `rp-db` `Customer`).
    pub terms_days: Option<i32>,
    /// Ledger-sum balance as of `as_of` (may be negative).
    pub balance: Money,
    /// Allocation-aware overdue open balance (more than 30 days
    /// past due; see module docs for why this can exceed
    /// `balance` when payments sit unallocated).
    pub overdue: Money,
    /// Allocation-aware aging buckets over the open charges.
    pub aging: AgingSummary,
    /// Earliest due date among the open charges, `None` when
    /// nothing is open.
    pub oldest_due_date: Option<NaiveDate>,
    /// `credit_limit - balance` (informational while held).
    pub available_credit: Money,
}

impl CreditHoldRow {
    /// Display name: company when present, else the person's
    /// name, else the account number.
    fn display_name(&self) -> String {
        if let Some(company) = self.company_name.as_deref().filter(|s| !s.is_empty()) {
            return company.to_string();
        }
        let person = [self.first_name.as_deref(), self.last_name.as_deref()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if person.is_empty() {
            self.account_number.clone()
        } else {
            person
        }
    }
}

/// Headline numbers for the report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditHoldSummary {
    /// Customers on credit hold in the org.
    pub count: u32,
    /// Sum of the rows' ledger-sum balances (credit balances
    /// subtract).
    pub total_balance: Money,
    /// Sum of the rows' allocation-aware overdue amounts.
    pub total_overdue: Money,
}

/// Every customer on credit hold for one org as of one date.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditHoldReport {
    pub org_id: Uuid,
    pub as_of: NaiveDate,
    /// Held customers, most overdue first (see module docs).
    pub customers: Vec<CreditHoldRow>,
    pub summary: CreditHoldSummary,
}

impl CreditHoldReport {
    /// Plain-text rendering.
    pub fn render_text(&self) -> String {
        let mut out = format!("Credit hold — org {} — as of {}\n", self.org_id, self.as_of);
        out.push_str(&format!(
            "Summary: {} on hold, total balance {}, total overdue {}\n",
            self.summary.count,
            self.summary.total_balance.amount(),
            self.summary.total_overdue.amount(),
        ));
        if self.customers.is_empty() {
            out.push_str("  (none)\n");
        }
        for row in &self.customers {
            out.push_str(&format!(
                "  {} ({}): balance {}, overdue {}, oldest due {}, limit {}, available {}, contact {}\n",
                row.account_number,
                row.display_name(),
                row.balance.amount(),
                row.overdue.amount(),
                match row.oldest_due_date {
                    Some(date) => date.to_string(),
                    None => "—".to_string(),
                },
                row.credit_limit.amount(),
                row.available_credit.amount(),
                [row.email.as_deref(), row.phone.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" / "),
            ));
        }
        out
    }
}

/// One CSV field: quote when it contains a comma, quote, or newline.
fn csv_field(field: &str) -> String {
    if field.contains([',', '"', '\n']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// The held-customer list as CSV: account, names, contact, terms,
/// balance, overdue, aging buckets, oldest due date, limit and
/// available credit.
pub fn render_credit_hold_csv(report: &CreditHoldReport) -> String {
    let mut out = String::from(
        "account_number,company_name,first_name,last_name,email,phone,charge_enabled,credit_limit,terms_days,balance,overdue,aging_current,aging_31_60,aging_61_90,aging_91_120,aging_over_120,oldest_due_date,available_credit\n",
    );
    for row in &report.customers {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            csv_field(&row.account_number),
            csv_field(row.company_name.as_deref().unwrap_or_default()),
            csv_field(row.first_name.as_deref().unwrap_or_default()),
            csv_field(row.last_name.as_deref().unwrap_or_default()),
            csv_field(row.email.as_deref().unwrap_or_default()),
            csv_field(row.phone.as_deref().unwrap_or_default()),
            row.charge_enabled,
            row.credit_limit.amount(),
            match row.terms_days {
                Some(days) => days.to_string(),
                None => String::new(),
            },
            row.balance.amount(),
            row.overdue.amount(),
            row.aging.current.amount(),
            row.aging.days_31_60.amount(),
            row.aging.days_61_90.amount(),
            row.aging.days_91_120.amount(),
            row.aging.over_120.amount(),
            match row.oldest_due_date {
                Some(date) => date.to_string(),
                None => String::new(),
            },
            row.available_credit.amount(),
        ));
    }
    out
}

/// Compute the credit-hold report for one org as of `as_of`:
/// every customer with `credit_hold` set, with the ledger-sum
/// balance and allocation-aware overdue / aging derived from the
/// entries and allocations dated on or before `as_of`.
pub async fn credit_hold_report(
    pool: &rp_db::AnyPool,
    org_id: Uuid,
    as_of: NaiveDate,
    currency: Currency,
) -> Result<CreditHoldReport, ReportError> {
    let customers = rp_db::list_customers_for_org(pool, org_id).await?;

    let mut rows: Vec<CreditHoldRow> = Vec::new();
    for customer in customers.iter().filter(|c| c.credit_hold) {
        let entries = rp_db::list_ar_entries_for_customer(pool, customer.id).await?;
        let entries: Vec<_> = entries
            .into_iter()
            .filter(|e| e.created_at.date_naive() <= as_of)
            .collect();
        // Ledger-sum balance (Accounts-screen semantics; signed,
        // may be negative).
        let balance: Decimal = entries
            .iter()
            .map(|e| e.amount)
            .fold(Decimal::ZERO, |acc, amount| acc + amount);

        let allocations = rp_db::list_allocations_for_customer(pool, customer.id).await?;
        let domain_entries: Vec<rp_ar::LedgerEntry> =
            entries.iter().map(rp_db::ledger_entry_to_domain).collect();
        let domain_allocations: Vec<rp_ar::Allocation> = allocations
            .iter()
            .filter(|a| a.created_at.date_naive() <= as_of)
            .map(rp_db::allocation_to_domain)
            .collect();
        let open = rp_ar::open_charges(&domain_entries, &domain_allocations);
        let aging = AgingSummary::from_open(&open, as_of, currency);
        let overdue = rp_ar::overdue_balance(&open, as_of, currency);
        let oldest_due_date = open.iter().map(|c| c.due_date).min();

        rows.push(CreditHoldRow {
            customer_id: customer.id,
            account_number: customer.account_number.clone(),
            company_name: customer.company_name.clone(),
            first_name: customer.first_name.clone(),
            last_name: customer.last_name.clone(),
            email: customer.email.clone(),
            phone: customer.phone.clone(),
            charge_enabled: customer.charge_enabled,
            credit_limit: Money::new(customer.credit_limit, currency),
            terms_days: customer.terms_days,
            balance: Money::new(balance, currency),
            overdue,
            aging,
            oldest_due_date,
            available_credit: Money::new(customer.credit_limit - balance, currency),
        });
    }

    // Most overdue first, then largest balance, then account
    // number for a deterministic order.
    rows.sort_by(|a, b| {
        b.overdue
            .amount()
            .cmp(&a.overdue.amount())
            .then(b.balance.amount().cmp(&a.balance.amount()))
            .then(a.account_number.cmp(&b.account_number))
    });

    let total_balance: Decimal = rows
        .iter()
        .map(|r| r.balance.amount())
        .fold(Decimal::ZERO, |acc, amount| acc + amount);
    let total_overdue: Decimal = rows
        .iter()
        .map(|r| r.overdue.amount())
        .fold(Decimal::ZERO, |acc, amount| acc + amount);

    Ok(CreditHoldReport {
        org_id,
        as_of,
        summary: CreditHoldSummary {
            count: rows.len() as u32,
            total_balance: Money::new(total_balance, currency),
            total_overdue: Money::new(total_overdue, currency),
        },
        customers: rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_pool;
    use chrono::{Datelike, TimeZone, Utc};
    use rp_db::models::{ArAllocation, ArLedgerEntry, Customer, Organization, Store};
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    async fn seed_org_store(pool: &rp_db::AnyPool, org_id: Uuid, store_id: Uuid) {
        rp_db::insert_organization(
            pool,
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
        rp_db::insert_store(
            pool,
            &Store {
                id: store_id,
                org_id,
                code: format!("MAIN-{}", org_id.as_u128() & 0xffff),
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
    }

    async fn seed_customer(
        pool: &rp_db::AnyPool,
        org_id: Uuid,
        id: u128,
        account: &str,
        credit_hold: bool,
    ) -> Uuid {
        let customer_id = Uuid::from_u128(id);
        rp_db::insert_customer(
            pool,
            &Customer {
                id: customer_id,
                org_id,
                account_number: account.to_string(),
                customer_type: "contractor".to_string(),
                company_name: Some(format!("{account} Painting")),
                first_name: Some("Pat".to_string()),
                last_name: Some("Painter".to_string()),
                email: Some(format!("{}@example.com", account.to_lowercase())),
                phone: Some("604-555-0100".to_string()),
                price_level_id: None,
                salesperson_id: None,
                tax_exempt_cert: None,
                tax_exempt_expires: None,
                charge_enabled: true,
                credit_limit: dec("5000.0000"),
                payment_terms: "NET30".to_string(),
                terms_days: Some(30),
                finance_rate_pct_monthly: None,
                credit_hold,
                require_po_number: false,
                require_job_name: false,
                portal_enabled: false,
                address_line1: None,
                address_line2: None,
                city: None,
                province: None,
                postal_code: None,
                notes: None,
            },
        )
        .await
        .unwrap();
        customer_id
    }

    /// Insert one AR entry; returns its id (for allocations).
    #[allow(clippy::too_many_arguments)]
    async fn entry(
        pool: &rp_db::AnyPool,
        org_id: Uuid,
        store_id: Uuid,
        customer_id: Uuid,
        entry_type: &str,
        amount: &str,
        due: Option<NaiveDate>,
        created: NaiveDate,
    ) -> Uuid {
        let id = Uuid::now_v7();
        rp_db::insert_ar_entry(
            pool,
            &ArLedgerEntry {
                id,
                org_id,
                store_id,
                customer_id,
                job_id: None,
                entry_type: entry_type.to_string(),
                reference_type: "transaction".to_string(),
                reference_id: Uuid::now_v7(),
                amount: dec(amount),
                due_date: due,
                statement_id: None,
                created_at: Utc
                    .with_ymd_and_hms(created.year(), created.month(), created.day(), 12, 0, 0)
                    .unwrap(),
            },
        )
        .await
        .unwrap();
        id
    }

    async fn allocate(
        pool: &rp_db::AnyPool,
        payment_id: Uuid,
        charge_id: Uuid,
        amount: &str,
        created: NaiveDate,
    ) {
        rp_db::insert_ar_allocation(
            pool,
            &ArAllocation {
                id: Uuid::now_v7(),
                payment_entry_id: payment_id,
                charge_entry_id: charge_id,
                allocated_amount: dec(amount),
                created_at: Utc
                    .with_ymd_and_hms(created.year(), created.month(), created.day(), 12, 0, 0)
                    .unwrap(),
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn credit_hold_lists_held_only_with_allocation_aware_overdue() {
        let pool = test_pool().await;
        let org_id = Uuid::from_u128(0x2000);
        let store_id = Uuid::from_u128(0x1000);
        let other_org_id = Uuid::from_u128(0x2001);
        let other_store_id = Uuid::from_u128(0x1001);
        seed_org_store(&pool, org_id, store_id).await;
        seed_org_store(&pool, other_org_id, other_store_id).await;
        let as_of = date(2026, 12, 2);

        // HELD-BIG: 2000 charge due Oct 1 — fully overdue, sorts first.
        let big = seed_customer(&pool, org_id, 0x4000, "HELD-BIG", true).await;
        entry(
            &pool,
            org_id,
            store_id,
            big,
            "charge",
            "2000.0000",
            Some(date(2026, 10, 1)),
            date(2026, 9, 1),
        )
        .await;
        // HELD-PART: 1000 charge due Sep 1, 400 payment allocated
        // against it — balance and overdue both drop to 600.
        let part = seed_customer(&pool, org_id, 0x4001, "HELD-PART", true).await;
        let charge = entry(
            &pool,
            org_id,
            store_id,
            part,
            "charge",
            "1000.0000",
            Some(date(2026, 9, 1)),
            date(2026, 8, 1),
        )
        .await;
        let payment = entry(
            &pool,
            org_id,
            store_id,
            part,
            "payment",
            "-400.0000",
            None,
            date(2026, 10, 15),
        )
        .await;
        allocate(&pool, payment, charge, "400.0000", date(2026, 10, 15)).await;
        // HELD-NONE: on hold, no entries at all — still listed.
        seed_customer(&pool, org_id, 0x4002, "HELD-NONE", true).await;
        // HELD-ZERO: charge fully paid via allocation — zero
        // balance, still listed.
        let zero = seed_customer(&pool, org_id, 0x4003, "HELD-ZERO", true).await;
        let zcharge = entry(
            &pool,
            org_id,
            store_id,
            zero,
            "charge",
            "100.0000",
            Some(date(2026, 10, 1)),
            date(2026, 9, 1),
        )
        .await;
        let zpayment = entry(
            &pool,
            org_id,
            store_id,
            zero,
            "payment",
            "-100.0000",
            None,
            date(2026, 9, 20),
        )
        .await;
        allocate(&pool, zpayment, zcharge, "100.0000", date(2026, 9, 20)).await;
        // HELD-CREDIT: unallocated payment only — credit balance,
        // still listed, nothing open.
        let credit = seed_customer(&pool, org_id, 0x4004, "HELD-CREDIT", true).await;
        entry(
            &pool,
            org_id,
            store_id,
            credit,
            "payment",
            "-250.0000",
            None,
            date(2026, 11, 1),
        )
        .await;
        // FREE-OVERDUE: not held, however overdue — excluded.
        let free = seed_customer(&pool, org_id, 0x4005, "FREE-OVERDUE", false).await;
        entry(
            &pool,
            org_id,
            store_id,
            free,
            "charge",
            "9000.0000",
            Some(date(2026, 6, 1)),
            date(2026, 5, 1),
        )
        .await;
        // OTHER-ORG: held, but another org's — excluded.
        let other = seed_customer(&pool, other_org_id, 0x4006, "OTHER-ORG", true).await;
        entry(
            &pool,
            other_org_id,
            other_store_id,
            other,
            "charge",
            "7000.0000",
            Some(date(2026, 6, 1)),
            date(2026, 5, 1),
        )
        .await;

        let report = credit_hold_report(&pool, org_id, as_of, Currency::Usd)
            .await
            .unwrap();
        assert_eq!(report.org_id, org_id);
        assert_eq!(report.as_of, as_of);

        // Held only, overdue desc then balance desc (account
        // number breaks the zero-balance tie).
        let accounts: Vec<&str> = report
            .customers
            .iter()
            .map(|r| r.account_number.as_str())
            .collect();
        assert_eq!(
            accounts,
            [
                "HELD-BIG",
                "HELD-PART",
                "HELD-NONE",
                "HELD-ZERO",
                "HELD-CREDIT"
            ]
        );

        let big_row = &report.customers[0];
        assert_eq!(big_row.balance.amount(), dec("2000.0000"));
        assert_eq!(big_row.overdue.amount(), dec("2000.0000"));
        assert_eq!(big_row.oldest_due_date, Some(date(2026, 10, 1)));
        assert_eq!(big_row.credit_limit.amount(), dec("5000.0000"));
        assert_eq!(big_row.available_credit.amount(), dec("3000.0000"));
        assert_eq!(big_row.terms_days, Some(30));
        assert!(big_row.charge_enabled);
        assert_eq!(big_row.company_name.as_deref(), Some("HELD-BIG Painting"));
        assert_eq!(big_row.email.as_deref(), Some("held-big@example.com"));

        // The allocated payment reduced both balance and overdue
        // (1000 - 400), and the buckets sum to the open amount.
        let part_row = &report.customers[1];
        assert_eq!(part_row.balance.amount(), dec("600.0000"));
        assert_eq!(part_row.overdue.amount(), dec("600.0000"));
        assert_eq!(part_row.oldest_due_date, Some(date(2026, 9, 1)));
        assert_eq!(part_row.aging.total().unwrap().amount(), dec("600.0000"));

        let none_row = &report.customers[2];
        assert_eq!(none_row.balance.amount(), Decimal::ZERO);
        assert_eq!(none_row.overdue.amount(), Decimal::ZERO);
        assert_eq!(none_row.oldest_due_date, None);
        assert_eq!(none_row.available_credit.amount(), dec("5000.0000"));

        let zero_row = &report.customers[3];
        assert_eq!(zero_row.balance.amount(), dec("0.0000"));
        assert_eq!(zero_row.overdue.amount(), Decimal::ZERO);
        assert_eq!(zero_row.oldest_due_date, None);

        let credit_row = &report.customers[4];
        assert_eq!(credit_row.balance.amount(), dec("-250.0000"));
        assert_eq!(credit_row.overdue.amount(), Decimal::ZERO);
        assert_eq!(credit_row.aging.total().unwrap().amount(), Decimal::ZERO);
        assert_eq!(credit_row.available_credit.amount(), dec("5250.0000"));

        // Summary: 5 held; balance 2000+600+0+0-250; overdue
        // 2000+600.
        assert_eq!(report.summary.count, 5);
        assert_eq!(report.summary.total_balance.amount(), dec("2350.0000"));
        assert_eq!(report.summary.total_overdue.amount(), dec("2600.0000"));

        let text = report.render_text();
        assert!(text.contains("HELD-BIG"));
        assert!(text.contains("HELD-CREDIT"));
        assert!(!text.contains("FREE-OVERDUE"));
        let csv = render_credit_hold_csv(&report);
        assert!(csv.starts_with("account_number,company_name,"));
        assert!(csv.contains("HELD-PART"));
        assert!(csv.contains("held-part@example.com"));
        assert!(!csv.contains("OTHER-ORG"));
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["customers"].as_array().unwrap().len(), 5);
        assert_eq!(json["customers"][0]["balance"]["amount"], "2000.0000");
        assert_eq!(json["summary"]["count"], 5);
    }

    #[tokio::test]
    async fn credit_hold_empty_org_is_empty_not_null() {
        let pool = test_pool().await;
        let org_id = Uuid::from_u128(0x2000);
        seed_org_store(&pool, org_id, Uuid::from_u128(0x1000)).await;
        // A non-held customer alone does not make a report.
        seed_customer(&pool, org_id, 0x4000, "FREE-1", false).await;
        let report = credit_hold_report(&pool, org_id, date(2026, 12, 2), Currency::Usd)
            .await
            .unwrap();
        assert!(report.customers.is_empty());
        assert_eq!(report.summary.count, 0);
        assert_eq!(report.summary.total_balance.amount(), Decimal::ZERO);
        assert_eq!(report.summary.total_overdue.amount(), Decimal::ZERO);
        assert!(report.render_text().contains("(none)"));
    }
}
