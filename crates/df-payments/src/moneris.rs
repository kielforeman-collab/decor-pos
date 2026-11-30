//! Moneris Go (Cloud) terminal provider — live adapter (post-v1.3.0
//! roadmap item 5: Moneris Terminal Adapter & Offline Mobile
//! Idempotency).
//!
//! Talks to the Moneris Go Cloud API (v3.0, JSON) documented at
//! `developer.moneris.com/moneris-go/docs/cloud-integration`
//! (Purchase: `.../docs/purchase-api`, Void: `.../docs/void-api`):
//!
//! * Base URL — test `https://ippostest.moneris.com/v3/terminal`,
//!   production `https://ippos.moneris.com/v3/terminal`
//!   (`DF_MONERIS_API_BASE_URL` overrides both).
//! * Every call is one JSON `POST` to that base URL. The envelope
//!   carries `apiVersion: "3.0"`, `apiToken`, `storeId`,
//!   `istConfigCode` (when set), `polling: "true"`, a merchant
//!   `dataId`, a `dataTimestamp` (`YYYY-MM-DD HH:MM:SS`), and
//!   `data.request[0]` with `orderId`, `idempotencyKey`,
//!   `terminalId` (when set), `action`, and `totalAmount` (minor
//!   units as a string, e.g. `"1110"` = $11.10). No card data is
//!   ever sent — the card is presented to the physical Go terminal.
//! * The cloud answers twice. The first (synchronous) response
//!   only validates the request and locates the terminal: its
//!   `data.response[0]` carries `completed: "false"`, a
//!   `cloudTicket`, and a `receiptUrl`. The adapter then polls
//!   that URL (`GET`, ≥ 2 s apart per Moneris's own note) until
//!   the response reports `completed: "true"` with the transaction
//!   fields (`transactionId`, `responseCode`, `authCode`,
//!   `approvedAmount`, ...).
//! * `authorize` is a `purchase` — the trait's authorize is
//!   authorize-**and**-capture, and a Go purchase charges the card
//!   at once. `void` is a `void` (`orderId` + `transactionId` of
//!   the original purchase); `refund` is a `refund` with the same
//!   references plus `totalAmount`. The original `orderId` /
//!   `transactionId` are kept in an in-memory record keyed by the
//!   returned `transactionId` (the [`PaymentResult::reference`]),
//!   exactly like [`crate::stripe::StripeTerminal`]'s captured
//!   record — so a void/refund for a reference this process never
//!   captured (e.g. after an edge restart) fails closed with
//!   `ProviderUnavailable`: void it from the Moneris Go portal
//!   instead.
//! * Amounts are the store currency in minor units; Moneris has no
//!   currency field on the Go Cloud request — the terminal settles
//!   in the merchant account's currency. Sub-cent / non-positive
//!   amounts are rejected before any call, like Stripe.
//!
//! Credentials come **only** from the environment at construction
//! ([`MonerisTerminal::from_env`]): `DF_MONERIS_STORE_ID`,
//! `DF_MONERIS_API_TOKEN`, `DF_MONERIS_ENVIRONMENT` (`test` by
//! default, `prod`/`production` for production), plus optional
//! `DF_MONERIS_TERMINAL_ID` (destination terminal — the Go device
//! the sale is pushed to) and `DF_MONERIS_IST_CONFIG_CODE`
//! (Moneris-provided integration configuration code, marked
//! required in the Moneris request spec — set it from the
//! merchant's Moneris portal). They are held in the struct fields
//! and nowhere else — never logged, never written to disk. No
//! `Debug` impl on purpose: deriving it would print the API token.
//!
//! **NOT VERIFIED LIVE.** There is no Moneris account, no store id
//! or API token, and no Go terminal in this environment, so no call
//! in this file has ever reached `ippostest.moneris.com` or
//! `ippos.moneris.com`. The adapter is exercised only against the
//! scripted [`StubTerminalTransport`] (see the tests): request
//! shape, minor-unit conversion, the validate-then-poll flow,
//! decline mapping, idempotent replay, and the void/refund
//! reference handling. Two details of the public docs need a real
//! test transaction to confirm before first use, and are marked
//! `VERIFY LIVE` in the code: (a) the approval test treats host
//! `responseCode "000"` as approved (Moneris gateway convention —
//! the Go docs list the field but do not spell out the approved
//! value on the purchase page); (b) the `refund` request shape
//! (`orderId` + `transactionId` + `totalAmount`, `action:
//! "refund"`) follows the documented `void` shape — the refund
//! endpoint page itself was not reachable when this was written.
//! Store verification needed before first use: a Moneris Go test
//! account (store id + API token + ist config code), a test Go
//! terminal paired in cloud mode (or the test cloud endpoint),
//! and one real purchase + void + refund against it.
//!
//! No card data is involved: the card is presented to the physical
//! terminal; this crate only ever sends amounts and provider ids.
//! There is no field for a PAN/CVV anywhere. The one credential in
//! play — the API token — travels **inside the JSON body** by
//! Moneris's own design (there is no `Authorization` header on the
//! Go Cloud API), so the stub transport's recorded `json_body`
//! can contain it; it must never be logged, and tests use
//! obviously fake tokens.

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

/// Default Moneris Go Cloud base URL for the test environment.
pub const DEFAULT_MONERIS_TEST_BASE_URL: &str = "https://ippostest.moneris.com/v3/terminal";
/// Default Moneris Go Cloud base URL for the production environment.
pub const DEFAULT_MONERIS_PROD_BASE_URL: &str = "https://ippos.moneris.com/v3/terminal";

/// Moneris Go Cloud API version sent in every envelope.
const MONERIS_API_VERSION: &str = "3.0";

/// Host response code that means "approved" (Moneris gateway
/// convention — VERIFY LIVE: see the module docs).
const MONERIS_APPROVED_RESPONSE_CODE: &str = "000";

/// How long to wait between receipt polls. Moneris asks for a
/// polling interval of 2 seconds or more so the cloud does not
/// mistake the polls for a network attack.
const DEFAULT_POLL_INTERVAL_SECS: u64 = 2;
/// How many receipt polls before giving up (90 × 2 s = 3 minutes —
/// a cardholder standing at the terminal takes a while).
const DEFAULT_POLL_ATTEMPTS: u32 = 90;

/// Which Moneris environment to talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonerisEnvironment {
    Test,
    Prod,
}

impl MonerisEnvironment {
    pub fn as_str(self) -> &'static str {
        match self {
            MonerisEnvironment::Test => "test",
            MonerisEnvironment::Prod => "prod",
        }
    }

    /// Parse `DF_MONERIS_ENVIRONMENT`: `test` (default),
    /// `prod`/`production`. Anything else is an error, never a
    /// silent fallthrough to production.
    pub fn from_str_opt(value: &str) -> Result<Self, PaymentError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "test" | "testing" | "qa" => Ok(MonerisEnvironment::Test),
            "prod" | "production" | "live" => Ok(MonerisEnvironment::Prod),
            other => Err(PaymentError::NotConfigured(format!(
                "DF_MONERIS_ENVIRONMENT={other:?} is not a known environment (expected test or prod)"
            ))),
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            MonerisEnvironment::Test => DEFAULT_MONERIS_TEST_BASE_URL,
            MonerisEnvironment::Prod => DEFAULT_MONERIS_PROD_BASE_URL,
        }
    }
}

/// Configuration for [`MonerisTerminal`]. The API token is held in
/// `api_token` and nowhere else. `Debug` is manual and redacts it.
pub struct MonerisTerminalConfig {
    pub store_id: String,
    pub api_token: String,
    pub environment: MonerisEnvironment,
    pub terminal_id: Option<String>,
    pub ist_config_code: Option<String>,
    pub base_url: String,
    pub poll_interval: std::time::Duration,
    pub poll_attempts: u32,
}

impl std::fmt::Debug for MonerisTerminalConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonerisTerminalConfig")
            .field("store_id", &self.store_id)
            .field("api_token", &"<redacted>")
            .field("environment", &self.environment)
            .field("terminal_id", &self.terminal_id)
            .field("ist_config_code", &self.ist_config_code)
            .field("base_url", &self.base_url)
            .field("poll_interval", &self.poll_interval)
            .field("poll_attempts", &self.poll_attempts)
            .finish_non_exhaustive()
    }
}

impl MonerisTerminalConfig {
    /// Build from explicit values (tests use obviously fake values
    /// such as `"store_test_fake"`). The token is stored in the
    /// struct field only.
    pub fn new(
        store_id: String,
        api_token: String,
        environment: MonerisEnvironment,
        terminal_id: Option<String>,
        ist_config_code: Option<String>,
        base_url: String,
    ) -> Self {
        Self {
            store_id,
            api_token,
            environment,
            terminal_id,
            ist_config_code,
            base_url,
            poll_interval: std::time::Duration::from_secs(DEFAULT_POLL_INTERVAL_SECS),
            poll_attempts: DEFAULT_POLL_ATTEMPTS,
        }
    }

    /// Build from the environment. Errors with
    /// [`PaymentError::MissingCredentials`] unless a store id and
    /// an API token are both set and non-empty.
    ///
    /// * Store id: `DF_MONERIS_STORE_ID`.
    /// * API token: `DF_MONERIS_API_TOKEN`.
    /// * Environment: `DF_MONERIS_ENVIRONMENT` (`test` default,
    ///   `prod` for production).
    /// * Terminal: `DF_MONERIS_TERMINAL_ID` (optional — when
    ///   unset the cloud picks the merchant's terminal).
    /// * Integration config code: `DF_MONERIS_IST_CONFIG_CODE`
    ///   (optional here, required by Moneris's request spec).
    /// * Base URL: `DF_MONERIS_API_BASE_URL`, defaulting to the
    ///   test/prod URL for the environment.
    pub fn from_env() -> Result<Self, PaymentError> {
        let store_id = env_non_empty("DF_MONERIS_STORE_ID").unwrap_or_default();
        let api_token = env_non_empty("DF_MONERIS_API_TOKEN").unwrap_or_default();
        let environment = MonerisEnvironment::from_str_opt(
            &std::env::var("DF_MONERIS_ENVIRONMENT").unwrap_or_default(),
        )?;
        let terminal_id = env_non_empty("DF_MONERIS_TERMINAL_ID");
        let ist_config_code = env_non_empty("DF_MONERIS_IST_CONFIG_CODE");
        let base_url = env_non_empty("DF_MONERIS_API_BASE_URL")
            .unwrap_or_else(|| environment.default_base_url().to_string());
        if store_id.trim().is_empty() || api_token.trim().is_empty() {
            return Err(PaymentError::MissingCredentials(
                "DF_MONERIS_STORE_ID and DF_MONERIS_API_TOKEN must both be set".to_string(),
            ));
        }
        Ok(Self::new(
            store_id,
            api_token,
            environment,
            terminal_id,
            ist_config_code,
            base_url,
        ))
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// A completed purchase this process ran, kept so
/// [`PaymentProvider::void`] / [`PaymentProvider::refund`] can
/// send the `orderId` + `transactionId` Moneris requires.
/// In-memory only: an edge restart loses it (see the `void` docs
/// on the trait impl).
#[derive(Debug, Clone)]
struct CapturedRecord {
    order_id: String,
    transaction_id: String,
    amount: Money,
    tender: TenderKind,
}

/// Moneris Go (Cloud) terminal provider (live adapter — see the
/// module docs). **NOT VERIFIED LIVE**: no Moneris credentials or
/// hardware exist in this environment.
pub struct MonerisTerminal {
    config: MonerisTerminalConfig,
    transport: Arc<dyn TerminalHttpTransport>,
    approved_by_key: Mutex<HashMap<uuid::Uuid, PaymentResult>>,
    captured_by_ref: Mutex<HashMap<String, CapturedRecord>>,
}

impl MonerisTerminal {
    /// Build from explicit credentials with the real reqwest
    /// transport (tests use obviously fake values such as
    /// `"store_test_fake"` — but must use
    /// [`MonerisTerminal::with_transport`] with the stub transport
    /// before calling any method, or a live HTTP call is attempted).
    pub fn new(store_id: String, api_token: String) -> Self {
        Self::with_config(MonerisTerminalConfig::new(
            store_id,
            api_token,
            MonerisEnvironment::Test,
            None,
            None,
            DEFAULT_MONERIS_TEST_BASE_URL.to_string(),
        ))
    }

    /// Build from a [`MonerisTerminalConfig`] with the real reqwest
    /// transport.
    pub fn with_config(config: MonerisTerminalConfig) -> Self {
        Self::with_transport(config, Arc::new(ReqwestTerminalTransport::new()))
    }

    /// Build from a config with a caller-supplied transport. Tests
    /// pass the stub transport here; production passes reqwest.
    pub fn with_transport(
        config: MonerisTerminalConfig,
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
    /// store id and an API token are both set (see
    /// [`MonerisTerminalConfig::from_env`]).
    pub fn from_env() -> Result<Self, PaymentError> {
        Ok(Self::with_config(MonerisTerminalConfig::from_env()?))
    }

    /// Build from the environment with a caller-supplied transport
    /// (tests: stub transport + fake env vars, no live call).
    pub fn from_env_with_transport(
        transport: Arc<dyn TerminalHttpTransport>,
    ) -> Result<Self, PaymentError> {
        Ok(Self::with_transport(
            MonerisTerminalConfig::from_env()?,
            transport,
        ))
    }

    /// True when a non-empty store id and API token are held.
    /// (No credential value is exposed.)
    pub fn is_configured(&self) -> bool {
        !self.config.store_id.trim().is_empty() && !self.config.api_token.trim().is_empty()
    }

    fn url(&self) -> String {
        self.config.base_url.trim_end_matches('/').to_string()
    }

    /// Convert a [`Money`] amount to Moneris minor units (integer
    /// cents for CAD/USD, sent as a string). Rejects non-positive
    /// amounts and amounts with sub-cent fractions — silently
    /// rounding a customer's charge would be wrong.
    fn to_minor_units(amount: Money) -> Result<i64, PaymentError> {
        if amount.is_zero() || amount.is_negative() {
            return Err(PaymentError::InvalidAmount(format!(
                "Moneris amount must be positive, got {}",
                amount.amount()
            )));
        }
        let minor = amount.amount() * Decimal::from(100);
        if minor.fract() != Decimal::ZERO {
            return Err(PaymentError::InvalidAmount(format!(
                "Moneris amount {} has a sub-cent fraction",
                amount.amount()
            )));
        }
        i64::try_from(minor).map_err(|_| {
            PaymentError::InvalidAmount(format!(
                "Moneris amount {} does not fit in minor units",
                amount.amount()
            ))
        })
    }

    /// Parse a minor-units string (e.g. `"1110"`) back to
    /// [`Money`]. Returns `None` when the field is absent or
    /// unparseable — the caller falls back to the requested amount.
    fn minor_units_to_money(minor: Option<&str>, currency: df_domain::Currency) -> Option<Money> {
        let parsed: i64 = minor?.trim().parse().ok()?;
        let amount = Decimal::from(parsed) / Decimal::from(100);
        Money::from_str_amount(&amount.to_string(), currency).ok()
    }

    /// The `dataTimestamp` for a request: UTC `YYYY-MM-DD HH:MM:SS`.
    fn timestamp_now() -> String {
        chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
    }

    /// Build one Go Cloud request envelope for `action`, with the
    /// per-transaction fields in `request`. `orderId` is derived
    /// from the idempotency key so a retried request re-uses the
    /// same order id Moneris de-duplicates on.
    fn envelope(
        &self,
        order_id: &str,
        idempotency_key: &str,
        action: &str,
        extra: &[(&str, serde_json::Value)],
    ) -> serde_json::Value {
        let mut request = serde_json::json!({
            "orderId": order_id,
            "idempotencyKey": idempotency_key,
            "action": action,
        });
        if let Some(terminal_id) = &self.config.terminal_id {
            request["terminalId"] = serde_json::Value::String(terminal_id.clone());
        }
        for (key, value) in extra {
            request[*key] = value.clone();
        }
        let mut envelope = serde_json::json!({
            "apiVersion": MONERIS_API_VERSION,
            "apiToken": self.config.api_token,
            "storeId": self.config.store_id,
            "polling": "true",
            "dataId": uuid::Uuid::now_v7().to_string(),
            "dataTimestamp": Self::timestamp_now(),
            "data": { "request": [request] },
        });
        if let Some(ist_config_code) = &self.config.ist_config_code {
            envelope["istConfigCode"] = serde_json::Value::String(ist_config_code.clone());
        }
        envelope
    }

    /// Parse a Go Cloud response body: the initial validation
    /// response wraps the body in a top-level `"receipt"` object,
    /// the polled transaction response does not — accept both.
    fn parse_response(body: &str) -> Result<MonerisResponseBody, PaymentError> {
        let value: serde_json::Value = serde_json::from_str(body).map_err(|err| {
            PaymentError::ProviderUnavailable(format!(
                "Moneris returned an unparseable body: {err}"
            ))
        })?;
        let inner = value.get("receipt").unwrap_or(&value);
        serde_json::from_value::<MonerisResponseBody>(inner.clone()).map_err(|err| {
            PaymentError::ProviderUnavailable(format!(
                "Moneris returned a body without a transaction response: {err}"
            ))
        })
    }

    /// The single transaction response inside a parsed body, or an
    /// error when the cloud returned none.
    fn first_response(body: &MonerisResponseBody) -> Result<&MonerisTxnResponse, PaymentError> {
        body.data
            .as_ref()
            .and_then(|data| data.response.first())
            .ok_or_else(|| {
                PaymentError::ProviderUnavailable(
                    "Moneris returned no transaction response".to_string(),
                )
            })
    }

    /// Map a Moneris error-detail list to one readable line.
    fn error_details_text(response: &MonerisTxnResponse) -> String {
        match &response.error_details {
            Some(details) if !details.is_empty() => details
                .iter()
                .map(|detail| {
                    format!(
                        "{} (parameter {}, value {:?})",
                        detail.issue,
                        detail.parameter,
                        detail.value.as_deref().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("; "),
            _ => response
                .status
                .clone()
                .unwrap_or_else(|| "unknown Moneris error".to_string()),
        }
    }

    /// Send one transaction request and wait for its completed
    /// outcome: POST the envelope, then poll the `receiptUrl` from
    /// the validation response until `completed` is `"true"` (or
    /// the poll budget runs out). Returns the completed
    /// transaction response.
    async fn run_transaction(
        &self,
        order_id: &str,
        idempotency_key: &str,
        action: &str,
        extra: &[(&str, serde_json::Value)],
    ) -> Result<MonerisTxnResponse, PaymentError> {
        let envelope = self.envelope(order_id, idempotency_key, action, extra);
        let body = serde_json::to_string(&envelope).map_err(|err| {
            PaymentError::ProviderUnavailable(format!(
                "Moneris request could not be serialised: {err}"
            ))
        })?;
        let initial = self.transport.post_json(&self.url(), &body).await?;
        if !(200..300).contains(&initial.status) {
            return Err(PaymentError::ProviderUnavailable(format!(
                "Moneris cloud rejected the request (HTTP {})",
                initial.status
            )));
        }
        let parsed = Self::parse_response(&initial.body)?;
        let first = Self::first_response(&parsed)?.clone();
        if first.completed.as_deref() == Some("true") {
            // Already completed (validation error, or a terminal
            // outcome on a replayed idempotency key).
            if first.response_code.is_none() && first.transaction_id.is_none() {
                return Err(PaymentError::ProviderUnavailable(format!(
                    "Moneris rejected the request: {}",
                    Self::error_details_text(&first)
                )));
            }
            return Ok(first);
        }
        let Some(receipt_url) = first.receipt_url.clone() else {
            return Err(PaymentError::ProviderUnavailable(format!(
                "Moneris accepted the request but returned no receipt URL to poll (status {})",
                first.status.as_deref().unwrap_or("unknown")
            )));
        };
        for _ in 0..self.config.poll_attempts {
            tokio::time::sleep(self.config.poll_interval).await;
            let polled = self.transport.get(&receipt_url, "").await?;
            if !(200..300).contains(&polled.status) {
                return Err(PaymentError::ProviderUnavailable(format!(
                    "Moneris receipt poll failed (HTTP {})",
                    polled.status
                )));
            }
            let parsed = Self::parse_response(&polled.body)?;
            let response = Self::first_response(&parsed)?.clone();
            if response.completed.as_deref() == Some("true") {
                return Ok(response);
            }
        }
        Err(PaymentError::ProviderUnavailable(format!(
            "Moneris Go terminal did not complete the {} within {} receipt polls",
            action, self.config.poll_attempts
        )))
    }

    /// Map a completed transaction response to a
    /// [`PaymentResult`]: host response code `"000"` approves
    /// (VERIFY LIVE — see the module docs); anything else is a
    /// decline with the cloud's status text.
    fn result_from_completed(
        response: &MonerisTxnResponse,
        requested_amount: Money,
        tender: TenderKind,
        status: PaymentStatus,
    ) -> Result<PaymentResult, PaymentError> {
        let transaction_id = response.transaction_id.clone().ok_or_else(|| {
            PaymentError::ProviderUnavailable(
                "Moneris completed the transaction but returned no transaction id".to_string(),
            )
        })?;
        match response.response_code.as_deref() {
            Some(MONERIS_APPROVED_RESPONSE_CODE) => Ok(PaymentResult {
                status,
                authorization: response.auth_code.clone(),
                reference: transaction_id,
                amount: Self::minor_units_to_money(
                    response.approved_amount.as_deref(),
                    requested_amount.currency(),
                )
                .unwrap_or(requested_amount),
                surcharge: Money::zero(requested_amount.currency()),
                tender,
            }),
            Some(code) => Err(PaymentError::Declined(format!(
                "Moneris declined the transaction (response code {code}): {}",
                response.status.as_deref().unwrap_or("declined")
            ))),
            None => Err(PaymentError::Declined(format!(
                "Moneris completed the transaction without an approval code: {}",
                response.status.as_deref().unwrap_or("declined")
            ))),
        }
    }
}

/// The parsed top level of a Go Cloud response (after unwrapping
/// the `"receipt"` object the validation response adds).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MonerisResponseBody {
    #[serde(default)]
    data: Option<MonerisResponseData>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MonerisResponseData {
    #[serde(default)]
    response: Vec<MonerisTxnResponse>,
}

/// One transaction response inside `data.response`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MonerisTxnResponse {
    #[serde(default)]
    #[allow(dead_code)]
    order_id: Option<String>,
    #[serde(default)]
    transaction_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    idempotency_key: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    action: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    status_code: Option<String>,
    #[serde(default)]
    status: Option<String>,
    /// `"true"` / `"false"` as a string, per the Moneris spec.
    #[serde(default)]
    completed: Option<String>,
    #[serde(default)]
    response_code: Option<String>,
    #[serde(default)]
    auth_code: Option<String>,
    #[serde(default)]
    approved_amount: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    total_amount: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    cloud_ticket: Option<String>,
    #[serde(default)]
    receipt_url: Option<String>,
    #[serde(default)]
    error_details: Option<Vec<MonerisErrorDetail>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MonerisErrorDetail {
    #[serde(default)]
    #[allow(dead_code)]
    error_code: Option<String>,
    #[serde(default)]
    parameter: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    issue: String,
}

impl PaymentProvider for MonerisTerminal {
    fn name(&self) -> &'static str {
        "moneris"
    }

    fn provider_info(&self) -> ProviderInfo {
        ProviderInfo::new(
            "moneris",
            true,
            self.is_configured(),
            &format!(
                "live Moneris Go (Cloud) adapter; environment {}; credentials configured: {}; terminal configured: {}; ist config code configured: {}; NOT VERIFIED LIVE — no Moneris account or terminal has ever run through this adapter",
                self.config.environment.as_str(),
                self.is_configured(),
                self.config.terminal_id.is_some(),
                self.config.ist_config_code.is_some(),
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
            // without touching Moneris again.
            if let Some(stored) = self
                .approved_by_key
                .lock()
                .expect("moneris terminal lock")
                .get(&req.idempotency_key)
            {
                return Ok(stored.clone());
            }
            if !self.is_configured() {
                return Err(PaymentError::NotConfigured(
                    "Moneris credentials are not configured (set DF_MONERIS_STORE_ID and DF_MONERIS_API_TOKEN)".to_string(),
                ));
            }
            let amount_minor = Self::to_minor_units(req.amount)?;
            // VERIFY LIVE: the Go docs list `responseCode "000"` as
            // the host code field but do not spell out the approved
            // value on the purchase page — "000" is the Moneris
            // gateway convention; confirm on the first test sale.
            let order_id = format!("df-{}", req.idempotency_key);
            let response = self
                .run_transaction(
                    &order_id,
                    &req.idempotency_key.to_string(),
                    "purchase",
                    &[(
                        "totalAmount",
                        serde_json::Value::String(amount_minor.to_string()),
                    )],
                )
                .await?;
            let result = Self::result_from_completed(
                &response,
                req.amount,
                req.tender,
                PaymentStatus::Approved,
            )?;
            let transaction_id = result.reference.clone();
            self.approved_by_key
                .lock()
                .expect("moneris terminal lock")
                .insert(req.idempotency_key, result.clone());
            self.captured_by_ref
                .lock()
                .expect("moneris terminal lock")
                .insert(
                    transaction_id.clone(),
                    CapturedRecord {
                        order_id,
                        transaction_id,
                        amount: result.amount,
                        tender: req.tender,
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
                    "Moneris credentials are not configured (set DF_MONERIS_STORE_ID and DF_MONERIS_API_TOKEN)".to_string(),
                ));
            }
            // A void needs the original `orderId` + `transactionId`
            // (documented on the Go void endpoint); only a purchase
            // this process ran can supply them.
            let record = self
                .captured_by_ref
                .lock()
                .expect("moneris terminal lock")
                .get(&transaction_ref)
                .cloned();
            let Some(record) = record else {
                return Err(PaymentError::ProviderUnavailable(format!(
                    "unknown transaction reference {transaction_ref}: this edge process has no record of it (for example after a restart) — void it from the Moneris Go portal"
                )));
            };
            let response = self
                .run_transaction(
                    &record.order_id,
                    &uuid::Uuid::now_v7().to_string(),
                    "void",
                    &[
                        (
                            "orderId",
                            serde_json::Value::String(record.order_id.clone()),
                        ),
                        (
                            "transactionId",
                            serde_json::Value::String(record.transaction_id.clone()),
                        ),
                    ],
                )
                .await?;
            let mut result = Self::result_from_completed(
                &response,
                record.amount,
                record.tender,
                PaymentStatus::Voided,
            )?;
            // Keep the void's own transaction id as the reference
            // when Moneris supplies one; the voided amount is the
            // original purchase amount.
            result.amount = record.amount;
            Ok(result)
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
                    "Moneris credentials are not configured (set DF_MONERIS_STORE_ID and DF_MONERIS_API_TOKEN)".to_string(),
                ));
            }
            let record = self
                .captured_by_ref
                .lock()
                .expect("moneris terminal lock")
                .get(&transaction_ref)
                .cloned();
            let Some(record) = record else {
                return Err(PaymentError::ProviderUnavailable(format!(
                    "unknown transaction reference {transaction_ref}: this edge process has no record of it (for example after a restart) — refund it from the Moneris Go portal"
                )));
            };
            let amount_minor = Self::to_minor_units(amount)?;
            // VERIFY LIVE: the refund endpoint page was not
            // reachable when this was written — this request shape
            // (`orderId` + `transactionId` + `totalAmount`, action
            // `"refund"`) follows the documented void shape and the
            // purchase amount field; confirm on the first test
            // refund.
            let response = self
                .run_transaction(
                    &record.order_id,
                    &uuid::Uuid::now_v7().to_string(),
                    "refund",
                    &[
                        (
                            "orderId",
                            serde_json::Value::String(record.order_id.clone()),
                        ),
                        (
                            "transactionId",
                            serde_json::Value::String(record.transaction_id.clone()),
                        ),
                        (
                            "totalAmount",
                            serde_json::Value::String(amount_minor.to_string()),
                        ),
                    ],
                )
                .await?;
            Self::result_from_completed(&response, amount, record.tender, PaymentStatus::Approved)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::TenderKind;
    use crate::terminal::StubTerminalTransport;
    use df_domain::Currency;
    use uuid::Uuid;

    fn config() -> MonerisTerminalConfig {
        let mut config = MonerisTerminalConfig::new(
            "store_test_fake".to_string(),
            "token_test_fake".to_string(),
            MonerisEnvironment::Test,
            Some("TERM0001".to_string()),
            Some("ist_test_fake".to_string()),
            DEFAULT_MONERIS_TEST_BASE_URL.to_string(),
        );
        // Tests poll instantly instead of every 2 s.
        config.poll_interval = std::time::Duration::from_millis(0);
        config.poll_attempts = 5;
        config
    }

    fn request(amount: &str) -> PaymentRequest {
        PaymentRequest {
            amount: Money::from_str_amount(amount, Currency::Usd).unwrap(),
            idempotency_key: Uuid::now_v7(),
            tender: TenderKind::Card,
            surcharge: Money::zero(Currency::Usd),
        }
    }

    /// Initial validation response: accepted, terminal busy with
    /// the cardholder — poll the receipt URL for the outcome.
    fn validation_response(receipt_url: &str) -> String {
        format!(
            r#"{{"receipt":{{"apiVersion":"3.0","statusCode":"000","dataId":"d1","dataTimestamp":"2026-11-30 10:00:00","data":{{"response":[{{"idempotencyKey":"k1","statusCode":"000","status":"Accepted","cloudTicket":"ticket-1","completed":"false","receiptUrl":"{receipt_url}"}}]}}}}}}"#
        )
    }

    /// Completed purchase response (polled receipt shape: no
    /// `"receipt"` wrapper).
    fn completed_purchase() -> &'static str {
        r#"{"apiVersion":"3.0","statusCode":"000","status":"Approved","dataId":"d1","dataTimestamp":"2026-11-30 10:00:05","data":{"response":[{"orderId":"df-order-1","transactionId":"txn_test_1","idempotencyKey":"k1","action":"purchase","statusCode":"000","status":"Approved","completed":"true","responseCode":"000","iso":"00","authCode":"AUTH42","approvedAmount":"4200","totalAmount":"4200","tenderType":"Credit","cardType":"V","terminalId":"TERM0001"}]}}"#
    }

    fn completed_void() -> &'static str {
        r#"{"apiVersion":"3.0","statusCode":"000","status":"Approved","dataId":"d2","dataTimestamp":"2026-11-30 10:01:00","data":{"response":[{"orderId":"df-order-1","transactionId":"txn_void_1","idempotencyKey":"k2","action":"void","statusCode":"000","status":"Approved","completed":"true","responseCode":"000","authCode":"AUTH42","approvedAmount":"4200","tenderType":"Credit","terminalId":"TERM0001","transactionType":"Purchase Void"}]}}"#
    }

    fn completed_refund() -> &'static str {
        r#"{"apiVersion":"3.0","statusCode":"000","status":"Approved","dataId":"d3","dataTimestamp":"2026-11-30 10:02:00","data":{"response":[{"orderId":"df-order-1","transactionId":"txn_refund_1","idempotencyKey":"k3","action":"refund","statusCode":"000","status":"Approved","completed":"true","responseCode":"000","authCode":"AUTH42","approvedAmount":"2000","totalAmount":"2000","tenderType":"Credit","terminalId":"TERM0001"}]}}"#
    }

    #[test]
    fn minor_units_reject_sub_cent_and_non_positive() {
        assert_eq!(
            MonerisTerminal::to_minor_units(
                Money::from_str_amount("10.0050", Currency::Cad).unwrap()
            ),
            Err(PaymentError::InvalidAmount(
                "Moneris amount 10.0050 has a sub-cent fraction".to_string()
            ))
        );
        assert_eq!(
            MonerisTerminal::to_minor_units(Money::zero(Currency::Cad)),
            Err(PaymentError::InvalidAmount(
                "Moneris amount must be positive, got 0.0000".to_string()
            ))
        );
        assert_eq!(
            MonerisTerminal::to_minor_units(
                Money::from_str_amount("42.0000", Currency::Cad).unwrap()
            ),
            Ok(4200)
        );
    }

    #[test]
    fn environment_parses_test_and_prod_only() {
        assert_eq!(
            MonerisEnvironment::from_str_opt("test").unwrap(),
            MonerisEnvironment::Test
        );
        assert_eq!(
            MonerisEnvironment::from_str_opt("PRODUCTION").unwrap(),
            MonerisEnvironment::Prod
        );
        assert_eq!(
            MonerisEnvironment::Prod.default_base_url(),
            DEFAULT_MONERIS_PROD_BASE_URL
        );
        assert!(matches!(
            MonerisEnvironment::from_str_opt("staging"),
            Err(PaymentError::NotConfigured(_))
        ));
    }

    #[tokio::test]
    async fn empty_credentials_fail_closed_without_a_call() {
        let transport = Arc::new(StubTerminalTransport::new(vec![]));
        let terminal = MonerisTerminal::with_transport(
            MonerisTerminalConfig::new(
                String::new(),
                String::new(),
                MonerisEnvironment::Test,
                None,
                None,
                DEFAULT_MONERIS_TEST_BASE_URL.to_string(),
            ),
            transport.clone(),
        );
        assert!(!terminal.is_configured());
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::NotConfigured(
                "Moneris credentials are not configured (set DF_MONERIS_STORE_ID and DF_MONERIS_API_TOKEN)".to_string()
            ))
        );
        assert_eq!(
            terminal
                .refund("txn_test_1", Money::from_units(5, Currency::Usd))
                .await,
            Err(PaymentError::NotConfigured(
                "Moneris credentials are not configured (set DF_MONERIS_STORE_ID and DF_MONERIS_API_TOKEN)".to_string()
            ))
        );
        // Fail-closed means no HTTP call was attempted at all.
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn authorize_polls_receipt_until_completed_and_approved() {
        let receipt_url = "https://ippostest.moneris.com/v3/terminal/receipt/abc";
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, &validation_response(receipt_url)),
            // First poll: still in progress.
            StubTerminalTransport::ok(
                200,
                r#"{"apiVersion":"3.0","statusCode":"000","dataId":"d1","dataTimestamp":"2026-11-30 10:00:02","data":{"response":[{"idempotencyKey":"k1","statusCode":"000","status":"In Progress","completed":"false"}]}}"#,
            ),
            StubTerminalTransport::ok(200, completed_purchase()),
        ]));
        let terminal = MonerisTerminal::with_transport(config(), transport.clone());
        let req = request("42.0000");
        let result = terminal.authorize(&req).await.unwrap();
        assert_eq!(result.status, PaymentStatus::Approved);
        assert_eq!(result.reference, "txn_test_1");
        assert_eq!(result.authorization, Some("AUTH42".to_string()));
        assert_eq!(result.amount, req.amount);

        // The POST went to the test cloud base URL with the Moneris
        // envelope: apiVersion 3.0, store id, action purchase,
        // amount in minor units, the request's idempotency key, and
        // the configured terminal id — then two GET polls of the
        // receipt URL.
        let calls = transport.requests();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].method, "POST");
        assert_eq!(calls[0].url, DEFAULT_MONERIS_TEST_BASE_URL);
        let body: serde_json::Value =
            serde_json::from_str(calls[0].json_body.as_deref().unwrap()).unwrap();
        assert_eq!(body["apiVersion"], "3.0");
        assert_eq!(body["storeId"], "store_test_fake");
        assert_eq!(body["istConfigCode"], "ist_test_fake");
        assert_eq!(body["polling"], "true");
        let txn = &body["data"]["request"][0];
        assert_eq!(txn["action"], "purchase");
        assert_eq!(txn["totalAmount"], "4200");
        assert_eq!(txn["terminalId"], "TERM0001");
        assert_eq!(txn["idempotencyKey"], req.idempotency_key.to_string());
        assert_eq!(calls[1].method, "GET");
        assert_eq!(calls[1].url, receipt_url);
        assert_eq!(calls[2].method, "GET");
        assert_eq!(calls[2].url, receipt_url);
        assert_eq!(transport.remaining(), 0);

        // Idempotent replay: same key returns the stored result and
        // makes no further call.
        let replay = terminal.authorize(&req).await.unwrap();
        assert_eq!(replay, result);
        assert_eq!(transport.requests().len(), 3);
    }

    #[tokio::test]
    async fn authorize_declines_on_non_approved_response_code() {
        let receipt_url = "https://ippostest.moneris.com/v3/terminal/receipt/def";
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, &validation_response(receipt_url)),
            StubTerminalTransport::ok(
                200,
                r#"{"apiVersion":"3.0","statusCode":"000","dataId":"d1","dataTimestamp":"2026-11-30 10:00:05","data":{"response":[{"orderId":"df-order-1","transactionId":"txn_test_2","idempotencyKey":"k1","action":"purchase","statusCode":"000","status":"Declined","completed":"true","responseCode":"050","approvedAmount":"0","totalAmount":"1000","tenderType":"Credit","terminalId":"TERM0001"}]}}"#,
            ),
        ]));
        let terminal = MonerisTerminal::with_transport(config(), transport.clone());
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::Declined(
                "Moneris declined the transaction (response code 050): Declined".to_string()
            ))
        );
    }

    #[tokio::test]
    async fn authorize_validation_error_is_provider_unavailable() {
        let transport = Arc::new(StubTerminalTransport::new(vec![StubTerminalTransport::ok(
            200,
            r#"{"receipt":{"apiVersion":"3.0","statusCode":"5460","status":"Invalid Parameter","dataId":"d1","dataTimestamp":"2026-11-30 10:00:00","data":{"response":[{"orderId":"orA400000717455869623398","idempotencyKey":"k1","statusCode":"5460","status":"Invalid Parameter","completed":"true","errorDetails":[{"errorCode":"5911","parameter":"data.request[0].totalAmount","value":"5000x","issue":"Invalid Parameter"}]}]}}}"#,
        )]));
        let terminal = MonerisTerminal::with_transport(config(), transport.clone());
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::ProviderUnavailable(
                "Moneris rejected the request: Invalid Parameter (parameter data.request[0].totalAmount, value \"5000x\")".to_string()
            ))
        );
        // No receipt poll: the request was already terminally rejected.
        assert_eq!(transport.requests().len(), 1);
    }

    #[tokio::test]
    async fn authorize_times_out_when_receipt_never_completes() {
        let receipt_url = "https://ippostest.moneris.com/v3/terminal/receipt/ghi";
        let in_progress = r#"{"apiVersion":"3.0","statusCode":"000","dataId":"d1","dataTimestamp":"2026-11-30 10:00:02","data":{"response":[{"idempotencyKey":"k1","statusCode":"000","status":"In Progress","completed":"false"}]}}"#;
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, &validation_response(receipt_url)),
            StubTerminalTransport::ok(200, in_progress),
            StubTerminalTransport::ok(200, in_progress),
            StubTerminalTransport::ok(200, in_progress),
            StubTerminalTransport::ok(200, in_progress),
            StubTerminalTransport::ok(200, in_progress),
        ]));
        let terminal = MonerisTerminal::with_transport(config(), transport.clone());
        assert_eq!(
            terminal.authorize(&request("10.0000")).await,
            Err(PaymentError::ProviderUnavailable(
                "Moneris Go terminal did not complete the purchase within 5 receipt polls"
                    .to_string()
            ))
        );
        // 1 POST + 5 polls consumed the whole scripted queue.
        assert_eq!(transport.remaining(), 0);
    }

    #[tokio::test]
    async fn void_and_refund_use_the_captured_references() {
        let receipt_url = "https://ippostest.moneris.com/v3/terminal/receipt/jkl";
        let transport = Arc::new(StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, &validation_response(receipt_url)),
            StubTerminalTransport::ok(200, completed_purchase()),
            StubTerminalTransport::ok(200, &validation_response(receipt_url)),
            StubTerminalTransport::ok(200, completed_void()),
            StubTerminalTransport::ok(200, &validation_response(receipt_url)),
            StubTerminalTransport::ok(200, completed_refund()),
        ]));
        let terminal = MonerisTerminal::with_transport(config(), transport.clone());
        let sale_req = request("42.0000");
        let sale = terminal.authorize(&sale_req).await.unwrap();
        let voided = terminal.void(&sale.reference).await.unwrap();
        assert_eq!(voided.status, PaymentStatus::Voided);
        assert_eq!(voided.reference, "txn_void_1");
        assert_eq!(voided.amount, sale.amount);
        assert_eq!(voided.authorization, Some("AUTH42".to_string()));
        // The void POST carried the original order id (derived
        // from the sale's idempotency key) and transaction id, and
        // the void action.
        let calls = transport.requests();
        let void_body: serde_json::Value =
            serde_json::from_str(calls[2].json_body.as_deref().unwrap()).unwrap();
        let void_txn = &void_body["data"]["request"][0];
        assert_eq!(void_txn["action"], "void");
        assert_eq!(
            void_txn["orderId"],
            format!("df-{}", sale_req.idempotency_key)
        );
        assert_eq!(void_txn["transactionId"], "txn_test_1");

        // A partial refund keeps the card tender and the refunded amount.
        let refund = terminal
            .refund(
                &sale.reference,
                Money::from_str_amount("20.0000", Currency::Usd).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(refund.status, PaymentStatus::Approved);
        assert_eq!(refund.reference, "txn_refund_1");
        assert_eq!(
            refund.amount,
            Money::from_str_amount("20.0000", Currency::Usd).unwrap()
        );
        assert_eq!(refund.tender, TenderKind::Card);
        let calls = transport.requests();
        let refund_body: serde_json::Value =
            serde_json::from_str(calls[4].json_body.as_deref().unwrap()).unwrap();
        let refund_txn = &refund_body["data"]["request"][0];
        assert_eq!(refund_txn["action"], "refund");
        assert_eq!(refund_txn["totalAmount"], "2000");
        assert_eq!(refund_txn["transactionId"], "txn_test_1");
        assert_eq!(transport.remaining(), 0);
    }

    #[tokio::test]
    async fn void_of_an_unknown_reference_fails_closed() {
        let transport = Arc::new(StubTerminalTransport::new(vec![]));
        let terminal = MonerisTerminal::with_transport(config(), transport.clone());
        assert!(matches!(
            terminal.void("txn_never_seen").await,
            Err(PaymentError::ProviderUnavailable(_))
        ));
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn provider_info_never_contains_the_token() {
        let terminal = MonerisTerminal::with_config(config());
        let info = terminal.provider_info();
        assert_eq!(info.name, "moneris");
        assert!(info.live);
        assert!(info.ready);
        assert!(!format!("{info:?}").contains("token_test_fake"));
        assert!(info.detail.contains("NOT VERIFIED LIVE"));
    }
}
