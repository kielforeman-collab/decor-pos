//! Order deposits on special orders (decompile feature idea #3,
//! `FrmReportingOrderDeposit` / `FrmReportingOrderDepositReconciliation`).
//!
//! Seeds open `doc_type = 'order'` transactions and asserts,
//! through the `Edge` methods the HTTP routes call:
//! * taking a cash deposit records a held deposit, a `payments`
//!   row and the `deposit_paid` sync on the order, and drops the
//!   balance due;
//! * a deposit over the balance due, a zero/negative deposit, a
//!   charge-account deposit, a deposit on a sale, and a deposit on
//!   a completed order are all rejected;
//! * refunding a held deposit flips it to `refunded`, writes a
//!   negative `payments` row and restores the balance due; a card
//!   refund goes back through the provider;
//! * applying a held deposit flips it to `applied` and leaves
//!   `deposit_paid` alone (it still counts toward the order);
//! * a card deposit authorizes through the provider (mock) and a
//!   second refund/apply of the same deposit is rejected;
//! * the reconciliation covers orders with no deposit and totals
//!   the outstanding held liability.

use std::str::FromStr;
use std::sync::Arc;

use chrono::Utc;
use rp_db::models::{Organization, Store, Transaction};
use rp_domain::{Currency, Money};
use rp_edge::{Edge, EdgeConfig, MockTerminal, TenderKind};
use rust_decimal::Decimal;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;

fn order_tx(id: Uuid, doc_number: &str, doc_type: &str, status: &str, total: &str) -> Transaction {
    Transaction {
        id,
        org_id: Uuid::from_u128(ORG_ID),
        store_id: Uuid::from_u128(STORE_ID),
        till_session_id: None,
        doc_number: doc_number.to_string(),
        doc_type: doc_type.to_string(),
        status: status.to_string(),
        customer_id: None,
        job_id: None,
        po_number: None,
        job_name: None,
        salesperson_id: None,
        cashier_id: None,
        currency: "USD".to_string(),
        subtotal: dec(total),
        tax_total: Decimal::ZERO,
        eco_fee_total: Decimal::ZERO,
        pos_fee_total: Decimal::ZERO,
        grand_total: dec(total),
        deposit_paid: Decimal::ZERO,
        fulfillment_mode: "pickup".to_string(),
        scheduled_at: None,
        completed_at: None,
        created_at: Utc::now(),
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
    rp_db::insert_organization(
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
    rp_db::insert_store(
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
    edge
}

async fn seed_order(edge: &Edge, id: Uuid, doc_number: &str, total: &str) {
    rp_db::insert_transaction(
        edge.pool(),
        &order_tx(id, doc_number, "order", "open", total),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn cash_deposit_tracks_against_the_order() {
    let edge = test_edge().await;
    let order_id = Uuid::from_u128(0x3001);
    seed_order(&edge, order_id, "TX-000001", "500").await;

    let deposit = edge
        .take_order_deposit(order_id, dec("100"), TenderKind::Cash, None, None, None)
        .await
        .unwrap();
    assert_eq!(deposit.status, "held");
    assert_eq!(deposit.amount, dec("100"));
    assert_eq!(deposit.tender, "cash");
    assert_eq!(deposit.reference.as_deref(), Some("CASH"));
    assert_eq!(deposit.order_id, order_id);

    // The ledger shows the deposit and the reduced balance due.
    let ledger = edge.order_deposit_ledger(order_id).await.unwrap();
    assert_eq!(ledger.deposits.len(), 1);
    assert_eq!(ledger.held.amount(), dec("100"));
    assert_eq!(ledger.balance_due.amount(), dec("400"));
    assert!(!ledger.fully_deposited);

    // The order row itself carries the synced deposit_paid, and a
    // payments row records the money in.
    let tx = rp_db::get_transaction(edge.pool(), order_id).await.unwrap();
    assert_eq!(tx.deposit_paid, dec("100"));
    let payments = rp_db::list_payments_for_transaction(edge.pool(), order_id)
        .await
        .unwrap();
    assert_eq!(payments.len(), 1);
    assert_eq!(payments[0].amount, dec("100"));
    assert_eq!(payments[0].tender, "cash");

    // The open-orders list shows the same position.
    let open = edge
        .list_open_orders_with_deposits(Uuid::from_u128(STORE_ID))
        .await
        .unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].balance_due.amount(), dec("400"));
    assert_eq!(open[0].order_total, Money::new(dec("500"), Currency::Usd));
}

#[tokio::test]
async fn deposit_guards_reject_over_deposit_and_wrong_targets() {
    let edge = test_edge().await;
    let order_id = Uuid::from_u128(0x3001);
    seed_order(&edge, order_id, "TX-000001", "500").await;
    let sale_id = Uuid::from_u128(0x3002);
    rp_db::insert_transaction(
        edge.pool(),
        &order_tx(sale_id, "TX-000002", "sale", "completed", "50"),
    )
    .await
    .unwrap();
    let done_id = Uuid::from_u128(0x3003);
    rp_db::insert_transaction(
        edge.pool(),
        &order_tx(done_id, "TX-000003", "order", "completed", "50"),
    )
    .await
    .unwrap();

    // Over the balance due.
    assert!(
        edge.take_order_deposit(
            order_id,
            dec("500.0001"),
            TenderKind::Cash,
            None,
            None,
            None
        )
        .await
        .is_err()
    );
    // Zero and negative.
    assert!(
        edge.take_order_deposit(order_id, dec("0"), TenderKind::Cash, None, None, None)
            .await
            .is_err()
    );
    assert!(
        edge.take_order_deposit(order_id, dec("-10"), TenderKind::Cash, None, None, None)
            .await
            .is_err()
    );
    // A deposit is money taken now, not a charge on the tab.
    assert!(
        edge.take_order_deposit(
            order_id,
            dec("10"),
            TenderKind::ChargeAccount,
            None,
            None,
            None
        )
        .await
        .is_err()
    );
    // Not a special order, and not an open order.
    assert!(
        edge.take_order_deposit(sale_id, dec("10"), TenderKind::Cash, None, None, None)
            .await
            .is_err()
    );
    assert!(
        edge.take_order_deposit(done_id, dec("10"), TenderKind::Cash, None, None, None)
            .await
            .is_err()
    );
    // Unknown order.
    assert!(
        edge.take_order_deposit(
            Uuid::from_u128(0x9999),
            dec("10"),
            TenderKind::Cash,
            None,
            None,
            None
        )
        .await
        .is_err()
    );

    // Exactly the balance due is fine, and then the order is fully
    // deposited and takes no more.
    edge.take_order_deposit(order_id, dec("500"), TenderKind::Cash, None, None, None)
        .await
        .unwrap();
    let ledger = edge.order_deposit_ledger(order_id).await.unwrap();
    assert!(ledger.fully_deposited);
    assert_eq!(ledger.balance_due.amount(), dec("0"));
    assert!(
        edge.take_order_deposit(order_id, dec("0.0001"), TenderKind::Cash, None, None, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn refund_restores_the_balance_and_apply_consumes_it() {
    let edge = test_edge().await;
    let order_id = Uuid::from_u128(0x3001);
    seed_order(&edge, order_id, "TX-000001", "500").await;

    let first = edge
        .take_order_deposit(order_id, dec("100"), TenderKind::Cash, None, None, None)
        .await
        .unwrap();
    let second = edge
        .take_order_deposit(
            order_id,
            dec("150"),
            TenderKind::ETransfer,
            Some("ET-77".to_string()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(second.reference.as_deref(), Some("ET-77"));

    // Refund the first: balance due goes back up, deposit_paid
    // drops, and a negative payments row returns the money.
    let refunded = edge
        .refund_order_deposit(order_id, first.id, None)
        .await
        .unwrap();
    assert_eq!(refunded.status, "refunded");
    assert!(refunded.resolved_at.is_some());
    let ledger = edge.order_deposit_ledger(order_id).await.unwrap();
    assert_eq!(ledger.held.amount(), dec("150"));
    assert_eq!(ledger.refunded.amount(), dec("100"));
    assert_eq!(ledger.balance_due.amount(), dec("350"));
    let tx = rp_db::get_transaction(edge.pool(), order_id).await.unwrap();
    assert_eq!(tx.deposit_paid, dec("150"));
    let payments = rp_db::list_payments_for_transaction(edge.pool(), order_id)
        .await
        .unwrap();
    assert_eq!(payments.len(), 3);
    assert!(payments.iter().any(|p| p.amount == dec("-100")));

    // A refunded deposit cannot be refunded or applied again.
    assert!(
        edge.refund_order_deposit(order_id, first.id, None)
            .await
            .is_err()
    );
    assert!(edge.apply_order_deposit(order_id, first.id).await.is_err());

    // Apply the second: still counts toward the order, so
    // deposit_paid does not move.
    let applied = edge.apply_order_deposit(order_id, second.id).await.unwrap();
    assert_eq!(applied.status, "applied");
    let ledger = edge.order_deposit_ledger(order_id).await.unwrap();
    assert_eq!(ledger.applied.amount(), dec("150"));
    assert_eq!(ledger.balance_due.amount(), dec("350"));
    let tx = rp_db::get_transaction(edge.pool(), order_id).await.unwrap();
    assert_eq!(tx.deposit_paid, dec("150"));
    assert!(edge.apply_order_deposit(order_id, second.id).await.is_err());

    // A deposit from another order cannot be refunded through this
    // one.
    let other_id = Uuid::from_u128(0x3002);
    seed_order(&edge, other_id, "TX-000002", "80").await;
    let other = edge
        .take_order_deposit(other_id, dec("80"), TenderKind::Cash, None, None, None)
        .await
        .unwrap();
    assert!(
        edge.refund_order_deposit(order_id, other.id, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn card_deposit_authorizes_and_refunds_through_the_provider() {
    let edge = test_edge().await;
    let terminal = Arc::new(MockTerminal::new());
    edge.set_payment_provider(terminal.clone());
    let order_id = Uuid::from_u128(0x3001);
    seed_order(&edge, order_id, "TX-000001", "500").await;

    let deposit = edge
        .take_order_deposit(order_id, dec("50"), TenderKind::Visa, None, None, None)
        .await
        .unwrap();
    assert_eq!(deposit.status, "held");
    assert_eq!(deposit.reference.as_deref(), Some("mock_1"));
    let ledger = edge.order_deposit_ledger(order_id).await.unwrap();
    assert_eq!(ledger.held.amount(), dec("50"));

    let refunded = edge
        .refund_order_deposit(order_id, deposit.id, None)
        .await
        .unwrap();
    assert_eq!(refunded.status, "refunded");
    assert_eq!(terminal.refunds().len(), 1);
    assert_eq!(terminal.refunds()[0].0, "mock_1");
    assert_eq!(
        terminal.refunds()[0].1,
        Money::new(dec("50"), Currency::Usd)
    );
    let ledger = edge.order_deposit_ledger(order_id).await.unwrap();
    assert_eq!(ledger.balance_due.amount(), dec("500"));
}

#[tokio::test]
async fn reconciliation_totals_the_outstanding_liability() {
    let edge = test_edge().await;
    let store_id = Uuid::from_u128(STORE_ID);
    let order_a = Uuid::from_u128(0x3001);
    seed_order(&edge, order_a, "TX-000001", "500").await;
    let order_b = Uuid::from_u128(0x3002);
    seed_order(&edge, order_b, "TX-000002", "80").await;

    edge.take_order_deposit(order_a, dec("500"), TenderKind::Cash, None, None, None)
        .await
        .unwrap();

    // The deposit list is newest first.
    let ledger_list = edge.list_order_deposits_for_store(store_id).await.unwrap();
    assert_eq!(ledger_list.len(), 1);
    assert_eq!(ledger_list[0].order_id, order_a);

    let recon = edge.order_deposit_reconciliation(store_id).await.unwrap();
    assert_eq!(recon.order_count, 2);
    assert_eq!(recon.orders_with_deposits, 1);
    assert_eq!(recon.orders_without_deposits, 1);
    assert_eq!(recon.fully_deposited_orders, 1);
    assert_eq!(recon.total_order_value, dec("580"));
    assert_eq!(recon.total_held, dec("500"));
    assert_eq!(recon.total_deposited, dec("500"));
    assert_eq!(recon.total_balance_due, dec("80"));
    // The order with no deposit still appears, owing everything.
    let bare = recon.rows.iter().find(|r| r.order_id == order_b).unwrap();
    assert_eq!(bare.balance_due, dec("80"));
    assert!(!bare.has_deposit);
}
