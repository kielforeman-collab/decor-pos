//! `df-payments` — payments for decor-pos (Phase 1, v0.2).
//!
//! Pluggable [`PaymentProvider`] trait using semi-integrated / tokenized
//! flows (spec §1, §6.2). A [`PaymentResult::reference`] is a provider
//! reference or token; [`PaymentResult::authorization`] is an approval
//! code string. This crate never stores, logs, or transmits raw card
//! data — there is no field for it anywhere in this workspace, and
//! `df-api` / `df-db` schemas contain no such columns (spec §8).
//!
//! * [`provider`] — [`PaymentProvider`], [`PaymentRequest`],
//!   [`PaymentResult`], [`TenderKind`], [`PaymentStatus`].
//! * [`surcharge`] — per-tender surcharge rules
//!   ([`compute_surcharge`]) and lookup ([`surcharge_rule_for`]).
//! * [`MockTerminal`] — in-memory provider for tests: approve-all,
//!   decline-all, scripted outcomes, idempotent replays.
//! * [`StandaloneTerminal`] — dumb external terminal: the cashier keys
//!   the amount in by hand; this crate only records reconciliation
//!   entries, with optional manual confirmation.
//! * [`StripeTerminal`] — live Stripe Terminal adapter (server-driven
//!   flow: create PaymentIntent → process on the reader → capture;
//!   void is a full refund, refund is partial). Credentials only from
//!   the environment; without them every call fails closed with
//!   [`PaymentError::NotConfigured`] and no HTTP call is attempted.
//!   Verified only against a scripted transport — no live Stripe
//!   call has ever been made from this crate.
//! * [`MonerisTerminal`] — live Moneris Go (Cloud) adapter
//!   (validate → poll receipt URL → purchase; void / refund by
//!   `orderId` + `transactionId`). Credentials only from the
//!   environment (`DF_MONERIS_STORE_ID` / `DF_MONERIS_API_TOKEN`);
//!   without them every call fails closed with
//!   [`PaymentError::NotConfigured`] and no HTTP call is attempted.
//!   Verified only against a scripted transport — no live Moneris
//!   call has ever been made from this crate (see `moneris.rs`).
//! * [`terminal`] — explicit provider selection
//!   ([`terminal_provider_from_env`], `DF_TERMINAL_PROVIDER`) and
//!   the [`TerminalHttpTransport`] the live adapters talk through.

pub mod error;
pub mod mock;
pub mod moneris;
pub mod provider;
pub mod standalone;
pub mod stripe;
pub mod surcharge;
pub mod terminal;

pub use error::PaymentError;
pub use mock::{MockOutcome, MockTerminal};
pub use moneris::{
    DEFAULT_MONERIS_PROD_BASE_URL, DEFAULT_MONERIS_TEST_BASE_URL, MonerisEnvironment,
    MonerisTerminal, MonerisTerminalConfig,
};
pub use provider::{
    PaymentProvider, PaymentRequest, PaymentResult, PaymentStatus, ProviderInfo, TenderKind,
};
pub use standalone::{ReconciliationRecord, StandaloneConfig, StandaloneTerminal};
pub use stripe::{DEFAULT_STRIPE_BASE_URL, StripeTerminal, StripeTerminalConfig};
pub use surcharge::{SurchargeRule, compute_surcharge, surcharge_rule_for};
pub use terminal::{
    ReqwestTerminalTransport, ResolvedTerminalSelection, StubRequest, StubTerminalTransport,
    TerminalConfigError, TerminalHttpResponse, TerminalHttpTransport, TerminalInstall,
    TerminalProviderKind, install_terminal_provider, install_terminal_provider_from_env,
    resolve_terminal_selection, resolve_terminal_selection_from_env, terminal_provider_from_env,
    terminal_provider_from_selection, url_encode_form,
};
