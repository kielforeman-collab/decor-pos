//! Live terminal provider selection + HTTP transport (post-v1.2.9
//! roadmap item 4: Live Store Hardware & Payment Terminal).
//!
//! Provider selection is **explicit configuration only, never
//! auto-detected**: the edge reads `DF_TERMINAL_PROVIDER` and installs
//! exactly the provider named there (`mock` by default). Naming
//! `stripe_terminal` without credentials fails closed —
//! [`terminal_provider_from_env`] returns
//! [`TerminalConfigError::NotConfigured`] and the caller falls back
//! to the Mock provider; no live call is ever attempted without
//! credentials, and no credential is ever logged.
//!
//! The Stripe adapter itself lives in [`crate::stripe`]; this module
//! holds the transport it talks through ([`TerminalHttpTransport`],
//! implemented for real by [`ReqwestTerminalTransport`] and in tests
//! by [`StubTerminalTransport`]), the [`TerminalProviderKind`]
//! selection, and the [`MonerisTerminal`] stub.
//!
//! No card data flows through any of this: requests carry amounts,
//! idempotency keys and provider references only (see
//! [`crate::provider`]).

use crate::error::PaymentError;
use crate::mock::MockTerminal;
use crate::provider::{PaymentProvider, PaymentRequest, PaymentResult, ProviderInfo};
use crate::standalone::StandaloneTerminal;
use crate::stripe::StripeTerminal;
use df_domain::Money;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use thiserror::Error;

/// One HTTP response from a terminal transport: status + raw body.
/// Callers parse the body; transports never log it (it can contain
/// provider ids, never card data — but it is still not logged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalHttpResponse {
    pub status: u16,
    pub body: String,
}

/// Minimal HTTP transport for terminal providers: form POSTs and GETs
/// against a provider API base URL, authenticated with the provider
/// secret (`api_key`). Implementations must never log `api_key` or
/// the request body. The trait is object-safe so adapters can hold
/// `Arc<dyn TerminalHttpTransport>` and tests can substitute a stub.
pub trait TerminalHttpTransport: Send + Sync {
    /// `POST url` with an `application/x-www-form-urlencoded` body
    /// built from `form` pairs, `Authorization: Bearer <api_key>`,
    /// and an `Idempotency-Key` header when given.
    fn post_form<'a>(
        &'a self,
        url: &'a str,
        api_key: &'a str,
        idempotency_key: Option<&'a str>,
        form: &'a [(String, String)],
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TerminalHttpResponse, PaymentError>>
                + Send
                + 'a,
        >,
    >;

    /// `GET url` with `Authorization: Bearer <api_key>`.
    fn get<'a>(
        &'a self,
        url: &'a str,
        api_key: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TerminalHttpResponse, PaymentError>>
                + Send
                + 'a,
        >,
    >;
}

/// Encode form pairs as `application/x-www-form-urlencoded`.
/// Percent-encodes every byte outside the unreserved set
/// (`A-Z a-z 0-9 - _ . ~`); spaces become `+`.
pub fn url_encode_form(form: &[(String, String)]) -> String {
    fn encode(value: &str) -> String {
        let mut out = String::with_capacity(value.len());
        for byte in value.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(byte as char);
                }
                b' ' => out.push('+'),
                other => out.push_str(&format!("%{other:02X}")),
            }
        }
        out
    }
    form.iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// [`TerminalHttpTransport`] over `reqwest` (rustls, 30 s timeout —
/// same shape as `df-sync`'s `RemoteHq` client). The secret key is
/// passed per call and never stored on the transport.
pub struct ReqwestTerminalTransport {
    client: reqwest::Client,
}

impl ReqwestTerminalTransport {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("reqwest client builds"),
        }
    }

    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }
}

impl Default for ReqwestTerminalTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalHttpTransport for ReqwestTerminalTransport {
    fn post_form<'a>(
        &'a self,
        url: &'a str,
        api_key: &'a str,
        idempotency_key: Option<&'a str>,
        form: &'a [(String, String)],
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TerminalHttpResponse, PaymentError>>
                + Send
                + 'a,
        >,
    > {
        let url = url.to_string();
        let api_key = api_key.to_string();
        let idempotency_key = idempotency_key.map(str::to_string);
        let body = url_encode_form(form);
        Box::pin(async move {
            let mut request = self
                .client
                .post(url)
                .bearer_auth(api_key)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(body);
            if let Some(key) = idempotency_key {
                request = request.header("Idempotency-Key", key);
            }
            let response = request.send().await.map_err(|err| {
                PaymentError::ProviderUnavailable(format!("terminal HTTP request failed: {err}"))
            })?;
            let status = response.status().as_u16();
            let body = response.text().await.map_err(|err| {
                PaymentError::ProviderUnavailable(format!("terminal HTTP read failed: {err}"))
            })?;
            Ok(TerminalHttpResponse { status, body })
        })
    }

    fn get<'a>(
        &'a self,
        url: &'a str,
        api_key: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TerminalHttpResponse, PaymentError>>
                + Send
                + 'a,
        >,
    > {
        let url = url.to_string();
        let api_key = api_key.to_string();
        Box::pin(async move {
            let response = self
                .client
                .get(url)
                .bearer_auth(api_key)
                .send()
                .await
                .map_err(|err| {
                    PaymentError::ProviderUnavailable(format!(
                        "terminal HTTP request failed: {err}"
                    ))
                })?;
            let status = response.status().as_u16();
            let body = response.text().await.map_err(|err| {
                PaymentError::ProviderUnavailable(format!("terminal HTTP read failed: {err}"))
            })?;
            Ok(TerminalHttpResponse { status, body })
        })
    }
}

/// One request recorded by [`StubTerminalTransport`]. The secret key
/// is deliberately **not** recorded — only whether auth was supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubRequest {
    pub method: &'static str,
    pub url: String,
    pub idempotency_key: Option<String>,
    pub form: Vec<(String, String)>,
    pub authenticated: bool,
}

/// Scripted [`TerminalHttpTransport`] for tests: returns queued
/// responses in order and records every request. No network, no
/// credentials. An exhausted queue is a [`PaymentError::ProviderUnavailable`]
/// so a test that under-scripts its adapter fails loudly instead of
/// silently succeeding.
pub struct StubTerminalTransport {
    responses: Mutex<VecDeque<Result<TerminalHttpResponse, PaymentError>>>,
    requests: Mutex<Vec<StubRequest>>,
}

impl StubTerminalTransport {
    /// Queue `responses` in order; each transport call consumes one.
    pub fn new(responses: Vec<Result<TerminalHttpResponse, PaymentError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// Queue one successful response.
    pub fn ok(status: u16, body: &str) -> Result<TerminalHttpResponse, PaymentError> {
        Ok(TerminalHttpResponse {
            status,
            body: body.to_string(),
        })
    }

    /// Every request received so far, in order.
    pub fn requests(&self) -> Vec<StubRequest> {
        self.requests.lock().expect("stub transport lock").clone()
    }

    /// How many scripted responses remain un-consumed.
    pub fn remaining(&self) -> usize {
        self.responses.lock().expect("stub transport lock").len()
    }

    fn next(&self) -> Result<TerminalHttpResponse, PaymentError> {
        self.responses
            .lock()
            .expect("stub transport lock")
            .pop_front()
            .unwrap_or_else(|| {
                Err(PaymentError::ProviderUnavailable(
                    "stub transport response queue exhausted".to_string(),
                ))
            })
    }
}

impl TerminalHttpTransport for StubTerminalTransport {
    fn post_form<'a>(
        &'a self,
        url: &'a str,
        api_key: &'a str,
        idempotency_key: Option<&'a str>,
        form: &'a [(String, String)],
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TerminalHttpResponse, PaymentError>>
                + Send
                + 'a,
        >,
    > {
        self.requests
            .lock()
            .expect("stub transport lock")
            .push(StubRequest {
                method: "POST",
                url: url.to_string(),
                idempotency_key: idempotency_key.map(str::to_string),
                form: form.to_vec(),
                authenticated: !api_key.is_empty(),
            });
        let next = self.next();
        Box::pin(async move { next })
    }

    fn get<'a>(
        &'a self,
        url: &'a str,
        api_key: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TerminalHttpResponse, PaymentError>>
                + Send
                + 'a,
        >,
    > {
        self.requests
            .lock()
            .expect("stub transport lock")
            .push(StubRequest {
                method: "GET",
                url: url.to_string(),
                idempotency_key: None,
                form: Vec::new(),
                authenticated: !api_key.is_empty(),
            });
        let next = self.next();
        Box::pin(async move { next })
    }
}

/// Which terminal provider the edge should install. Selection is
/// explicit config (`DF_TERMINAL_PROVIDER`); nothing is probed or
/// auto-detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalProviderKind {
    Mock,
    Standalone,
    StripeTerminal,
    Moneris,
}

impl TerminalProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TerminalProviderKind::Mock => "mock",
            TerminalProviderKind::Standalone => "standalone",
            TerminalProviderKind::StripeTerminal => "stripe_terminal",
            TerminalProviderKind::Moneris => "moneris",
        }
    }

    /// Parse a `DF_TERMINAL_PROVIDER` value (trimmed, case-insensitive).
    /// Returns `None` for anything unrecognised.
    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "mock" => Some(Self::Mock),
            "standalone" => Some(Self::Standalone),
            "stripe_terminal" | "stripe" => Some(Self::StripeTerminal),
            "moneris" => Some(Self::Moneris),
            _ => None,
        }
    }

    /// Read `DF_TERMINAL_PROVIDER` from the environment. Unset or
    /// blank means [`TerminalProviderKind::Mock`] (the out-of-the-box
    /// behaviour); an unrecognised value is an error, never a silent
    /// fallback to a different provider.
    pub fn from_env() -> Result<Self, TerminalConfigError> {
        match std::env::var("DF_TERMINAL_PROVIDER") {
            Ok(value) if !value.trim().is_empty() => TerminalProviderKind::from_str_opt(&value)
                .ok_or_else(|| {
                    TerminalConfigError::UnsupportedProvider(format!(
                        "DF_TERMINAL_PROVIDER={value:?} is not a known provider \
                         (expected mock, standalone, stripe_terminal, or moneris)"
                    ))
                }),
            _ => Ok(TerminalProviderKind::Mock),
        }
    }
}

/// Why a terminal provider could not be selected or built. This is a
/// configuration error, distinct from [`PaymentError`]: it is raised
/// before any payment is attempted, and callers fall back to Mock.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TerminalConfigError {
    #[error("terminal provider not configured: {0}")]
    NotConfigured(String),
    #[error("unsupported terminal provider: {0}")]
    UnsupportedProvider(String),
    #[error("invalid terminal configuration: {0}")]
    InvalidConfig(String),
}

/// Build the provider named by `DF_TERMINAL_PROVIDER`.
///
/// * `mock` (or unset) → [`MockTerminal`].
/// * `standalone` → [`StandaloneTerminal`].
/// * `stripe_terminal` → [`StripeTerminal::from_env`]; missing
///   credentials are [`TerminalConfigError::NotConfigured`] — the
///   caller falls back to Mock and must say so loudly. No live call
///   is attempted.
/// * `moneris` → [`MonerisTerminal`] (a [`PaymentError::NotSupported`]
///   stub — see its docs).
/// * anything else → [`TerminalConfigError::UnsupportedProvider`].
pub fn terminal_provider_from_env() -> Result<Arc<dyn PaymentProvider>, TerminalConfigError> {
    match TerminalProviderKind::from_env()? {
        TerminalProviderKind::Mock => Ok(Arc::new(MockTerminal::new())),
        TerminalProviderKind::Standalone => Ok(Arc::new(StandaloneTerminal::new())),
        TerminalProviderKind::StripeTerminal => StripeTerminal::from_env()
            .map(|terminal| Arc::new(terminal) as Arc<dyn PaymentProvider>)
            .map_err(|err| match err {
                PaymentError::MissingCredentials(message)
                | PaymentError::NotConfigured(message) => {
                    TerminalConfigError::NotConfigured(message)
                }
                other => TerminalConfigError::InvalidConfig(other.to_string()),
            }),
        TerminalProviderKind::Moneris => Ok(Arc::new(MonerisTerminal)),
    }
}

/// The outcome of installing a terminal provider: the provider to
/// use, what was asked for, and whether the edge fell back to Mock.
/// [`install_terminal_provider_from_env`] never fails — a selection
/// or credentials problem installs Mock and records why in `note`,
/// so the caller can warn loudly instead of refusing to start.
#[derive(Clone)]
pub struct TerminalInstall {
    pub provider: Arc<dyn PaymentProvider>,
    pub kind: TerminalProviderKind,
    pub fell_back_to_mock: bool,
    pub note: String,
}

/// Select the configured provider, falling back to Mock when
/// selection or credentials fail. Never attempts a live call and
/// never logs a credential; `note` carries the human-readable
/// reason (safe to print — it contains no secret).
pub fn install_terminal_provider_from_env() -> TerminalInstall {
    match terminal_provider_from_env() {
        Ok(provider) => {
            let kind = TerminalProviderKind::from_env().unwrap_or(TerminalProviderKind::Mock);
            TerminalInstall {
                provider,
                kind,
                fell_back_to_mock: false,
                note: format!("terminal provider: {}", kind.as_str()),
            }
        }
        Err(err) => TerminalInstall {
            provider: Arc::new(MockTerminal::new()),
            kind: TerminalProviderKind::Mock,
            fell_back_to_mock: true,
            note: format!(
                "{err} — falling back to the mock provider; card tenders approve locally and NO live terminal is in use"
            ),
        },
    }
}

/// Moneris terminal adapter — **stub only, NOT IMPLEMENTED**.
///
/// Moneris has no adapter in this codebase: there is no Moneris
/// account, no Moneris test credentials, and no Moneris hardware in
/// this environment, so anything beyond this stub would be invented
/// API surface. Every method returns [`PaymentError::NotSupported`]
/// with this explanation. If the store adopts Moneris, implement
/// this struct against the real Moneris gateway/terminal API
/// (e.g. Moneris Go / Unified API) behind the same
/// [`TerminalHttpTransport`], and delete this note — do not fake a
/// success here.
pub struct MonerisTerminal;

impl PaymentProvider for MonerisTerminal {
    fn name(&self) -> &'static str {
        "moneris"
    }

    fn provider_info(&self) -> ProviderInfo {
        ProviderInfo::new(
            "moneris",
            false,
            false,
            "Moneris adapter is a NotSupported stub — no Moneris account, credentials, or hardware configured",
        )
    }

    fn authorize<'a>(
        &'a self,
        _req: &'a PaymentRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PaymentResult, PaymentError>> + Send + 'a>,
    > {
        Box::pin(async move {
            Err(PaymentError::NotSupported(
                "Moneris terminal support is not implemented: no Moneris account, credentials, or hardware have been configured for this store"
                    .to_string(),
            ))
        })
    }

    fn void<'a>(
        &'a self,
        _transaction_ref: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PaymentResult, PaymentError>> + Send + 'a>,
    > {
        Box::pin(async move {
            Err(PaymentError::NotSupported(
                "Moneris terminal support is not implemented: no Moneris account, credentials, or hardware have been configured for this store"
                    .to_string(),
            ))
        })
    }

    fn refund<'a>(
        &'a self,
        _transaction_ref: &'a str,
        _amount: Money,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PaymentResult, PaymentError>> + Send + 'a>,
    > {
        Box::pin(async move {
            Err(PaymentError::NotSupported(
                "Moneris terminal support is not implemented: no Moneris account, credentials, or hardware have been configured for this store"
                    .to_string(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::TenderKind;
    use df_domain::Currency;
    use uuid::Uuid;

    fn request() -> PaymentRequest {
        PaymentRequest {
            amount: Money::from_str_amount("10.0000", Currency::Usd).unwrap(),
            idempotency_key: Uuid::now_v7(),
            tender: TenderKind::Card,
            surcharge: Money::zero(Currency::Usd),
        }
    }

    #[test]
    fn url_encode_form_percent_encodes() {
        let form = vec![
            ("amount".to_string(), "1099".to_string()),
            ("currency".to_string(), "usd".to_string()),
            (
                "payment_method_types[]".to_string(),
                "card_present".to_string(),
            ),
            ("note".to_string(), "a b&c=d".to_string()),
        ];
        assert_eq!(
            url_encode_form(&form),
            "amount=1099&currency=usd&payment_method_types%5B%5D=card_present&note=a+b%26c%3Dd"
        );
        assert_eq!(url_encode_form(&[]), "");
    }

    #[test]
    fn provider_kind_parses_case_insensitively() {
        assert_eq!(
            TerminalProviderKind::from_str_opt(" stripe_terminal "),
            Some(TerminalProviderKind::StripeTerminal)
        );
        assert_eq!(
            TerminalProviderKind::from_str_opt("STRIPE"),
            Some(TerminalProviderKind::StripeTerminal)
        );
        assert_eq!(
            TerminalProviderKind::from_str_opt("Mock"),
            Some(TerminalProviderKind::Mock)
        );
        assert_eq!(TerminalProviderKind::from_str_opt("square"), None);
        assert_eq!(TerminalProviderKind::Mock.as_str(), "mock");
        assert_eq!(
            TerminalProviderKind::StripeTerminal.as_str(),
            "stripe_terminal"
        );
    }

    #[tokio::test]
    async fn stub_transport_records_requests_and_replays_queue() {
        let transport = StubTerminalTransport::new(vec![
            StubTerminalTransport::ok(200, r#"{"id":"pi_1"}"#),
            Err(PaymentError::ProviderUnavailable("boom".to_string())),
        ]);
        let first = transport
            .post_form(
                "https://api.stripe.com/v1/payment_intents",
                "sk_test_fake",
                Some("key-1"),
                &[("amount".to_string(), "100".to_string())],
            )
            .await
            .unwrap();
        assert_eq!(first.status, 200);
        assert_eq!(first.body, r#"{"id":"pi_1"}"#);
        assert_eq!(
            transport
                .post_form("https://example.invalid/x", "sk_test_fake", None, &[])
                .await,
            Err(PaymentError::ProviderUnavailable("boom".to_string()))
        );
        // Exhausted queue fails loudly instead of succeeding.
        assert_eq!(
            transport
                .get("https://example.invalid/y", "sk_test_fake")
                .await,
            Err(PaymentError::ProviderUnavailable(
                "stub transport response queue exhausted".to_string()
            ))
        );
        let requests = transport.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].idempotency_key, Some("key-1".to_string()));
        assert!(requests[0].authenticated);
        // The secret itself is never recorded.
        assert!(!format!("{requests:?}").contains("sk_test_fake"));
        assert_eq!(requests[2].method, "GET");
        assert_eq!(transport.remaining(), 0);
    }

    #[tokio::test]
    async fn moneris_stub_is_not_supported_on_every_method() {
        let terminal = MonerisTerminal;
        assert_eq!(terminal.name(), "moneris");
        assert!(matches!(
            terminal.authorize(&request()).await,
            Err(PaymentError::NotSupported(_))
        ));
        assert!(matches!(
            terminal.void("txn_1").await,
            Err(PaymentError::NotSupported(_))
        ));
        assert!(matches!(
            terminal
                .refund("txn_1", Money::from_units(5, Currency::Usd))
                .await,
            Err(PaymentError::NotSupported(_))
        ));
    }
}
