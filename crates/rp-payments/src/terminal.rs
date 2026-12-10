//! Live terminal provider selection + HTTP transport (post-v1.2.9
//! roadmap item 4: Live Store Hardware & Payment Terminal).
//!
//! Provider selection is **explicit configuration only, never
//! auto-detected**: the edge reads `RP_TERMINAL_PROVIDER` and installs
//! exactly the provider named there (`mock` by default). Naming
//! `stripe_terminal` or `moneris` without credentials fails closed —
//! [`terminal_provider_from_env`] returns
//! [`TerminalConfigError::NotConfigured`] and the caller falls back
//! to the Mock provider; no live call is ever attempted without
//! credentials, and no credential is ever logged.
//!
//! The Stripe adapter lives in [`crate::stripe`]; the Moneris Go
//! (Cloud) adapter lives in [`crate::moneris`]. This module holds
//! the transport they talk through ([`TerminalHttpTransport`],
//! implemented for real by [`ReqwestTerminalTransport`] and in tests
//! by [`StubTerminalTransport`]) and the [`TerminalProviderKind`]
//! selection.
//!
//! No card data flows through any of this: requests carry amounts,
//! idempotency keys and provider references only (see
//! [`crate::provider`]). One exception, by Moneris's own API design:
//! the Go Cloud API takes its API token **inside the JSON body**,
//! so a `post_json` body can contain a credential — it is never
//! logged, and the stub transport's recording of it is test-only.

use crate::error::PaymentError;
use crate::mock::MockTerminal;
use crate::moneris::MonerisTerminal;
use crate::provider::PaymentProvider;
use crate::standalone::StandaloneTerminal;
use crate::stripe::StripeTerminal;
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

/// Minimal HTTP transport for terminal providers: form POSTs and
/// GETs against a provider API base URL, authenticated with the
/// provider secret (`api_key`), plus JSON POSTs for providers
/// whose API is JSON (Moneris Go Cloud — its token travels inside
/// the JSON body by that API's design, so `post_json` takes no
/// separate `api_key`). Implementations must never log `api_key`
/// or a request body. The trait is object-safe so adapters can hold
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

    /// `POST url` with an `application/json` body (`json` verbatim)
    /// and no `Authorization` header — for providers whose API
    /// carries its credential inside the JSON body (Moneris Go
    /// Cloud). The body is never logged.
    fn post_json<'a>(
        &'a self,
        url: &'a str,
        json: &'a str,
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
/// same shape as `rp-sync`'s `RemoteHq` client). The secret key is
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

    fn post_json<'a>(
        &'a self,
        url: &'a str,
        json: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TerminalHttpResponse, PaymentError>>
                + Send
                + 'a,
        >,
    > {
        let url = url.to_string();
        let json = json.to_string();
        Box::pin(async move {
            let response = self
                .client
                .post(url)
                .header("Content-Type", "application/json")
                .body(json)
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
/// (`json_body` is the exception by API design: a Moneris Go Cloud
/// JSON body carries its API token inside the body, so a recorded
/// JSON body can contain a credential. It is recorded only so tests
/// can assert the request shape, must never be logged, and tests
/// use obviously fake tokens.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubRequest {
    pub method: &'static str,
    pub url: String,
    pub idempotency_key: Option<String>,
    pub form: Vec<(String, String)>,
    pub json_body: Option<String>,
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
                json_body: None,
                authenticated: !api_key.is_empty(),
            });
        let next = self.next();
        Box::pin(async move { next })
    }

    fn post_json<'a>(
        &'a self,
        url: &'a str,
        json: &'a str,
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
                idempotency_key: None,
                form: Vec::new(),
                json_body: Some(json.to_string()),
                authenticated: false,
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
                json_body: None,
                authenticated: !api_key.is_empty(),
            });
        let next = self.next();
        Box::pin(async move { next })
    }
}

/// Which terminal provider the edge should install. Selection is
/// explicit config (`RP_TERMINAL_PROVIDER`); nothing is probed or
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

    /// Parse a `RP_TERMINAL_PROVIDER` value (trimmed, case-insensitive).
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

    /// Read `RP_TERMINAL_PROVIDER` from the environment. Unset or
    /// blank means [`TerminalProviderKind::Mock`] (the out-of-the-box
    /// behaviour); an unrecognised value is an error, never a silent
    /// fallback to a different provider.
    pub fn from_env() -> Result<Self, TerminalConfigError> {
        match std::env::var("RP_TERMINAL_PROVIDER") {
            Ok(value) if !value.trim().is_empty() => TerminalProviderKind::from_str_opt(&value)
                .ok_or_else(|| {
                    TerminalConfigError::UnsupportedProvider(format!(
                        "RP_TERMINAL_PROVIDER={value:?} is not a known provider \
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

/// A resolved terminal selection: which provider to install and
/// which Stripe reader / location ids to use it with.
///
/// **Precedence — saved Admin hardware settings beat env vars,
/// which beat the built-in default** (post-v1.3.0 roadmap item 1):
///
/// * provider kind — saved `terminal_provider` when it names a
///   known provider, else `RP_TERMINAL_PROVIDER`, else `mock`.
/// * reader id — saved `terminal_reader_id` when non-empty, else
///   `STRIPE_TERMINAL_READER_ID`, else `RP_TERMINAL_READER_ID`.
/// * location id — saved `terminal_location_id` when non-empty,
///   else `STRIPE_TERMINAL_LOCATION_ID`, else
///   `RP_STRIPE_TERMINAL_LOCATION_ID`.
///
/// The Stripe SECRET KEY has no saved form: it always comes from
/// `RP_STRIPE_SECRET_KEY` / `STRIPE_API_KEY` in the environment and
/// is never stored in settings. `kind_source` / `reader_source` /
/// `location_source` name where each value came from (`"saved"`,
/// `"env"`, or `"default"`) so the Admin screen can show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTerminalSelection {
    pub kind: TerminalProviderKind,
    pub reader_id: Option<String>,
    pub location_id: Option<String>,
    pub kind_source: &'static str,
    pub reader_source: &'static str,
    pub location_source: &'static str,
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Resolve a terminal selection from its two sources: the saved
/// hardware settings (each `Option<&str>`) and the environment
/// (same shape — pass the raw env var values, or `None` when the
/// var is unset). Pure: no env access here, so tests can drive
/// every precedence branch without touching process env.
///
/// An unrecognised provider name in either source is an error,
/// never a silent fallback to a different provider.
pub fn resolve_terminal_selection(
    saved_provider: Option<&str>,
    saved_reader_id: Option<&str>,
    saved_location_id: Option<&str>,
    env_provider: Option<&str>,
    env_reader_id: Option<&str>,
    env_location_id: Option<&str>,
) -> Result<ResolvedTerminalSelection, TerminalConfigError> {
    let (kind, kind_source) = match non_empty(saved_provider) {
        Some(saved) => (
            TerminalProviderKind::from_str_opt(&saved).ok_or_else(|| {
                TerminalConfigError::UnsupportedProvider(format!(
                    "saved terminal provider {saved:?} is not a known provider (expected mock, standalone, stripe_terminal, or moneris)"
                ))
            })?,
            "saved",
        ),
        None => match non_empty(env_provider) {
            Some(env) => (
                TerminalProviderKind::from_str_opt(&env).ok_or_else(|| {
                    TerminalConfigError::UnsupportedProvider(format!(
                        "RP_TERMINAL_PROVIDER={env:?} is not a known provider (expected mock, standalone, stripe_terminal, or moneris)"
                    ))
                })?,
                "env",
            ),
            None => (TerminalProviderKind::Mock, "default"),
        },
    };
    let (reader_id, reader_source) = match non_empty(saved_reader_id) {
        Some(saved) => (Some(saved), "saved"),
        None => match non_empty(env_reader_id) {
            Some(env) => (Some(env), "env"),
            None => (None, "default"),
        },
    };
    let (location_id, location_source) = match non_empty(saved_location_id) {
        Some(saved) => (Some(saved), "saved"),
        None => match non_empty(env_location_id) {
            Some(env) => (Some(env), "env"),
            None => (None, "default"),
        },
    };
    Ok(ResolvedTerminalSelection {
        kind,
        reader_id,
        location_id,
        kind_source,
        reader_source,
        location_source,
    })
}

/// Read the terminal env vars and resolve against the saved
/// hardware settings (see [`resolve_terminal_selection`]).
pub fn resolve_terminal_selection_from_env(
    saved_provider: Option<&str>,
    saved_reader_id: Option<&str>,
    saved_location_id: Option<&str>,
) -> Result<ResolvedTerminalSelection, TerminalConfigError> {
    let env_var = |name: &str| std::env::var(name).ok();
    // Reader / location each have two env spellings; the first
    // non-empty one wins, matching `StripeTerminalConfig::from_env`.
    let env_reader = env_var("STRIPE_TERMINAL_READER_ID")
        .filter(|value| !value.trim().is_empty())
        .or_else(|| env_var("RP_TERMINAL_READER_ID"));
    let env_location = env_var("STRIPE_TERMINAL_LOCATION_ID")
        .filter(|value| !value.trim().is_empty())
        .or_else(|| env_var("RP_STRIPE_TERMINAL_LOCATION_ID"));
    resolve_terminal_selection(
        saved_provider,
        saved_reader_id,
        saved_location_id,
        env_var("RP_TERMINAL_PROVIDER").as_deref(),
        env_reader.as_deref(),
        env_location.as_deref(),
    )
}

/// Build the provider named by a resolved selection.
///
/// * `mock` → [`MockTerminal`].
/// * `standalone` → [`StandaloneTerminal`].
/// * `stripe_terminal` → [`StripeTerminal`] from the env secret key
///   plus the selection's reader / location ids; missing
///   credentials are [`TerminalConfigError::NotConfigured`] — the
///   caller falls back to Mock and must say so loudly. No live call
///   is attempted.
/// * `moneris` → [`MonerisTerminal`] from the env store id / API
///   token (`RP_MONERIS_STORE_ID`, `RP_MONERIS_API_TOKEN`); missing
///   credentials are [`TerminalConfigError::NotConfigured`] — the
///   caller falls back to Mock and must say so loudly. No live call
///   is attempted. The adapter itself is NOT VERIFIED LIVE (see
///   `rp_payments::moneris`).
pub fn terminal_provider_from_selection(
    selection: &ResolvedTerminalSelection,
) -> Result<Arc<dyn PaymentProvider>, TerminalConfigError> {
    use crate::moneris::MonerisTerminalConfig;
    use crate::stripe::StripeTerminalConfig;
    match selection.kind {
        TerminalProviderKind::Mock => Ok(Arc::new(MockTerminal::new())),
        TerminalProviderKind::Standalone => Ok(Arc::new(StandaloneTerminal::new())),
        TerminalProviderKind::StripeTerminal => StripeTerminalConfig::from_env_with_overrides(
            selection.reader_id.clone(),
            selection.location_id.clone(),
        )
        .map(|config| Arc::new(StripeTerminal::with_config(config)) as Arc<dyn PaymentProvider>)
        .map_err(|err| match err {
            PaymentError::MissingCredentials(message) | PaymentError::NotConfigured(message) => {
                TerminalConfigError::NotConfigured(message)
            }
            other => TerminalConfigError::InvalidConfig(other.to_string()),
        }),
        TerminalProviderKind::Moneris => MonerisTerminalConfig::from_env()
            .map(|config| {
                Arc::new(MonerisTerminal::with_config(config)) as Arc<dyn PaymentProvider>
            })
            .map_err(|err| match err {
                PaymentError::MissingCredentials(message)
                | PaymentError::NotConfigured(message) => {
                    TerminalConfigError::NotConfigured(message)
                }
                other => TerminalConfigError::InvalidConfig(other.to_string()),
            }),
    }
}

/// Select the configured provider from a resolved selection,
/// falling back to Mock when selection or credentials fail. Never
/// attempts a live call and never logs a credential; `note`
/// carries the human-readable reason (safe to print — it contains
/// no secret).
pub fn install_terminal_provider(selection: &ResolvedTerminalSelection) -> TerminalInstall {
    match terminal_provider_from_selection(selection) {
        Ok(provider) => TerminalInstall {
            provider,
            kind: selection.kind,
            fell_back_to_mock: false,
            note: format!(
                "terminal provider: {} (from {})",
                selection.kind.as_str(),
                selection.kind_source
            ),
        },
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

/// Build the provider named by `RP_TERMINAL_PROVIDER`.
///
/// * `mock` (or unset) → [`MockTerminal`].
/// * `standalone` → [`StandaloneTerminal`].
/// * `stripe_terminal` → [`StripeTerminal::from_env`]; missing
///   credentials are [`TerminalConfigError::NotConfigured`] — the
///   caller falls back to Mock and must say so loudly. No live call
///   is attempted.
/// * `moneris` → [`MonerisTerminal::from_env`]; missing
///   credentials are [`TerminalConfigError::NotConfigured`] — the
///   caller falls back to Mock and must say so loudly. No live call
///   is attempted.
/// * anything else → [`TerminalConfigError::UnsupportedProvider`].
pub fn terminal_provider_from_env() -> Result<Arc<dyn PaymentProvider>, TerminalConfigError> {
    let selection = resolve_terminal_selection_from_env(None, None, None)?;
    terminal_provider_from_selection(&selection)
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
    match resolve_terminal_selection_from_env(None, None, None) {
        Ok(selection) => install_terminal_provider(&selection),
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

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn saved_terminal_settings_beat_env_vars() {
        let resolved = resolve_terminal_selection(
            Some("stripe_terminal"),
            Some("tmr_saved"),
            Some("tml_saved"),
            Some("mock"),
            Some("tmr_env"),
            Some("tml_env"),
        )
        .unwrap();
        assert_eq!(resolved.kind, TerminalProviderKind::StripeTerminal);
        assert_eq!(resolved.kind_source, "saved");
        assert_eq!(resolved.reader_id.as_deref(), Some("tmr_saved"));
        assert_eq!(resolved.reader_source, "saved");
        assert_eq!(resolved.location_id.as_deref(), Some("tml_saved"));
        assert_eq!(resolved.location_source, "saved");
    }

    #[test]
    fn env_terminal_settings_apply_when_nothing_is_saved() {
        let resolved =
            resolve_terminal_selection(None, None, None, Some("standalone"), Some("tmr_env"), None)
                .unwrap();
        assert_eq!(resolved.kind, TerminalProviderKind::Standalone);
        assert_eq!(resolved.kind_source, "env");
        assert_eq!(resolved.reader_id.as_deref(), Some("tmr_env"));
        assert_eq!(resolved.reader_source, "env");
        assert_eq!(resolved.location_id, None);
        assert_eq!(resolved.location_source, "default");
    }

    #[test]
    fn no_saved_or_env_terminal_settings_default_to_mock() {
        let resolved = resolve_terminal_selection(None, None, None, None, None, None).unwrap();
        assert_eq!(resolved.kind, TerminalProviderKind::Mock);
        assert_eq!(resolved.kind_source, "default");
        assert_eq!(resolved.reader_id, None);
        assert_eq!(resolved.location_id, None);
    }

    #[test]
    fn blank_saved_terminal_values_fall_through_to_env() {
        // A saved blank/whitespace value is "unset", not a value —
        // the Admin save normalises blanks to None, and resolution
        // must agree so a cleared field really clears.
        let resolved = resolve_terminal_selection(
            Some("  "),
            Some(""),
            None,
            Some("mock"),
            Some("tmr_env"),
            Some("tml_env"),
        )
        .unwrap();
        assert_eq!(resolved.kind, TerminalProviderKind::Mock);
        assert_eq!(resolved.kind_source, "env");
        assert_eq!(resolved.reader_id.as_deref(), Some("tmr_env"));
        assert_eq!(resolved.location_id.as_deref(), Some("tml_env"));
    }

    #[test]
    fn unknown_terminal_provider_name_is_an_error_not_a_fallback() {
        assert!(matches!(
            resolve_terminal_selection(Some("square"), None, None, None, None, None),
            Err(TerminalConfigError::UnsupportedProvider(_))
        ));
        assert!(matches!(
            resolve_terminal_selection(None, None, None, Some("square"), None, None),
            Err(TerminalConfigError::UnsupportedProvider(_))
        ));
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
}
