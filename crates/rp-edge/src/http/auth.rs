//! Edge authentication, first-run admin setup, and manager override
//! handlers (Phase 7 / v1.2.1).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use chrono::DateTime;
use rp_auth::OverrideCredential;
use rp_auth_http::{
    AuthSession, LoginResponse, LogoutResponse, OverrideVerifyResponse, SetupRequest,
    SetupStatusResponse, clear_session_and_csrf_cookies, generate_csrf_token, login_error,
    set_session_and_csrf_cookies, setup_admin_response, setup_status_response,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ErrorResponse, err_response};
use crate::edge::Edge;

// --- auth endpoints (Phase 7, v1.1) ---------------------------------------
// Public by design: these are how a session is obtained. Login
// failures are a generic 401 (see `rp_auth_http::login_error`) —
// the boundary must not reveal which emails exist or which
// accounts are active.
//
// Post-v1.2.9: every handler that mints a session also sets the
// httpOnly session cookie (`rp-pos-session`; see `rp_auth_http`)
// alongside the JSON body, which still carries `token` for the
// native Tauri shell (memory-only there) and older Bearer clients.
// Logout clears the cookie. The gate accepts either credential.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeLoginRequest {
    pub email: String,
    pub password: String,
    /// Portal remember-me (30-day session) — only meaningful for a
    /// `PortalContractor`; staff sessions are always 8 hours.
    pub remember_me: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeCounterSwitchRequest {
    /// Identifies the user: an Argon2id hash cannot be searched,
    /// so a bare PIN/badge cannot name its user (see
    /// `rp_auth::login` docs).
    pub email: String,
    pub pin: Option<String>,
    pub badge_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeOverrideVerifyRequest {
    pub user_id: String,
    pub pin: String,
    pub reason_code: String,
}

type AuthResult<T> = Result<Json<T>, (StatusCode, Json<rp_auth_http::ErrorBody>)>;

/// A login response with its session cookie attached: the raw
/// token (never logged) + the session expiry drive the cookie.
/// Post-v1.3.0 the CSRF cookie is minted alongside it and the
/// token is also returned in the body (`LoginResponse.csrf_token`).
type CookieAuthResult =
    Result<(HeaderMap, Json<LoginResponse>), (StatusCode, Json<rp_auth_http::ErrorBody>)>;

fn with_session_cookie(outcome: rp_db::LoginOutcome) -> (HeaderMap, Json<LoginResponse>) {
    let csrf_token = generate_csrf_token();
    let mut headers = HeaderMap::new();
    set_session_and_csrf_cookies(
        &mut headers,
        &outcome.token,
        &csrf_token,
        outcome.session.expires_at,
    );
    (
        headers,
        Json(LoginResponse::from_outcome_with_csrf(
            &outcome,
            Some(csrf_token),
        )),
    )
}

pub(super) async fn edge_login(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<EdgeLoginRequest>,
) -> CookieAuthResult {
    rp_db::login_with_password(
        edge.pool(),
        &body.email,
        &body.password,
        body.remember_me.unwrap_or(false),
    )
    .await
    .map(with_session_cookie)
    .map_err(login_error)
}

/// First-run setup status: `{"needs_setup": true}` exactly while
/// the users table is empty. Public — the GUI asks this before
/// any user exists, so there is no session to gate on.
pub(super) async fn edge_setup_status(
    State(edge): State<Arc<Edge>>,
) -> AuthResult<SetupStatusResponse> {
    setup_status_response(edge.pool()).await
}

/// First-run setup: create the first Admin and return a
/// [`LoginResponse`] for them (201), so the GUI logs the new admin
/// straight in. The admin belongs to the edge's configured org
/// (`EdgeConfig.org_id`) — no org is invented and none is taken
/// from the request. A second setup is 409 and creates nothing.
/// Public — like login, this is how the first session is obtained.
pub(super) async fn edge_setup(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<SetupRequest>,
) -> Result<(StatusCode, HeaderMap, Json<LoginResponse>), (StatusCode, Json<rp_auth_http::ErrorBody>)>
{
    let (status, Json(login)) =
        setup_admin_response(edge.pool(), edge.config().org_id, body).await?;
    let mut login = login;
    let mut headers = HeaderMap::new();
    if let Ok(expires_at) = DateTime::parse_from_rfc3339(&login.expires_at) {
        let csrf_token = generate_csrf_token();
        set_session_and_csrf_cookies(
            &mut headers,
            &login.token,
            &csrf_token,
            expires_at.with_timezone(&chrono::Utc),
        );
        login.csrf_token = Some(csrf_token);
    }
    Ok((status, headers, Json(login)))
}

pub(super) async fn edge_counter_switch(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<EdgeCounterSwitchRequest>,
) -> CookieAuthResult {
    if let Some(pin) = &body.pin {
        return rp_db::login_with_pin(edge.pool(), &body.email, pin)
            .await
            .map(with_session_cookie)
            .map_err(login_error);
    }
    if let Some(badge) = &body.badge_token {
        return rp_db::login_with_badge(edge.pool(), &body.email, badge)
            .await
            .map(with_session_cookie)
            .map_err(login_error);
    }
    Err((
        StatusCode::BAD_REQUEST,
        Json(rp_auth_http::ErrorBody {
            error: "counter-switch needs a pin or a badge_token".to_string(),
        }),
    ))
}

pub(super) async fn edge_portal_login(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<EdgeLoginRequest>,
) -> CookieAuthResult {
    rp_db::login_portal(
        edge.pool(),
        &body.email,
        &body.password,
        body.remember_me.unwrap_or(false),
    )
    .await
    .map(with_session_cookie)
    .map_err(login_error)
}

pub(super) async fn edge_logout(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
) -> Result<(HeaderMap, Json<LogoutResponse>), (StatusCode, Json<ErrorResponse>)> {
    match rp_db::revoke_session(edge.pool(), auth.session_id).await {
        Ok(()) => {
            let mut headers = HeaderMap::new();
            clear_session_and_csrf_cookies(&mut headers);
            Ok((headers, Json(LogoutResponse { revoked: true })))
        }
        Err(err) => Err(err_response(err.into())),
    }
}

pub(super) async fn edge_override_verify(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<EdgeOverrideVerifyRequest>,
) -> AuthResult<OverrideVerifyResponse> {
    if body.reason_code.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(rp_auth_http::ErrorBody {
                error: "reason_code is required".to_string(),
            }),
        ));
    }
    let user_id = Uuid::parse_str(&body.user_id).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(rp_auth_http::ErrorBody {
                error: format!("user_id is not a UUID: {:?}", body.user_id),
            }),
        )
    })?;
    // Unknown approver id is a generic 401, like an unknown email.
    let user = rp_db::get_user_by_id(edge.pool(), user_id)
        .await
        .map_err(|_| login_error(rp_auth::AuthError::InvalidCredentials))?;
    rp_db::verify_manager_override(edge.pool(), &user.email, &OverrideCredential::Pin(body.pin))
        .await
        .map(|approval| Json(OverrideVerifyResponse::from_approval(&approval)))
        .map_err(login_error)
}

// --- account theme preference (shared themes) --------------------------
// The signed-in account's saved theme pick (`users.theme`,
// migration `0023_user_theme`). Any authenticated session may read
// and write its OWN pick only — the user id comes from the session
// (`Extension<AuthSession>`), never from the request body, so one
// account cannot set another's theme. The storefront has no
// sign-in and never calls these; it keeps its local choice.
//
// The canonical list of ids lives in the frontend
// (`apps/shared-themes/themes.ts`, `BUILTIN_THEMES`); the server
// accepts exactly those five and 400s anything else. Custom themes
// stay browser-local on the desktop and are never sent here.

/// The five builtin theme ids — the only values the account
/// preference may hold. Keep in step with `BUILTIN_THEMES` in
/// `apps/shared-themes/themes.ts`.
pub const BUILTIN_THEME_IDS: [&str; 5] = ["expanse", "mono", "dark", "lcars", "tos"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeResponse {
    /// The account's saved pick, or `None` when it has never
    /// picked one (the browser-local choice / default applies).
    pub theme: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateThemeRequest {
    /// The theme to save, or `None` to clear the account pick.
    pub theme: Option<String>,
}

fn bad_theme(theme: &str) -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrorResponse {
            error: format!(
                "unknown theme {theme:?} — expected one of: {}",
                BUILTIN_THEME_IDS.join(", ")
            ),
        }),
    )
}

pub(super) async fn get_my_theme(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
) -> Result<Json<ThemeResponse>, (StatusCode, Json<ErrorResponse>)> {
    let theme = rp_db::get_user_theme(edge.pool(), auth.user_id)
        .await
        .map_err(|e| err_response(e.into()))?;
    Ok(Json(ThemeResponse { theme }))
}

pub(super) async fn update_my_theme(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
    Json(body): Json<UpdateThemeRequest>,
) -> Result<Json<ThemeResponse>, (StatusCode, Json<ErrorResponse>)> {
    if let Some(theme) = body.theme.as_deref() {
        if !BUILTIN_THEME_IDS.contains(&theme) {
            return Err(bad_theme(theme));
        }
    }
    rp_db::set_user_theme(edge.pool(), auth.user_id, body.theme.as_deref())
        .await
        .map_err(|e| err_response(e.into()))?;
    Ok(Json(ThemeResponse { theme: body.theme }))
}
