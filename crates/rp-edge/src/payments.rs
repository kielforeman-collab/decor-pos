//! Payment provider shapes (Phase 1, v0.2).
//!
//! Re-exports of the real [`rp_payments`] crate: the placeholder
//! copies that used to live here were deleted in the Phase 1
//! integration and `rp-edge` now depends on `rp-payments` directly.
//! [`PaymentProvider`] uses the boxed-future form (a literal
//! `async fn` in a trait is not dyn-compatible in Rust 1.99), so
//! `&dyn PaymentProvider` works everywhere; callers still write
//! `provider.authorize(&req).await`.
//!
//! No card data is stored anywhere: a [`PaymentRequest`] carries only
//! an amount, an idempotency key, a tender kind and a surcharge. The
//! provider returns a reference and an authorization token, never a
//! PAN/CVV.

pub use rp_payments::{
    MockTerminal, MonerisTerminal, PaymentError, PaymentProvider, PaymentRequest, PaymentResult,
    PaymentStatus, ProviderInfo, ResolvedTerminalSelection, StripeTerminal, StripeTerminalConfig,
    SurchargeRule, TenderKind, TerminalConfigError, TerminalInstall, TerminalProviderKind,
    compute_surcharge, install_terminal_provider, install_terminal_provider_from_env,
    resolve_terminal_selection, resolve_terminal_selection_from_env, surcharge_rule_for,
    terminal_provider_from_env, terminal_provider_from_selection,
};
