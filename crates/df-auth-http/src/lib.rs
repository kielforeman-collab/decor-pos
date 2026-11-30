//! HTTP auth enforcement shared by `df-edge` and `df-api`
//! (Phase 7, v1.1; closes security-review findings F1–F4's HTTP
//! enforcement half — the session/token primitives live in
//! `df-auth` + `df-db::auth`, this crate only enforces them on
//! HTTP).
//!
//! Two pieces:
//!
//! * [`gate`] — an axum middleware (used with
//!   `middleware::from_fn_with_state`) that validates
//!   `Authorization: Bearer dfp_...` via
//!   [`df_db::validate_session_token`], rejects missing / invalid /
//!   expired / revoked tokens with **401 JSON**, enforces the
//!   route group's [`AuthRule`] with **403 JSON** (never 403 for a
//!   missing token), and inserts the validated [`AuthSession`] into
//!   request extensions for handlers that need the actor or the
//!   portal scope. WebSocket upgrades (`/ws/...`) also accept the
//!   token as a `?token=` query parameter, because a browser
//!   `WebSocket` cannot set an `Authorization` header.
//! * Login response DTOs ([`LoginResponse`], [`LogoutResponse`],
//!   [`OverrideVerifyResponse`]) — one shape for the edge and HQ
//!   login endpoints. Ids/timestamps are strings and `role` is the
//!   role name: `Uuid` / `DateTime` do not implement utoipa's
//!   `ToSchema`, and the OpenAPI document must stay free of data
//!   rows (it lists shapes only).
//!
//! [`test_support`] seeds staff + contractor users and mints real
//! tokens for the HTTP integration tests. Test code only.
//!
//! No COLORx code lives here or anywhere in Phase 7 (spec §9: the
//! Benjamin Moore COLORx integration is deferred post-v1.0).

use axum::extract::State;
use axum::http::header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE};
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, body::Body};
use chrono::{DateTime, Utc};
use df_auth::{AuthError, Permission, Role, Session};
use df_db::AnyPool;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

pub mod csrf;
pub mod hardening;
pub mod test_support;

pub use csrf::{
    COOKIE_SECURE_ENV, CSRF_COOKIE_NAME, CSRF_HEADER_NAME, clear_csrf_cookie,
    clear_csrf_cookie_header_value, cookie_csrf_token, cookie_secure_from_env,
    csrf_cookie_header_value, csrf_token_valid, generate_csrf_token, header_csrf_token,
    is_mutating_method, parse_cookie_secure, set_csrf_cookie,
};

pub use hardening::{
    AuthRateLimitConfig, AuthRateLimiter, DEFAULT_AUTH_RATE_LIMIT_MAX,
    DEFAULT_AUTH_RATE_LIMIT_WINDOW_SECS, DEFAULT_MAX_BODY_BYTES, HttpHardeningConfig,
    apply_http_hardening, auth_rate_limit,
};

/// Identity inserted on routes that accept either a staff session or a
/// scoped store service token (`AuthRule::AnyOfOrServiceScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncIdentity {
    /// Interactive staff session (`dfp_...`) holding the required permission.
    Staff(AuthSession),
    /// Unattended store service token (`dfs_...`) bound to a single store.
    ServiceToken {
        id: Uuid,
        org_id: Uuid,
        store_id: Uuid,
        label: String,
    },
}

/// The authenticated identity a request carries. Built by
/// [`gate`] from the validated [`Session`] and placed in request
/// extensions; handlers read it with
/// `Extension<AuthSession>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSession {
    pub user_id: Uuid,
    pub session_id: Uuid,
    pub role: Role,
    /// Contractor customer this session may access. `Some` only
    /// for `PortalContractor` sessions; `None` for staff.
    pub customer_id: Option<Uuid>,
}

impl AuthSession {
    pub fn from_session(session: &Session) -> Self {
        Self {
            user_id: session.user_id,
            session_id: session.id,
            role: session.role,
            customer_id: session.customer_id,
        }
    }

    pub fn has_permission(&self, permission: Permission) -> bool {
        self.role.has_permission(permission)
    }

    pub fn allows_any(&self, permissions: &[Permission]) -> bool {
        permissions
            .iter()
            .any(|permission| self.has_permission(*permission))
    }

    /// Portal scope (F4): a portal session may access exactly the
    /// contractor customer it was issued for — never another
    /// contractor's id, and never a staff session.
    pub fn may_access_customer(&self, customer_id: Uuid) -> bool {
        self.role == Role::PortalContractor && self.customer_id == Some(customer_id)
    }
}

/// What a gated route group requires, beyond a valid session.
#[derive(Debug, Clone)]
pub enum AuthRule {
    /// Any live session, any role (e.g. scheduling + timeclock:
    /// there is no scheduling permission in `df-auth` yet, so any
    /// authenticated staff member may use these routes — see
    /// `docs/auth.md`).
    Authenticated,
    /// A live session whose role holds at least one of these
    /// permissions (any-of, not all-of).
    AnyOf(Vec<Permission>),
    /// Either a live staff session holding one of `permissions` OR a
    /// live store service token (`dfs_...`) holding `scope`. Inserts
    /// [`SyncIdentity`] into request extensions (plus [`AuthSession`]
    /// for staff sessions). Service tokens are rejected with 403 on
    /// every other [`AuthRule`].
    AnyOfOrServiceScope {
        permissions: Vec<Permission>,
        scope: &'static str,
    },
    /// A live `PortalContractor` session. Handlers additionally
    /// check [`AuthSession::may_access_customer`] against the
    /// requested customer id — the gate alone cannot know which
    /// customer a route is about.
    Portal,
}

/// Axum state for [`gate`] (via `middleware::from_fn_with_state`):
/// the pool tokens validate against, plus the rule for the route
/// group. `pool` is `None` on an HQ instance started without
/// `--db` — protected routes then answer 503, like the admin
/// handlers did before Phase 7.
#[derive(Debug, Clone)]
pub struct Gate {
    pub pool: Option<AnyPool>,
    pub rule: AuthRule,
}

impl Gate {
    pub fn new(pool: Option<AnyPool>, rule: AuthRule) -> Self {
        Self { pool, rule }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ErrorBody {
    pub error: String,
}

fn error_json(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: message.into(),
        }),
    )
        .into_response()
}

fn unauthenticated() -> Response {
    error_json(
        StatusCode::UNAUTHORIZED,
        "invalid or expired session — log in again",
    )
}

/// `Authorization: Bearer <token>`, strict: anything else is "no
/// token", never a best-effort parse.
fn bearer_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    value
        .strip_prefix("Bearer ")
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// `?token=` fallback, for WebSocket upgrades only
/// (`/ws/...`): a browser `WebSocket` cannot set an
/// `Authorization` header. Tokens are base64url, so no
/// percent-decoding is needed. Deliberately not offered on other
/// routes — tokens in URLs end up in logs.
fn ws_query_token(req: &Request<Body>) -> Option<String> {
    if !req.uri().path().starts_with("/ws/") {
        return None;
    }
    let query = req.uri().query()?;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        if key == "token" && !value.is_empty() {
            Some(value.to_string())
        } else {
            None
        }
    })
}

// --- httpOnly session cookie -------------------------------------------------
//
// Post-v1.2.9 hardening: login/setup/counter-switch/portal-login set
// the session token as an `httpOnly` cookie (`SESSION_COOKIE_NAME`)
// so browser clients no longer need the token in `localStorage`
// (readable by any script on the origin). The JSON body still
// carries `token` (see [`LoginResponse`]): the native Tauri shell
// keeps it in memory only (no keychain plumbing exists there), and
// older Bearer clients keep working — the gate accepts either
// credential. The cookie is the browser path; the Bearer header is
// the native/legacy path. Neither is logged.
//
// CSRF, stated honestly (post-v1.3.0 roadmap item 3): the cookie
// is `SameSite=Lax` and both surfaces enforce the exact-origin
// CORS allowlist, so a cross-site page cannot make the browser
// send the cookie on a state-changing POST (Lax withholds it on
// cross-site sub-requests) — but that alone was not enough, so
// there is now a real double-submit CSRF token as well (see
// `csrf.rs`): login mints a random token in a readable cookie
// (`df-pos-csrf`) and the gate requires cookie-authenticated
// mutating requests to echo it back in the `X-CSRF-Token`
// header. Bearer-token requests are exempt (a Bearer <redacted> is
// not ambient browser state). The `Secure` flag on both cookies
// is off by default and enabled only with
// `DF_COOKIE_SECURE=true`, which requires a TLS reverse proxy /
// HTTPS origin — with it on over plain HTTP the cookie is never
// sent back and every request after login 401s. Do not expose
// these endpoints beyond the store network without TLS + the
// CSRF token (now present) in place.

/// Name of the httpOnly session cookie set on login/setup.
pub const SESSION_COOKIE_NAME: &str = "df-pos-session";

/// `Max-Age` for a session cookie from its `expires_at`: the
/// remaining lifetime in seconds, floored at 60 so a clock-skewed
/// expiry never produces a session cookie (immediate expiry).
fn cookie_max_age_secs(expires_at: DateTime<Utc>) -> i64 {
    (expires_at - Utc::now()).num_seconds().max(60)
}

/// Build the `Set-Cookie` value for a fresh session: `HttpOnly`
/// (JS cannot read it), `Path=/`, `SameSite=Lax` (see the CSRF
/// note above), `Max-Age` from the session expiry. `Secure` is
/// added only when `secure` is true — see
/// [`csrf::cookie_secure_from_env`]: the edge serves plain HTTP
/// on the LAN / loopback by default, so the flag defaults off.
pub fn session_cookie_header_value(token: &str, expires_at: DateTime<Utc>) -> String {
    session_cookie_header_value_secure(token, expires_at, false)
}

/// [`session_cookie_header_value`] with an explicit `Secure` flag.
pub fn session_cookie_header_value_secure(
    token: &str,
    expires_at: DateTime<Utc>,
    secure: bool,
) -> String {
    format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; Path=/; SameSite=Lax; Max-Age={}{}",
        cookie_max_age_secs(expires_at),
        if secure { "; Secure" } else { "" }
    )
}

/// Build the `Set-Cookie` value that clears the session cookie
/// (logout): same attributes, `Max-Age=0`, empty value.
pub fn clear_session_cookie_header_value() -> String {
    clear_session_cookie_header_value_secure(false)
}

/// [`clear_session_cookie_header_value`] with an explicit `Secure`
/// flag. The clear must carry `Secure` when the cookie was set
/// with it, or the browser keeps the live cookie.
pub fn clear_session_cookie_header_value_secure(secure: bool) -> String {
    format!(
        "{SESSION_COOKIE_NAME}=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0{}",
        if secure { "; Secure" } else { "" }
    )
}

/// Attach a session cookie to a response's headers.
pub fn set_session_cookie(headers: &mut HeaderMap, token: &str, expires_at: DateTime<Utc>) {
    set_session_cookie_secure(headers, token, expires_at, false)
}

/// Attach a session cookie to a response's headers, with the
/// `Secure` flag read from the environment
/// (`DF_COOKIE_SECURE=true` — see [`csrf::cookie_secure_from_env`]).
/// This is the variant the login handlers use; the plain
/// [`set_session_cookie`] keeps the LAN default (no `Secure`).
pub fn set_session_cookie_secure(
    headers: &mut HeaderMap,
    token: &str,
    expires_at: DateTime<Utc>,
    secure: bool,
) {
    if let Ok(value) = HeaderValue::from_str(&session_cookie_header_value_secure(
        token, expires_at, secure,
    )) {
        headers.append(SET_COOKIE, value);
    }
}

/// Attach a session cookie with the `Secure` flag from the
/// environment (see [`set_session_cookie_secure`]).
pub fn set_session_cookie_from_env(
    headers: &mut HeaderMap,
    token: &str,
    expires_at: DateTime<Utc>,
) {
    set_session_cookie_secure(headers, token, expires_at, cookie_secure_from_env());
}

/// Attach a session-clearing cookie to a response's headers.
pub fn clear_session_cookie(headers: &mut HeaderMap) {
    if let Ok(value) = HeaderValue::from_str(&clear_session_cookie_header_value()) {
        headers.append(SET_COOKIE, value);
    }
}

/// Attach a session-clearing cookie with the `Secure` flag from
/// the environment, matching how the cookie was set at login.
pub fn clear_session_cookie_from_env(headers: &mut HeaderMap) {
    let secure = cookie_secure_from_env();
    if let Ok(value) = HeaderValue::from_str(&clear_session_cookie_header_value_secure(secure)) {
        headers.append(SET_COOKIE, value);
    }
}

/// Attach both cookies a fresh login mints — the httpOnly session
/// cookie and the readable CSRF cookie — with the `Secure` flag
/// from the environment on each. The one call the login / setup /
/// counter-switch / portal-login handlers share, so the two
/// cookies can never drift apart (same `Max-Age`, same `Secure`).
pub fn set_session_and_csrf_cookies(
    headers: &mut HeaderMap,
    token: &str,
    csrf_token: &str,
    expires_at: DateTime<Utc>,
) {
    set_session_cookie_from_env(headers, token, expires_at);
    set_csrf_cookie(headers, csrf_token, expires_at);
}

/// Clear both cookies a logout revokes — session + CSRF — with
/// the `Secure` flag from the environment on each.
pub fn clear_session_and_csrf_cookies(headers: &mut HeaderMap) {
    clear_session_cookie_from_env(headers);
    clear_csrf_cookie(headers);
}

/// Read the session token out of a request's `Cookie` header, if
/// present. Session tokens are `dfp_` + base64url, so the value
/// never contains `;`, `,` or whitespace and needs no decoding.
/// Returns `None` when the cookie is absent or empty — never a
/// partial or malformed value.
pub fn cookie_session_token(headers: &HeaderMap) -> Option<String> {
    let cookie = headers.get(COOKIE)?.to_str().ok()?;
    cookie.split(';').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        if name.trim() == SESSION_COOKIE_NAME {
            let value = value.trim().to_string();
            (!value.is_empty()).then_some(value)
        } else {
            None
        }
    })
}

/// Validate the bearer token and enforce the route group's rule.
///
/// * No pool → 503 (HQ started without `--db`).
/// * No token, or a token `df_db::validate_session_token` /
///   `df_db::validate_service_token` rejects (unknown / expired /
///   revoked / inactive user) → **401**. The token failures are
///   deliberately one response: callers must not distinguish them.
/// * Valid token, wrong role or unpermitted service-token scope → **403**.
/// * Otherwise the identity ([`AuthSession`], and [`SyncIdentity`] on
///   [`AuthRule::AnyOfOrServiceScope`]) is inserted into request
///   extensions and the request proceeds.
///
/// Credential order: `Authorization: Bearer` first, then the
/// httpOnly session cookie, then `?token=` on WebSocket upgrades
/// only. A Bearer token is never read from the cookie and a cookie
/// token is never logged. Cookie-authenticated state-changing
/// requests additionally need a valid double-submit CSRF token
/// (see [`csrf`]) — Bearer requests do not.
pub async fn gate(State(gate): State<Gate>, mut req: Request<Body>, next: Next) -> Response {
    let Some(pool) = &gate.pool else {
        return error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "no database configured for this API instance — restart with --db <url> --org-id <uuid>",
        );
    };
    let token = bearer_token(req.headers())
        .map(|token| (token, false))
        .or_else(|| cookie_session_token(req.headers()).map(|token| (token, true)))
        .or_else(|| ws_query_token(&req).map(|token| (token, false)));
    let Some((token, via_cookie)) = token else {
        return unauthenticated();
    };

    if token.starts_with(df_auth::SERVICE_TOKEN_PREFIX) {
        let service_token = match df_db::validate_service_token(pool, &token).await {
            Ok(t) => t,
            Err(AuthError::InvalidSession | AuthError::AccountInactive) => {
                return unauthenticated();
            }
            Err(_) => {
                return error_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "service token validation failed",
                );
            }
        };
        let allowed = match &gate.rule {
            AuthRule::AnyOfOrServiceScope { scope, .. } => service_token.has_scope(scope),
            _ => false,
        };
        if !allowed {
            return error_json(
                StatusCode::FORBIDDEN,
                "service token is not permitted on this route",
            );
        }
        req.extensions_mut().insert(SyncIdentity::ServiceToken {
            id: service_token.id,
            org_id: service_token.org_id,
            store_id: service_token.store_id,
            label: service_token.label,
        });
        return next.run(req).await;
    }

    let session = match df_db::validate_session_token(pool, &token).await {
        Ok(session) => session,
        Err(AuthError::InvalidSession | AuthError::AccountInactive) => {
            return unauthenticated();
        }
        Err(err) => {
            // A database failure validating the session: 500, and
            // never the DB error text (it can name tables).
            let _ = err;
            return error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "session validation failed",
            );
        }
    };
    let auth = AuthSession::from_session(&session);
    // CSRF (post-v1.3.0 roadmap item 3): a cookie-authenticated
    // state-changing request must echo the double-submit token
    // (`X-CSRF-Token` == `df-pos-csrf` cookie). Bearer / service /
    // WebSocket-query credentials are not ambient browser state,
    // so they are exempt — and reads never need a token. A bad or
    // missing CSRF token is 403 (the session itself was valid).
    // This runs after the role check's inputs are known but before
    // the request reaches a handler, so a rejected mutation writes
    // nothing.
    if via_cookie && is_mutating_method(req.method()) && !csrf_token_valid(req.headers()) {
        return error_json(
            StatusCode::FORBIDDEN,
            "missing or invalid CSRF token — send X-CSRF-Token matching the df-pos-csrf cookie",
        );
    }
    let (allowed, insert_sync_identity) = match &gate.rule {
        AuthRule::Authenticated => (true, false),
        AuthRule::AnyOf(permissions) => (auth.allows_any(permissions), false),
        AuthRule::AnyOfOrServiceScope { permissions, .. } => (auth.allows_any(permissions), true),
        AuthRule::Portal => (auth.role == Role::PortalContractor, false),
    };
    if !allowed {
        return error_json(
            StatusCode::FORBIDDEN,
            format!("role {:?} may not use this route", auth.role),
        );
    }
    if insert_sync_identity {
        req.extensions_mut()
            .insert(SyncIdentity::Staff(auth.clone()));
    }
    req.extensions_mut().insert(auth);
    next.run(req).await
}

// --- login DTOs -----------------------------------------------------------

/// A successful login: the presented token (returned exactly once
/// — browser clients ignore it in favour of the httpOnly session
/// cookie set alongside this response; the native Tauri shell keeps
/// it in memory only) plus the identity the session carries. Built
/// from [`df_db::LoginOutcome`].
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LoginResponse {
    pub token: String,
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub customer_id: Option<String>,
    pub expires_at: String,
    /// The double-submit CSRF token minted with this session
    /// (post-v1.3.0 roadmap item 3): clients echo it as the
    /// `X-CSRF-Token` header on state-changing requests. `None`
    /// for logins that do not set cookies (native Tauri IPC
    /// logins) — CSRF does not apply there. Omitted from the JSON
    /// when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csrf_token: Option<String>,
}

impl LoginResponse {
    pub fn from_outcome(outcome: &df_db::LoginOutcome) -> Self {
        Self::from_outcome_with_csrf(outcome, None)
    }

    /// [`from_outcome`] with the CSRF token minted for this
    /// session — the variant the HTTP login handlers use.
    pub fn from_outcome_with_csrf(
        outcome: &df_db::LoginOutcome,
        csrf_token: Option<String>,
    ) -> Self {
        Self {
            token: outcome.token.clone(),
            user_id: outcome.user.id.to_string(),
            email: outcome.user.email.clone(),
            display_name: outcome.user.display_name.clone(),
            role: outcome.session.role.as_str().to_string(),
            customer_id: outcome.session.customer_id.map(|id| id.to_string()),
            expires_at: outcome.session.expires_at.to_rfc3339(),
            csrf_token,
        }
    }
}

/// `POST /auth/logout`: the presented session was revoked.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LogoutResponse {
    pub revoked: bool,
}

/// A successful manager-override verification: audit fields only —
/// no credential material is ever carried back.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct OverrideVerifyResponse {
    pub approved: bool,
    pub approver_user_id: String,
    pub approver_role: String,
    pub method: String,
    pub approved_at: String,
}

impl OverrideVerifyResponse {
    pub fn from_approval(approval: &df_auth::OverrideApproval) -> Self {
        Self {
            approved: true,
            approver_user_id: approval.approver_user_id.to_string(),
            approver_role: approval.approver_role.as_str().to_string(),
            method: match approval.method {
                df_auth::OverrideMethod::Password => "password".to_string(),
                df_auth::OverrideMethod::Pin => "pin".to_string(),
            },
            approved_at: approval.approved_at.to_rfc3339(),
        }
    }
}

/// Map a login-service [`AuthError`] to an HTTP status + message.
/// Login failures are a generic 401 (the boundary must not reveal
/// which emails exist or which accounts are active); a portal user
/// with no linked customer is a 403 config error, a non-manager
/// approver is a 403, and a database failure is a 500 without the
/// DB text.
pub fn login_error(err: AuthError) -> (StatusCode, Json<ErrorBody>) {
    match err {
        AuthError::InvalidCredentials | AuthError::AccountInactive => (
            StatusCode::UNAUTHORIZED,
            Json(ErrorBody {
                error: "invalid credentials".to_string(),
            }),
        ),
        AuthError::PortalNotLinked => (
            StatusCode::FORBIDDEN,
            Json(ErrorBody {
                error: "portal user has no linked customer".to_string(),
            }),
        ),
        AuthError::PermissionDenied(message) => {
            (StatusCode::FORBIDDEN, Json(ErrorBody { error: message }))
        }
        AuthError::InvalidSession => (
            StatusCode::UNAUTHORIZED,
            Json(ErrorBody {
                error: "invalid or expired session".to_string(),
            }),
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "login failed".to_string(),
            }),
        ),
    }
}

/// Map a first-run setup [`df_db::SetupError`] to an HTTP status
/// and message. Already-setup is **409** (and creates nothing),
/// bad input is **400**, and a database failure is a **500**
/// without the DB text (it can name tables).
pub fn setup_error(err: df_db::SetupError) -> (StatusCode, Json<ErrorBody>) {
    match err {
        df_db::SetupError::AlreadySetup => (
            StatusCode::CONFLICT,
            Json(ErrorBody {
                error: "setup already complete — a user already exists".to_string(),
            }),
        ),
        df_db::SetupError::InvalidInput(message) => {
            (StatusCode::BAD_REQUEST, Json(ErrorBody { error: message }))
        }
        df_db::SetupError::Database(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "setup failed".to_string(),
            }),
        ),
    }
}

/// `GET /auth/setup-status`: whether first-run setup is still
/// needed — exactly when the users table is empty. Shared by the
/// edge (`GET /pos/auth/setup-status`) and HQ (`GET
/// /api/v1/auth/setup-status`) handlers; the caller only supplies
/// the pool.
pub async fn setup_status_response(
    pool: &AnyPool,
) -> Result<Json<SetupStatusResponse>, (StatusCode, Json<ErrorBody>)> {
    match df_db::count_users(pool).await {
        Ok(count) => Ok(Json(SetupStatusResponse {
            needs_setup: count == 0,
        })),
        Err(_) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "setup status check failed".to_string(),
            }),
        )),
    }
}

/// `POST /auth/setup`: create the first Admin and return a
/// [`LoginResponse`] for them, so the GUI logs the new admin
/// straight in without a second call. Shared by the edge (`POST
/// /pos/auth/setup`) and HQ (`POST /api/v1/auth/setup`) handlers;
/// the caller only supplies the pool and its configured org id.
/// Success is **201**; a second setup is **409** and creates
/// nothing (see [`df_db::setup_first_admin`]).
pub async fn setup_admin_response(
    pool: &AnyPool,
    org_id: Uuid,
    body: SetupRequest,
) -> Result<(StatusCode, Json<LoginResponse>), (StatusCode, Json<ErrorBody>)> {
    df_db::setup_first_admin(
        pool,
        org_id,
        &body.email,
        body.display_name.as_deref(),
        &body.password,
    )
    .await
    .map(|outcome| {
        (
            StatusCode::CREATED,
            Json(LoginResponse::from_outcome(&outcome)),
        )
    })
    .map_err(setup_error)
}

/// `POST /auth/setup` request: the first admin's credentials.
/// There is deliberately **no role field** — the created user is
/// always Admin — and unknown fields are rejected, so a `role`
/// parameter cannot slip through silently. `display_name` is
/// optional: when missing or blank it defaults to the email local
/// part (see [`df_db::setup_first_admin`]).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupRequest {
    pub email: String,
    pub display_name: Option<String>,
    pub password: String,
}

/// `GET /auth/setup-status` response: `needs_setup` is true
/// exactly when the users table is empty.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SetupStatusResponse {
    pub needs_setup: bool,
}

/// The current UTC time, for `expires_at` comparisons in tests.
/// (A one-line re-export so callers do not need a chrono import.)
pub fn now_utc() -> DateTime<Utc> {
    Utc::now()
}

#[cfg(test)]
mod cookie_tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn session_cookie_is_httponly_samesite_lax_with_max_age() {
        let expires = Utc::now() + Duration::hours(8);
        let value = session_cookie_header_value("dfp_testtoken", expires);
        assert!(value.starts_with("df-pos-session=dfp_testtoken;"));
        assert!(value.contains("; HttpOnly;"));
        assert!(value.contains("; Path=/;"));
        assert!(value.contains("; SameSite=Lax;"));
        assert!(value.contains("; Max-Age="));
        assert!(
            !value.contains("Secure"),
            "no Secure flag on plain-HTTP LAN"
        );
        let max_age: i64 = value.split("Max-Age=").nth(1).unwrap().parse().unwrap();
        assert!((max_age - 8 * 3600).abs() <= 5);
    }

    #[test]
    fn session_cookie_max_age_floors_at_60s() {
        let past = Utc::now() - Duration::hours(1);
        let value = session_cookie_header_value("dfp_x", past);
        assert!(value.ends_with("; Max-Age=60"));
    }

    #[test]
    fn session_cookie_secure_flag_follows_toggle() {
        let expires = Utc::now() + Duration::hours(8);
        let plain = session_cookie_header_value_secure("dfp_x", expires, false);
        assert!(!plain.contains("Secure"), "off: {plain}");
        let secure = session_cookie_header_value_secure("dfp_x", expires, true);
        assert!(secure.contains("; Secure"), "on: {secure}");
        assert!(secure.contains("; HttpOnly;"), "still httpOnly: {secure}");
        assert_eq!(
            clear_session_cookie_header_value_secure(true),
            "df-pos-session=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0; Secure"
        );
        assert_eq!(
            clear_session_cookie_header_value_secure(false),
            "df-pos-session=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0"
        );
    }

    #[test]
    fn clear_session_cookie_expires_immediately() {
        let value = clear_session_cookie_header_value();
        assert_eq!(
            value,
            "df-pos-session=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0"
        );
    }

    #[test]
    fn cookie_session_token_parses_cookie_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_static("other=1; df-pos-session=dfp_abc123; theme=dark"),
        );
        assert_eq!(
            cookie_session_token(&headers).as_deref(),
            Some("dfp_abc123")
        );
        // Absent cookie, empty value, and a lookalike name are all None.
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, HeaderValue::from_static("other=1"));
        assert_eq!(cookie_session_token(&headers), None);
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, HeaderValue::from_static("df-pos-session=;"));
        assert_eq!(cookie_session_token(&headers), None);
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_static("df-pos-session-evil=dfp_nope"),
        );
        assert_eq!(cookie_session_token(&headers), None);
    }
}
