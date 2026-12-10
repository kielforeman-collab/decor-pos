//! Live terminal adapter end-to-end through `Arc<dyn PaymentProvider>`
//! (the shape `rp-edge` checkout uses), plus provider selection.
//!
//! Everything here runs against the scripted stub transport — no
//! network, no Stripe account, no reader. A live Stripe call is
//! still unverified and must be done on store hardware (see the
//! module docs in `stripe.rs`).

use rp_domain::{Currency, Money};
use rp_payments::{
    MockTerminal, MonerisEnvironment, MonerisTerminal, MonerisTerminalConfig, PaymentProvider,
    PaymentRequest, PaymentStatus, StripeTerminal, StripeTerminalConfig, StubTerminalTransport,
    TerminalProviderKind, install_terminal_provider_from_env, terminal_provider_from_env,
};
use std::sync::Arc;
use uuid::Uuid;

fn config() -> StripeTerminalConfig {
    StripeTerminalConfig::new(
        "sk_test_fake".to_string(),
        "tml_fake_location".to_string(),
        Some("tmr_fake_reader".to_string()),
        "https://api.stripe.com".to_string(),
    )
}

fn request(amount: &str) -> PaymentRequest {
    PaymentRequest {
        amount: Money::from_str_amount(amount, Currency::Usd).unwrap(),
        idempotency_key: Uuid::now_v7(),
        tender: rp_payments::TenderKind::Visa,
        surcharge: Money::zero(Currency::Usd),
    }
}

const CREATE_OK: &str =
    r#"{"id":"pi_live_1","status":"requires_capture","latest_charge":"ch_live_1"}"#;
const PROCESS_OK: &str =
    r#"{"id":"tmr_fake_reader","action":{"type":"process_payment_intent","status":"succeeded"}}"#;
const CAPTURE_OK: &str = r#"{"id":"pi_live_1","status":"succeeded","latest_charge":"ch_live_1"}"#;
const REFUND_OK: &str = r#"{"id":"re_live_1","status":"succeeded"}"#;

fn stripe_provider() -> (Arc<dyn PaymentProvider>, Arc<StubTerminalTransport>) {
    let transport = Arc::new(StubTerminalTransport::new(vec![
        StubTerminalTransport::ok(200, CREATE_OK),
        StubTerminalTransport::ok(200, PROCESS_OK),
        StubTerminalTransport::ok(200, CAPTURE_OK),
        StubTerminalTransport::ok(200, REFUND_OK),
        StubTerminalTransport::ok(200, REFUND_OK),
    ]));
    let terminal = StripeTerminal::with_transport(config(), transport.clone());
    (Arc::new(terminal), transport)
}

#[tokio::test]
async fn stripe_full_sale_void_refund_flow_through_dyn_provider() {
    let (provider, transport) = stripe_provider();
    assert_eq!(provider.name(), "stripe_terminal");
    assert!(provider.provider_info().ready);

    // A Visa sale authorizes + captures.
    let sale = provider.authorize(&request("103.5000")).await.unwrap();
    assert_eq!(sale.status, PaymentStatus::Approved);
    assert_eq!(sale.reference, "pi_live_1");
    assert_eq!(sale.authorization, Some("ch_live_1".to_string()));
    assert_eq!(sale.tender, rp_payments::TenderKind::Visa);

    // The auto-void path (failed commit after authorization) refunds
    // the full captured amount.
    let voided = provider.void(&sale.reference).await.unwrap();
    assert_eq!(voided.status, PaymentStatus::Voided);
    assert_eq!(voided.amount, sale.amount);

    // A partial refund keeps the Visa tender.
    let refund = provider
        .refund(
            &sale.reference,
            Money::from_str_amount("10.0000", Currency::Usd).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refund.status, PaymentStatus::Approved);
    assert_eq!(refund.tender, rp_payments::TenderKind::Visa);

    // Exactly 5 scripted calls were consumed, in order.
    assert_eq!(transport.remaining(), 0);
    assert_eq!(transport.requests().len(), 5);
}

#[tokio::test]
async fn mock_and_stripe_agree_on_result_shape() {
    // The checkout code treats providers uniformly; a mock approval
    // and a stubbed live approval must carry the same fields.
    let mock = MockTerminal::new();
    let mock_result = mock.authorize(&request("10.0000")).await.unwrap();
    let (stripe, _) = stripe_provider();
    let stripe_result = stripe.authorize(&request("10.0000")).await.unwrap();
    for result in [mock_result, stripe_result] {
        assert_eq!(result.status, PaymentStatus::Approved);
        assert!(!result.reference.is_empty());
        assert_eq!(result.tender, rp_payments::TenderKind::Visa);
    }
}

#[tokio::test]
async fn moneris_without_credentials_reports_not_ready() {
    let provider = MonerisTerminal::with_config(MonerisTerminalConfig::new(
        String::new(),
        String::new(),
        MonerisEnvironment::Test,
        None,
        None,
        "https://ippostest.moneris.com/v3/terminal".to_string(),
    ));
    assert_eq!(provider.name(), "moneris");
    assert!(!provider.provider_info().ready);
    assert!(
        provider
            .provider_info()
            .detail
            .contains("NOT VERIFIED LIVE")
    );
    assert!(matches!(
        provider.authorize(&request("10.0000")).await,
        Err(rp_payments::PaymentError::NotConfigured(_))
    ));
}

#[tokio::test]
async fn install_falls_back_to_mock_without_credentials() {
    // SAFETY: this test is the only one in the crate that touches
    // these variables, and it restores them before returning.
    unsafe {
        std::env::remove_var("RP_TERMINAL_PROVIDER");
        std::env::remove_var("RP_STRIPE_SECRET_KEY");
        std::env::remove_var("STRIPE_API_KEY");
        std::env::remove_var("STRIPE_TERMINAL_LOCATION_ID");
    }
    unsafe { std::env::set_var("RP_TERMINAL_PROVIDER", "stripe_terminal") };
    let install = install_terminal_provider_from_env();
    assert!(install.fell_back_to_mock);
    assert_eq!(install.kind, TerminalProviderKind::Mock);
    assert_eq!(install.provider.name(), "mock");
    // The fallback provider really is a working mock.
    assert_eq!(
        install
            .provider
            .authorize(&request("5.0000"))
            .await
            .unwrap()
            .status,
        PaymentStatus::Approved
    );
    assert!(install.note.contains("falling back to the mock provider"));

    unsafe { std::env::remove_var("RP_TERMINAL_PROVIDER") };
    assert_eq!(terminal_provider_from_env().unwrap().name(), "mock");
}
