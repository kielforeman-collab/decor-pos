//! Stripe Terminal provider — live adapter (post-v1.2.9 roadmap
//! item 4: Live Store Hardware & Payment Terminal).
//!
//! Server-driven Terminal flow against `https://api.stripe.com`
//! (Stripe API, form-encoded, `Authorization: Bearer <secret key>`):
//!
//! * `authorize` — create a PaymentIntent (`capture_method=manual`,
//!   `payment_method_types[]=card_present`) with an
//!   `Idempotency-Key` header, process it on the configured reader
//!   (`POST /v1/terminal/readers/{reader}/process_payment_intent`),
//!   poll the reader until the card read succeeds, then capture
//!   (`POST /v1/payment_intents/{id}/capture`). The trait's
//!   `authorize` is authorize-**and**-capture, so a successful call
//!   means the card was charged. A failure after the PaymentIntent
//!   is created cancels it best-effort so no uncaptured
//!   authorization is left behind.
//! * `void` — the trait's void runs after a successful authorize,
//!   i.e. after capture, so it is a **full refund** of the captured
//!   amount (`POST /v1/refunds`). The captured amount is kept in an
//!   in-memory record keyed by the PaymentIntent id; a void for a
//!   reference this process never captured (e.g. after an edge
//!   restart) fails closed with `ProviderUnavailable` — void it from
//!   the Stripe dashboard instead.
//! * `refund` — `POST /v1/refunds` for a partial amount.
//!
//! Credentials come **only** from the environment at construction
//! ([`StripeTerminal::from_env`], reading `DF_STRIPE_SECRET_KEY`
//! falling back to `STRIPE_API_KEY`, plus
//! `STRIPE_TERMINAL_LOCATION_ID` and `STRIPE_TERMINAL_READER_ID`).
//! They are held in the struct fields and nowhere else — never
//! logged, never written to disk. No `Debug` impl on purpose:
//! deriving it would print the secret key.
//!
//! **NOT VERIFIED LIVE.** There is no Stripe account, no live secret
//! key, and no Terminal reader in this environment, so no call in
//! this file has ever reached `api.stripe.com`. The adapter is
//! exercised only against the scripted [`StubTerminalTransport`]
//! (see the tests): request shapes, minor-unit conversion, decline
//! mapping, idempotent replay, and the cancel-on-failure path. Store
//! verification needed before first use: a real reader paired to the
//! location, a live (test-mode first) secret key, and one real
//! authorize/capture + void + refund against that reader.
//!
//! No card data is involved: the card is presented to the physical
//! reader; this crate only ever sends amounts, currency, and
//! provider ids. There is no field for a PAN/CVV anywhere.

use crate::error::PaymentError;
use crate::provider::{
    PaymentProvider, PaymentRequest, PaymentResult, PaymentStatus, ProviderInfo, TenderKind,
};
use crate::terminal::{ReqwestTerminalTransport, TerminalHttpTransport};
use df_domain::Money;
use rust_decimal::Decimal;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Default Stripe API base URL. Overridable with
/// `DF_STRIPE_API_BASE_URL` (tests against a local server would use
/// this; the unit tests use the stub transport instead, no network).
pub const DEFAULT_STRIPE_BASE_URL: &str = "https://api.stripe.com";

/// How long to wait, polling the reader once a second, for the
/// customer to present their card and the read to complete.
const READER_POLL_ATTEMPTS: u32 = 60;

/// Configuration for [`StripeTerminal`]. The secret key is held in
/// `api_key` and nowhere else. `Debug` is manual and redacts it.
pub struct StripeTerminalConfig {
    pub api_key: String,
    pub location_id: String,
    pub reader_id: Option<String>,
    pub base_url: String,
}

impl std::fmt::Debug for StripeTerminalConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StripeTerminalConfig")
            .field("api_key", &"<redacted>")
            .field("location_id", &self.location_id)
            .field("reader_id", &self.reader_id)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl StripeTerminalConfig {
    /// Build from explicit values (tests use obviously fake values
    /// such as `"sk_test_fake"`). The key is stored in the struct
    /// field only.
    pub fn new(
        api_key: String,
        location_id: String,
        reader_id: Option<String>,
        base_url: String,
    ) -> Self {
        Self {
            api_key,
            location_id,
            reader_id,
            base_url,
        }
    }

    /// Build from the environment. Errors with
    /// [`PaymentError::MissingCredentials`] unless a secret key and
    /// a location id are both set and non-empty.
    ///
    /// * Secret key: `DF_STRIPE_SECRET_KEY`, falling back to the
    ///   Phase 1 name `STRIPE_API_KEY`.
    /// * Location: `STRIPE_TERMINAL_LOCATION_ID`, falling back to
    ///   `DF_STRIPE_TERMINAL_LOCATION_ID`.
    /// * Reader: `STRIPE_TERMINAL_READER_ID`, falling back to
    ///   `DF_TERMINAL_READER_ID` (optional at construction —
    ///   `authorize` fails closed with `NotConfigured` without one,
    ///   but `refund` needs no reader).
    /// * Base URL: `DF_STRIPE_API_BASE_URL`, default
    ///   `https://api.stripe.com`.
    pub fn from_env() -> Result<Self, PaymentError> {
        Self::from_env_with_overrides(None, None)
    }

    /// Build from the environment, but with the reader and location
    /// ids supplied by the caller instead of the env vars — the
    /// saved Admin hardware settings (see
    /// `df_payments::resolve_terminal_selection`): a saved reader /
    /// location id wins over the env var, a `None` here falls back
    /// to the env var. The secret key always comes from the env
    /// vars above; it is never stored in settings.
    pub fn from_env_with_overrides(
        reader_id: Option<String>,
        location_id: Option<String>,
    ) -> Result<Self, PaymentError> {
        let api_key = env_non_empty("DF_STRIPE_SECRET_KEY")
            .or_else(|| env_non_empty("STRIPE_API_KEY"))
            .unwrap_or_default();
        let location_id = location_id
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| env_non_empty("STRIPE_TERMINAL_LOCATION_ID"))
            .or_else(|| env_non_empty("DF_STRIPE_TERMINAL_LOCATION_ID"))
            .unwrap_or_default();
        let reader_id = reader_id
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| env_non_empty("STRIPE_TERMINAL_READER_ID"))
            .or_else(|| env_non_empty("DF_TERMINAL_READER_ID"));
        let base_url = env_non_empty("DF_STRIPE_API_BASE_URL")
            .unwrap_or_else(|| DEFAULT_STRIPE_BASE_URL.to_string());
        if api_key.trim().is_empty() || location_id.trim().is_empty() {
            return Err(PaymentError::MissingCredentials(
                "DF_STRIPE_SECRET_KEY (or STRIPE_API_KEY) and a Stripe Terminal location id (saved hardware settings or STRIPE_TERMINAL_LOCATION_ID) must both be set"
                    .to_string(),
            ));
        }
        Ok(Self::new(api_key, location_id, reader_id, base_url))
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// A captured charge this process authorized, kept so [`PaymentProvider::void`]
/// can refund the full amount. In-memory only: an edge restart loses
/// it (see the `void` docs on the trait impl).
#[derive(Debug, Clone)]
struct CapturedRecord {
    amount: Money,
    tender: TenderKind,
    charge_id: Option<String>,
}

/// Stripe Terminal provider (live adapter — see the module docs).
pub struct StripeTerminal {
    config: StripeTerminalConfig,
    transport: Arc<dyn TerminalHttpTransport>,
    approved_by_key: Mutex<HashMap<uuid::Uuid, PaymentResult>>,
    captured_by_ref: Mutex<HashMap<String, CapturedRecord>>,
}

impl StripeTerminal {
    /// Build from explicit credentials with the real reqwest
    /// transport and no reader (tests use obviously fake values
    /// such as `"sk_test_fake"` — but must use
    /// [`StripeTerminal::with_transport`] with the stub transport
    /// before calling any method, or a live HTTP call is attempted).
    pub fn new(api_key: String, location_id: String) -> Self {
        Self::with_config(StripeTerminalConfig::new(
            api_key,
            location_id,
            None,
            DEFAULT_STRIPE_BASE_URL.to_string(),
        ))
    }

    /// Build from a [`StripeTerminalConfig`] with the real reqwest
    /// transport.
    pub fn with_config(config: StripeTerminalConfig) -> Self {
        Self::with_transport(config, Arc::new(ReqwestTerminalTransport::new()))
    }

    /// Build from a config with a caller-supplied transport. Tests
    /// pass the stub transport here; production passes reqwest.
    pub fn with_transport(
        config: StripeTerminalConfig,
        transport: Arc<dyn TerminalHttpTransport>,
    ) -> Self {
        Self {
            config,
            transport,
            approved_by_key: Mutex::new(HashMap::new()),
            captured_by_ref: Mutex::new(HashMap::new()),
        }
    }

    /// Build from the environment with the real reqwest transport.
    /// Errors with [`PaymentError::MissingCredentials`] unless a
    /// secret key and a location id are both set (see
    /// [`StripeTerminalConfig::from_env`]).
    pub fn from_env() -> Result<Self, PaymentError> {
        Ok(Self::with_config(StripeTerminalConfig::from_env()?))
    }

    /// Build from the environment with a caller-supplied transport
    /// (tests: stub transport + fake env vars, no live call).
    pub fn from_env_with_transport(
        transport: Arc<dyn TerminalHttpTransport>,
    ) -> Result<Self, PaymentError> {
        Ok(Self::with_transport(
            StripeTerminalConfig::from_env()?,
            transport,
        ))
    }

    /// True when a non-empty secret key and location id are held.
    /// (No credential value is exposed.)
    pub fn is_configured(&self) -> bool {
        !self.config.api_key.trim().is_empty() && !self.config.location_id.trim().is_empty()
    }

    fn has_reader(&self) -> bool {
        self.config
            .reader_id
            .as_ref()
            .is_some_and(|reader| !reader.trim().is_empty())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.config.base_url.trim_end_matches('/'))
    }

    /// Convert a [`Money`] amount to Stripe minor units (integer
    /// cents for USD/CAD). Rejects non-positive amounts and amounts
    /// with sub-cent fractions — Stripe cannot charge them, and
    /// silently rounding a customer's charge would be wrong.
    fn to_minor_units(amount: Money) -> Result<i64, PaymentError> {
        if amount.is_zero() || amount.is_negative() {
            return Err(PaymentError::InvalidAmount(format!(
                "Stripe amount must be positive, got {}",
                amount.amount()
            )));
        }
        let minor = amount.amount() * Decimal::from(100);
        if minor.fract() != Decimal::ZERO {
            return Err(PaymentError::InvalidAmount(format!(
                "Stripe amount {} has a sub-cent fraction",
                amount.amount()
            )));
        }
        i64::try_from(minor).map_err(|_| {
            PaymentError::InvalidAmount(format!(
                "Stripe amount {} does not fit in minor units",
                amount.amount()
            ))
        })
    }

    /// Map a Stripe HTTP response to either the parsed body or a
    /// [`PaymentError`]. A card decline is a normal business
    /// outcome (`Declined`); anything else is `ProviderUnavailable`
    /// with the Stripe message (no secret, no card data).
    fn check_response<T: for<'de> Deserialize<'de>>(
        status: u16,
        body: &str,
    ) -> Result<T, PaymentError> {
        if (200..300).contains(&status) {
            serde_json::from_str(body).map_err(|err| {
                PaymentError::ProviderUnavailable(format!(
                    "Stripe returned HTTP {status} with an unparseable body: {err}"
                ))
            })
        } else {
            Err(Self::stripe_error(status, body))
        }
    }

    fn stripe_error(status: u16, body: &str) -> PaymentError {
        if let Ok(parsed) = serde_json::from_str::<StripeErrorEnvelope>(body) {
            let detail = parsed.error;
            let message = if detail.message.trim().is_empty() {
                format!(
                    "Stripe error (code {})",
                    detail.code.as_deref().unwrap_or("unknown")
                )
            } else {
                detail.message.clone()
            };
            if status == 402 || detail.code.as_deref() == Some("card_declined") {
                return PaymentError::Declined(message);
            }
            if status == 401 {
                return PaymentError::ProviderUnavailable(format!(
                    "Stripe rejected the API key (HTTP 401) — check DF_STRIPE_SECRET_KEY: {message}"
                ));
            }
            return PaymentError::ProviderUnavailable(format!(
                "Stripe error HTTP {status}: {message}"
            ));
        }
        PaymentError::ProviderUnavailable(format!("Stripe error HTTP {status}: {body}",))
    }

    /// Best-effort cancel of a PaymentIntent left behind by a failed
    /// authorize step. Errors are swallowed: the caller already has
    /// a failure to report, and a cancel that fails means the intent
    /// stays uncaptured (it expires uncaptured — it is never a charge).
    async fn cancel_best_effort(&self, payment_intent_id: &str) {
        let url = self.url(&format!("/v1/payment_intents/{payment_intent_id}/cancel"));
        let _ = self
            .transport
            .post_form(&url, &self.config.api_key, None, &[])
            .await;
    }

    /// Poll the reader until the card-read action completes.
    /// Returns `Ok(())` when the action succeeded, `Declined` /
    /// `ProviderUnavailable` when it failed or never completed.
    async fn wait_for_reader_action(&self) -> Result<(), PaymentError> {
        let reader_id = self
            .config
            .reader_id
            .as_ref()
            .expect("caller checked has_reader");
        let url = self.url(&format!("/v1/terminal/readers/{reader_id}"));
        for _ in 0..READER_POLL_ATTEMPTS {
            let response = self.transport.get(&url, &self.config.api_key).await?;
            let reader: ReaderResponse = Self::check_response(response.status, &response.body)?;
            match reader.action.as_ref().map(|action| action.status.as_str()) {
                Some("succeeded") => return Ok(()),
                Some("failed") => {
                    let detail = reader
                        .action
                        .as_ref()
                        .and_then(|action| action.failure_message.clone())
                        .unwrap_or_else(|| "card read failed on the terminal".to_string());
                    return Err(PaymentError::Declined(detail));
                }
                _ => {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        }
        Err(PaymentError::ProviderUnavailable(
            "terminal did not complete the card read within 60 seconds".to_string(),
        ))
    }

    /// Extract the charge id (`ch_...`) from a PaymentIntent
    /// response: `latest_charge` is either a string id or an
    /// expanded charge object.
    fn charge_id(intent: &PaymentIntentResponse) -> Option<String> {
        match &intent.latest_charge {
            Some(serde_json::Value::String(id)) => Some(id.clone()),
            Some(serde_json::Value::Object(map)) => {
                map.get("id").and_then(|id| id.as_str()).map(str::to_string)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct PaymentIntentResponse {
    id: String,
    #[allow(dead_code)]
    status: Option<String>,
    #[serde(default)]
    latest_charge: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RefundResponse {
    id: String,
    #[allow(dead_code)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReaderResponse {
    #[serde(default)]
    action: Option<ReaderAction>,
}

#[derive(Debug, Deserialize)]
struct ReaderAction {
    status: String,
    #[serde(default)]
    failure_message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StripeErrorEnvelope {
    error: StripeErrorDetail,
}

#[derive(Debug, Deserialize)]
struct StripeErrorDetail {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: String,
}

impl PaymentProvider for StripeTerminal {
    fn name(&self) -> &'static str {
        "stripe_terminal"
    }

    fn provider_info(&self) -> ProviderInfo {
        ProviderInfo::new(
            "stripe_terminal",
            true,
            self.is_configured() && self.has_reader(),
            &format!(
                "live Stripe Terminal adapter; credentials configured: {}; reader configured: {}",
                self.is_configured(),
                self.has_reader(),
            ),
        )
    }

    fn authorize<'a>(
        &'a self,
        req: &'a PaymentRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PaymentResult, PaymentError>> + Send + 'a>,
    > {
        Box::pin(async move {
            // Idempotent replay: same key returns the stored approval
            // without touching Stripe again.
            if let Some(stored) = self
                .approved_by_key
                .lock()
                .expect("stripe terminal lock")
                .get(&req.idempotency_key)
            {
                return Ok(stored.clone());
            }
            if !self.is_configured() {
                return Err(PaymentError::NotConfigured(
                    "Stripe Terminal credentials are not configured (set DF_STRIPE_SECRET_KEY and STRIPE_TERMINAL_LOCATION_ID)".to_string(),
                ));
            }
            if !self.has_reader() {
                return Err(PaymentError::NotConfigured(
                    "Stripe Terminal reader is not configured (set STRIPE_TERMINAL_READER_ID)"
                        .to_string(),
                ));
            }
            let amount_minor = Self::to_minor_units(req.amount)?;
            let currency = req.amount.currency().code().to_ascii_lowercase();

            // 1. Create the PaymentIntent (manual capture).
            let create_url = self.url("/v1/payment_intents");
            let create_form = vec![
                ("amount".to_string(), amount_minor.to_string()),
                ("currency".to_string(), currency),
                (
                    "payment_method_types[]".to_string(),
                    "card_present".to_string(),
                ),
                ("capture_method".to_string(), "manual".to_string()),
            ];
            let create_response = self
                .transport
                .post_form(
                    &create_url,
                    &self.config.api_key,
                    Some(&req.idempotency_key.to_string()),
                    &create_form,
                )
                .await?;
            let intent: PaymentIntentResponse =
                Self::check_response(create_response.status, &create_response.body)?;
            let payment_intent_id = intent.id.clone();

            // 2. Process it on the reader. Any failure from here on
            // cancels the intent best-effort so nothing is left
            // authorized-but-uncaptured.
            let process_result: Result<(), PaymentError> = async {
                let reader_id = self.config.reader_id.as_ref().expect("checked above");
                let process_url = self.url(&format!(
                    "/v1/terminal/readers/{reader_id}/process_payment_intent"
                ));
                let process_form = vec![("payment_intent".to_string(), payment_intent_id.clone())];
                let process_response = self
                    .transport
                    .post_form(&process_url, &self.config.api_key, None, &process_form)
                    .await?;
                let reader: ReaderResponse =
                    Self::check_response(process_response.status, &process_response.body)?;
                match reader.action.as_ref().map(|action| action.status.as_str()) {
                    Some("succeeded") => Ok(()),
                    Some("failed") => {
                        let detail = reader
                            .action
                            .as_ref()
                            .and_then(|action| action.failure_message.clone())
                            .unwrap_or_else(|| "card read failed on the terminal".to_string());
                        Err(PaymentError::Declined(detail))
                    }
                    _ => self.wait_for_reader_action().await,
                }
            }
            .await;
            if let Err(err) = process_result {
                self.cancel_best_effort(&payment_intent_id).await;
                return Err(err);
            }

            // 3. Capture the authorized amount.
            let capture_url = self.url(&format!("/v1/payment_intents/{payment_intent_id}/capture"));
            let capture_response = self
                .transport
                .post_form(&capture_url, &self.config.api_key, None, &[])
                .await;
            let captured: PaymentIntentResponse = match capture_response {
                Ok(response) => match Self::check_response(response.status, &response.body) {
                    Ok(intent) => intent,
                    Err(err) => {
                        self.cancel_best_effort(&payment_intent_id).await;
                        return Err(err);
                    }
                },
                Err(err) => {
                    self.cancel_best_effort(&payment_intent_id).await;
                    return Err(err);
                }
            };
            let charge_id = Self::charge_id(&captured);
            let result = PaymentResult {
                status: PaymentStatus::Approved,
                authorization: charge_id.clone(),
                reference: payment_intent_id.clone(),
                amount: req.amount,
                surcharge: req.surcharge,
                tender: req.tender,
            };
            self.approved_by_key
                .lock()
                .expect("stripe terminal lock")
                .insert(req.idempotency_key, result.clone());
            self.captured_by_ref
                .lock()
                .expect("stripe terminal lock")
                .insert(
                    payment_intent_id,
                    CapturedRecord {
                        amount: req.amount,
                        tender: req.tender,
                        charge_id,
                    },
                );
            Ok(result)
        })
    }

    fn void<'a>(
        &'a self,
        transaction_ref: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PaymentResult, PaymentError>> + Send + 'a>,
    > {
        let transaction_ref = transaction_ref.to_string();
        Box::pin(async move {
            if !self.is_configured() {
                return Err(PaymentError::NotConfigured(
                    "Stripe Terminal credentials are not configured (set DF_STRIPE_SECRET_KEY and STRIPE_TERMINAL_LOCATION_ID)".to_string(),
                ));
            }
            // `authorize` captures immediately, so a void is a full
            // refund of the captured amount.
            let record = self
                .captured_by_ref
                .lock()
                .expect("stripe terminal lock")
                .get(&transaction_ref)
                .cloned();
            let Some(record) = record else {
                return Err(PaymentError::ProviderUnavailable(format!(
                    "unknown transaction reference {transaction_ref}: this edge process has no record of it (for example after a restart) — void it from the Stripe dashboard"
                )));
            };
            let amount_minor = Self::to_minor_units(record.amount)?;
            let refund_url = self.url("/v1/refunds");
            let refund_form = vec![
                ("payment_intent".to_string(), transaction_ref.clone()),
                ("amount".to_string(), amount_minor.to_string()),
            ];
            let response = self
                .transport
                .post_form(&refund_url, &self.config.api_key, None, &refund_form)
                .await?;
            let refund: RefundResponse = Self::check_response(response.status, &response.body)?;
            Ok(PaymentResult {
                status: PaymentStatus::Voided,
                authorization: record.charge_id,
                reference: refund.id,
                amount: record.amount,
                surcharge: Money::zero(record.amount.currency()),
                tender: record.tender,
            })
        })
    }

    fn refund<'a>(
        &'a self,
        transaction_ref: &'a str,
        amount: Money,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PaymentResult, PaymentError>> + Send + 'a>,
    > {
        let transaction_ref = transaction_ref.to_string();
        Box::pin(async move {
            if !self.is_configured() {
                return Err(PaymentError::NotConfigured(
                    "Stripe Terminal credentials are not configured (set DF_STRIPE_SECRET_KEY and STRIPE_TERMINAL_LOCATION_ID)".to_string(),
                ));
            }
            let amount_minor = Self::to_minor_units(amount)?;
            let refund_url = self.url("/v1/refunds");
            let refund_form = vec![
                ("payment_intent".to_string(), transaction_ref.clone()),
                ("amount".to_string(), amount_minor.to_string()),
            ];
            let response = self
                .transport
                .post_form(&refund_url, &self.config.api_key, None, &refund_form)
                .await?;
            let refund: RefundResponse = Self::check_response(response.status, &response.body)?;
            let tender = self
                .captured_by_ref
                .lock()
                .expect("stripe terminal lock")
                .get(&transaction_ref)
                .map(|record| record.tender)
                .unwrap_or(TenderKind::Card);
            Ok(PaymentResult {
                status: PaymentStatus::Approved,
                authorization: None,
                reference: refund.id,
                amount,
                surcharge: Money::zero(amount.currency()),
                tender,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::TenderKind;
    use crate::terminal::{
        StubTerminalTransport, TerminalConfigError, TerminalProviderKind,
        install_terminal_provider_from_env, terminal_provider_from_env,
    };
    use df_domain::Currency;
    use uuid::Uuid;

    fn config() -> StripeTerminalConfig {
        StripeTerminalConfig::new(
            "sk_test_fake".to_string(),
            "tml_fake_location".to_string(),
            Some("tmr_fake_reader".to_string()),
            DEFAULT_STRIPE_BASE_URL.to_string(),
        )
    }

    fn request(amount: &str) -> PaymentRequest {
        PaymentRequest {
            amount: Money::from_str_amount(amount, Currency::Usd).unwrap(),
            idempotency_key: Uuid::now_v7(),
            tender: TenderKind::Card,
            surcharge: Money::zero(Currency::Usd),
        }
    }

    const CREATE_OK: &str =
        r#"{"id":"pi_test_1","status":"requires_capture","latest_charge":"ch_test_1"}"#;
    const PROCESS_OK: &str = r#"{"id":"tmr_fake_reader","action":{"type":"process_payment_intent","status":"succeeded","process_payment_intent":{"payment_intent":"pi_test_1"}}}"#;
    const CAPTURE_OK: &str =
        r#"{"id":"pi_test_1","status":"succeeded","latest_charge":"ch_test_1"}"#;
    const REFUND_OK: &str = r#"{"id":"re_test_1","status":"succeeded"}"#;

    #[test]
    fn minor_units_reject_sub_cent_and_non_positive() {
        assert_eq!(
            StripeTerminal::to_minor_units(
                Money::from_str_amount("10.0050", Currency::Usd).unwrap()
            ),
            Err(PaymentError::InvalidAmount(
                "Stripe amount 10.0050 has a sub-cent fraction".to_string()
            ))
        );
        assert_eq!(
            StripeTerminal::to_minor_units(Money::zero(Currency::Usd)),
            Err(PaymentError::InvalidAmount(
                "Stripe amount must be positive, got 0.0000".to_string()
            ))
        );
        assert_eq!(
            StripeTerminal::to_minor_units(
                Money::from_str_amount("10.0000", Currency::Usd).unwrap()
            ),
            Ok(1000)
        );
        assert_eq!(
            StripeTerminal::to_minor_units(
                Money::from_str_amount("10.9900", Currency::Cad).unwrap()
            ),
            Ok(1099)
        );
    }

    #[tokio::test]
    async fn empty_credentials_fail_closed_without_a_call() {
        let transport = Arc::new(StubTerminalTransport::new(vec![]));
        let terminal = StripeTerminal::with_transport(
            StripeTerminalConfig::new(
                String::new(),
                String::new(),
                None,
                DEFAULT_STRIPE_BASE_URL.to_string(),
            ),
            transport.clone(),
        );
        assert!(!terminal.is_configured());
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::NotConfigured(
                "Stripe Terminal credentials are not configured (set DF_STRIPE_SECRET_KEY and STRIPE_TERMINAL_LOCATION_ID)".to_string()
            ))
        );
        assert_eq!(
            terminal
                .refund("pi_test_1", Money::from_units(5, Currency::Usd))
                .await,
            Err(PaymentError::NotConfigured(
                "Stripe Terminal credentials are not configured (set DF_STRIPE_SECRET_KEY and STRIPE_TERMINAL_LOCATION_ID)".to_string()
            ))
        );
        // Fail-closed means no HTTP call was attempted at all.
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn missing_reader_fails_closed_without_a_call() {
        let transport = Arc::new(StubTerminalTransport::new(vec![]));
        let terminal = StripeTerminal::with_transport(
            StripeTerminalConfig::new(
                "sk_test_fake".to_string(),
                "tml_fake_location".to_string(),
                None,
                DEFAULT_STRIPE_BASE_URL.to_string(),
            ),
            transport.clone(),
        );
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::NotConfigured(
                "Stripe Terminal reader is not configured (set STRIPE_TERMINAL_READER_ID)"
                    .to_string()
            ))
        );
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn authorize_captures_through_the_scripted_flow() {
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, CREATE_OK),
            StubTerminalTransport::ok(200, PROCESS_OK),
            StubTerminalTransport::ok(200, CAPTURE_OK),
        ]));
        let terminal = StripeTerminal::with_transport(config(), transport.clone());
        let req = request("42.0000");
        let result = terminal.authorize(&req).await.unwrap();
        assert_eq!(result.status, PaymentStatus::Approved);
        assert_eq!(result.reference, "pi_test_1");
        assert_eq!(result.authorization, Some("ch_test_1".to_string()));
        assert_eq!(result.amount, req.amount);

        // The three calls went to the right Stripe endpoints, with
        // the amount in minor units and the idempotency key on the
        // create call — and the secret key is never in a recording.
        let calls = transport.requests();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].url, "https://api.stripe.com/v1/payment_intents");
        assert_eq!(
            calls[0].idempotency_key,
            Some(req.idempotency_key.to_string())
        );
        assert!(
            calls[0]
                .form
                .contains(&("amount".to_string(), "4200".to_string()))
        );
        assert!(
            calls[0]
                .form
                .contains(&("currency".to_string(), "usd".to_string()))
        );
        assert!(calls[0].form.contains(&(
            "payment_method_types[]".to_string(),
            "card_present".to_string()
        )));
        assert!(
            calls[0]
                .form
                .contains(&("capture_method".to_string(), "manual".to_string()))
        );
        assert!(calls[0].authenticated);
        assert_eq!(
            calls[1].url,
            "https://api.stripe.com/v1/terminal/readers/tmr_fake_reader/process_payment_intent"
        );
        assert!(
            calls[1]
                .form
                .contains(&("payment_intent".to_string(), "pi_test_1".to_string()))
        );
        assert_eq!(
            calls[2].url,
            "https://api.stripe.com/v1/payment_intents/pi_test_1/capture"
        );
        assert_eq!(transport.remaining(), 0);

        // Idempotent replay: same key returns the stored result and
        // makes no further call.
        let replay = terminal.authorize(&req).await.unwrap();
        assert_eq!(replay, result);
        assert_eq!(transport.requests().len(), 3);
    }

    #[tokio::test]
    async fn authorize_declines_on_card_declined_and_cancels_intent() {
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, CREATE_OK),
            StubTerminalTransport::ok(
                402,
                r#"{"error":{"code":"card_declined","message":"Your card was declined.","decline_code":"insufficient_funds"}}"#,
            ),
            StubTerminalTransport::ok(200, r#"{"id":"pi_test_1","status":"canceled"}"#),
        ]));
        let terminal = StripeTerminal::with_transport(config(), transport.clone());
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::Declined(
                "Your card was declined.".to_string()
            ))
        );
        // The intent was cancelled best-effort after the decline.
        let calls = transport.requests();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[2].url,
            "https://api.stripe.com/v1/payment_intents/pi_test_1/cancel"
        );
    }

    #[tokio::test]
    async fn authorize_401_is_provider_unavailable_not_a_decline() {
        let transport = Arc::new(StubTerminalTransport::new(vec![StubTerminalTransport::ok(
            401,
            r#"{"error":{"code":"invalid_api_key","message":"Invalid API Key provided"}}"#,
        )]));
        let terminal = StripeTerminal::with_transport(config(), transport.clone());
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::ProviderUnavailable(
                "Stripe rejected the API key (HTTP 401) — check DF_STRIPE_SECRET_KEY: Invalid API Key provided".to_string()
            ))
        );
    }

    #[tokio::test]
    async fn void_refunds_the_full_captured_amount() {
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, CREATE_OK),
            StubTerminalTransport::ok(200, PROCESS_OK),
            StubTerminalTransport::ok(200, CAPTURE_OK),
            StubTerminalTransport::ok(200, REFUND_OK),
        ]));
        let terminal = StripeTerminal::with_transport(config(), transport.clone());
        let sale = terminal.authorize(&request("80.0000")).await.unwrap();
        let voided = terminal.void(&sale.reference).await.unwrap();
        assert_eq!(voided.status, PaymentStatus::Voided);
        assert_eq!(voided.reference, "re_test_1");
        assert_eq!(voided.amount, sale.amount);
        assert_eq!(voided.authorization, Some("ch_test_1".to_string()));
        let calls = transport.requests();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[3].url, "https://api.stripe.com/v1/refunds");
        assert!(
            calls[3]
                .form
                .contains(&("payment_intent".to_string(), "pi_test_1".to_string()))
        );
        assert!(
            calls[3]
                .form
                .contains(&("amount".to_string(), "8000".to_string()))
        );
    }

    #[tokio::test]
    async fn void_of_an_unknown_reference_fails_closed() {
        let transport = Arc::new(StubTerminalTransport::new(vec![]));
        let terminal = StripeTerminal::with_transport(config(), transport.clone());
        assert!(matches!(
            terminal.void("pi_never_seen").await,
            Err(PaymentError::ProviderUnavailable(_))
        ));
        // No refund call was attempted for an unknown reference.
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn refund_posts_a_partial_amount() {
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, CREATE_OK),
            StubTerminalTransport::ok(200, PROCESS_OK),
            StubTerminalTransport::ok(200, CAPTURE_OK),
            StubTerminalTransport::ok(200, REFUND_OK),
        ]));
        let terminal = StripeTerminal::with_transport(config(), transport.clone());
        let sale = terminal.authorize(&request("80.0000")).await.unwrap();
        let refund = terminal
            .refund(
                &sale.reference,
                Money::from_str_amount("20.0000", Currency::Usd).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(refund.status, PaymentStatus::Approved);
        assert_eq!(refund.reference, "re_test_1");
        assert_eq!(
            refund.amount,
            Money::from_str_amount("20.0000", Currency::Usd).unwrap()
        );
        assert_eq!(refund.tender, TenderKind::Card);
        let calls = transport.requests();
        assert!(
            calls[3]
                .form
                .contains(&("amount".to_string(), "2000".to_string()))
        );
    }

    #[tokio::test]
    async fn in_progress_reader_is_polled_until_success() {
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, CREATE_OK),
            StubTerminalTransport::ok(
                200,
                r#"{"id":"tmr_fake_reader","action":{"type":"process_payment_intent","status":"in_progress"}}"#,
            ),
            StubTerminalTransport::ok(
                200,
                r#"{"id":"tmr_fake_reader","action":{"type":"process_payment_intent","status":"succeeded"}}"#,
            ),
            StubTerminalTransport::ok(200, CAPTURE_OK),
        ]));
        let terminal = StripeTerminal::with_transport(config(), transport.clone());
        let result = terminal.authorize(&request("10.0000")).await.unwrap();
        assert_eq!(result.status, PaymentStatus::Approved);
        // One GET poll between process and capture.
        let calls = transport.requests();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[2].method, "GET");
        assert_eq!(
            calls[2].url,
            "https://api.stripe.com/v1/terminal/readers/tmr_fake_reader"
        );
    }

    #[tokio::test]
    async fn provider_info_never_contains_the_secret() {
        let terminal = StripeTerminal::with_config(config());
        let info = terminal.provider_info();
        assert_eq!(info.name, "stripe_terminal");
        assert!(info.live);
        assert!(!format!("{info:?}").contains("sk_test_fake"));
        assert!(info.detail.contains("reader configured: true"));
    }

    /// One test owns the Stripe AND Moneris environment variables
    /// end-to-end (set → assert → unset) so parallel test threads
    /// cannot race each other on them.
    #[tokio::test]
    async fn from_env_errors_without_vars_and_reads_fake_vars() {
        // SAFETY: this test is the only one in the crate that touches
        // these variables, and it restores them before returning.
        unsafe {
            std::env::remove_var("DF_TERMINAL_PROVIDER");
            std::env::remove_var("DF_STRIPE_SECRET_KEY");
            std::env::remove_var("STRIPE_API_KEY");
            std::env::remove_var("STRIPE_TERMINAL_LOCATION_ID");
            std::env::remove_var("DF_STRIPE_TERMINAL_LOCATION_ID");
            std::env::remove_var("STRIPE_TERMINAL_READER_ID");
            std::env::remove_var("DF_TERMINAL_READER_ID");
            std::env::remove_var("DF_MONERIS_STORE_ID");
            std::env::remove_var("DF_MONERIS_API_TOKEN");
            std::env::remove_var("DF_MONERIS_ENVIRONMENT");
            std::env::remove_var("DF_MONERIS_TERMINAL_ID");
            std::env::remove_var("DF_MONERIS_IST_CONFIG_CODE");
            std::env::remove_var("DF_MONERIS_API_BASE_URL");
        }
        assert!(matches!(
            StripeTerminal::from_env(),
            Err(PaymentError::MissingCredentials(_))
        ));

        // stripe_terminal selected with no credentials fails closed,
        // and the installer falls back to mock instead of failing.
        unsafe {
            std::env::set_var("DF_TERMINAL_PROVIDER", "stripe_terminal");
        }
        assert!(matches!(
            terminal_provider_from_env(),
            Err(TerminalConfigError::NotConfigured(_))
        ));
        let install = install_terminal_provider_from_env();
        assert!(install.fell_back_to_mock);
        assert_eq!(install.kind, TerminalProviderKind::Mock);
        assert_eq!(install.provider.name(), "mock");
        assert!(install.note.contains("falling back to the mock provider"));

        unsafe {
            std::env::set_var("DF_STRIPE_SECRET_KEY", "sk_test_fake");
            std::env::set_var("STRIPE_TERMINAL_LOCATION_ID", "tml_fake_location");
            std::env::set_var("STRIPE_TERMINAL_READER_ID", "tmr_fake_reader");
        }
        let terminal = StripeTerminal::from_env().expect("fake env vars should parse");
        assert_eq!(terminal.name(), "stripe_terminal");
        assert!(terminal.is_configured());
        // With (obviously fake) credentials, explicit selection of
        // stripe_terminal succeeds and the installer does not fall
        // back — and selection itself makes no live call.
        unsafe {
            std::env::set_var("DF_TERMINAL_PROVIDER", "stripe_terminal");
        }
        assert_eq!(
            terminal_provider_from_env().unwrap().name(),
            "stripe_terminal"
        );
        let install = install_terminal_provider_from_env();
        assert!(!install.fell_back_to_mock);
        assert_eq!(install.kind, TerminalProviderKind::StripeTerminal);
        // No live call is made by construction. The stub-transport
        // twin of the same config proves the flow without a network.
        let stub = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, CREATE_OK),
            StubTerminalTransport::ok(200, PROCESS_OK),
            StubTerminalTransport::ok(200, CAPTURE_OK),
        ]));
        let stubbed = StripeTerminal::from_env_with_transport(stub).unwrap();
        assert_eq!(
            stubbed
                .authorize(&request("10.0000"))
                .await
                .unwrap()
                .reference,
            "pi_test_1"
        );

        // The DF_ key wins over the legacy STRIPE_API_KEY name.
        unsafe {
            std::env::set_var("STRIPE_API_KEY", "sk_test_legacy");
        }
        let config = StripeTerminalConfig::from_env().unwrap();
        assert_eq!(config.reader_id.as_deref(), Some("tmr_fake_reader"));

        // Explicit selection of the other providers is independent
        // of credentials: mock (unset) and standalone; moneris
        // needs its own credentials (an unknown name errors rather
        // than silently picking another).
        unsafe { std::env::set_var("DF_TERMINAL_PROVIDER", "standalone") };
        assert_eq!(terminal_provider_from_env().unwrap().name(), "standalone");
        unsafe { std::env::set_var("DF_TERMINAL_PROVIDER", "moneris") };
        assert!(matches!(
            terminal_provider_from_env(),
            Err(TerminalConfigError::NotConfigured(_))
        ));
        unsafe {
            std::env::set_var("DF_MONERIS_STORE_ID", "store_test_fake");
            std::env::set_var("DF_MONERIS_API_TOKEN", "token_test_fake");
        }
        assert_eq!(terminal_provider_from_env().unwrap().name(), "moneris");
        // Moneris config parsing from the same fake vars: an
        // unknown environment is a config error (never a silent
        // fallthrough to production), and `prod` picks the prod
        // base URL.
        use crate::moneris::DEFAULT_MONERIS_PROD_BASE_URL;
        use crate::moneris::{MonerisEnvironment, MonerisTerminalConfig};
        unsafe {
            std::env::set_var("DF_MONERIS_ENVIRONMENT", "staging");
        }
        assert!(matches!(
            MonerisTerminalConfig::from_env(),
            Err(PaymentError::NotConfigured(_))
        ));
        unsafe {
            std::env::set_var("DF_MONERIS_ENVIRONMENT", "prod");
            std::env::set_var("DF_MONERIS_TERMINAL_ID", "TERM0001");
        }
        let moneris_config = MonerisTerminalConfig::from_env().unwrap();
        assert_eq!(moneris_config.environment, MonerisEnvironment::Prod);
        assert_eq!(moneris_config.base_url, DEFAULT_MONERIS_PROD_BASE_URL);
        assert_eq!(moneris_config.terminal_id.as_deref(), Some("TERM0001"));
        unsafe {
            std::env::remove_var("DF_MONERIS_STORE_ID");
            std::env::remove_var("DF_MONERIS_API_TOKEN");
            std::env::remove_var("DF_MONERIS_ENVIRONMENT");
            std::env::remove_var("DF_MONERIS_TERMINAL_ID");
        }
        unsafe { std::env::set_var("DF_TERMINAL_PROVIDER", "square") };
        assert!(matches!(
            terminal_provider_from_env(),
            Err(TerminalConfigError::UnsupportedProvider(_))
        ));
        unsafe {
            std::env::remove_var("DF_TERMINAL_PROVIDER");
        }
        assert_eq!(terminal_provider_from_env().unwrap().name(), "mock");

        unsafe {
            std::env::remove_var("DF_TERMINAL_PROVIDER");
            std::env::remove_var("DF_STRIPE_SECRET_KEY");
            std::env::remove_var("STRIPE_API_KEY");
            std::env::remove_var("STRIPE_TERMINAL_LOCATION_ID");
            std::env::remove_var("DF_STRIPE_TERMINAL_LOCATION_ID");
            std::env::remove_var("STRIPE_TERMINAL_READER_ID");
            std::env::remove_var("DF_TERMINAL_READER_ID");
            std::env::remove_var("DF_MONERIS_STORE_ID");
            std::env::remove_var("DF_MONERIS_API_TOKEN");
            std::env::remove_var("DF_MONERIS_ENVIRONMENT");
            std::env::remove_var("DF_MONERIS_TERMINAL_ID");
            std::env::remove_var("DF_MONERIS_IST_CONFIG_CODE");
            std::env::remove_var("DF_MONERIS_API_BASE_URL");
        }
        assert!(matches!(
            StripeTerminal::from_env(),
            Err(PaymentError::MissingCredentials(_))
        ));
    }
}
