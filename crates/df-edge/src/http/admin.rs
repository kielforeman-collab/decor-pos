//! Edge Admin HTTP handlers: store settings & tax/eco-fee jurisdiction,
//! staff/user management, and store service tokens (`dfs_...`).
//!
//! RBAC gates (wired in `http/mod.rs`):
//! * `GET /admin/store` — `Permission::SyncIngest` (Manager / Admin)
//! * `POST /admin/store` — `Permission::SystemAdmin` (Admin only)
//! * `GET /admin/hardware` — `Permission::SyncIngest` (Manager / Admin)
//! * `POST /admin/hardware` — `Permission::SystemAdmin` (Admin only)
//! * `GET /admin/finance-charge-settings` — `Permission::SyncIngest` (Manager / Admin)
//! * `POST /admin/finance-charge-settings` — `Permission::SystemAdmin` (Admin only)
//!   (post-v1.3.0 roadmap item 1: persistent hardware & terminal
//!   settings — receipt/ZPL printer targets + terminal provider /
//!   reader / location ids; saving re-applies them to the running
//!   edge immediately, no restart)
//! * `GET /admin/users`, `POST /admin/users`, `POST /admin/users/{id}`,
//!   `POST /admin/users/{id}/revoke-sessions` — `Permission::UserManage` (Admin only)
//! * `GET /admin/service-tokens`, `POST /admin/service-tokens`,
//!   `POST /admin/service-tokens/{id}/revoke` — `Permission::UserManage` (Admin only)
//! * `GET /admin/backups`, `POST /admin/backups`,
//!   `POST /admin/backups/{name}/restore` — `Permission::SystemAdmin` (Admin only)
//!   (post-v1.2.9: local SQLite backup & restore — see `crate::backup`;
//!   restore is staged and applies on the next restart, never live)
//!
//! Security invariants:
//! * Password, PIN, badge, and service-token hashes are NEVER returned.
//! * Raw `dfs_` service tokens are returned exactly once on `201 Created`.
//! * An admin cannot deactivate or demote their own active account.

use std::str::FromStr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use chrono::Duration;
use df_auth::{
    Role, SCOPE_SYNC_INGEST, ServiceToken, hash_badge_token, hash_password, hash_pin, role_from_id,
};
use df_auth_http::AuthSession;
use df_db::models::{FinanceChargeSettings, HardwareSettings, Store, UserRow};
use df_db::{DbError, NewUser};
use df_domain::tax::{Country, eco_fee_presets, find_tax_rule, tax_presets};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ErrorResponse, HandlerResult, err_response};
use crate::backup::{self, BackupError, BackupInfo, PendingRestore};
use crate::edge::{Edge, HardwareApplyOutcome};
use crate::error::EdgeError;
use crate::payments::{TerminalProviderKind, resolve_terminal_selection_from_env};

// --- Store settings & tax/eco jurisdiction --------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaxPresetComponentView {
    pub kind: String,
    /// Exact decimal rate fraction (e.g. `"0.0725"` for 7.25%).
    pub rate: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaxJurisdictionPresetView {
    pub country_code: String,
    pub region_code: String,
    pub total_rate: String,
    pub components: Vec<TaxPresetComponentView>,
    pub eco_fee_rule_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreSettingsResponse {
    pub store: Store,
    /// Active preset rule matched by `(store.country_code, store.region_code)`,
    /// or `None` when the jurisdiction has no built-in tax preset (tax = 0).
    pub active_tax_preset: Option<TaxJurisdictionPresetView>,
    /// Number of built-in PaintCare / Canadian stewardship eco-fee rules
    /// matching `(store.country_code, store.region_code)`.
    pub active_eco_fee_rule_count: usize,
    /// All shipped US/CA tax/eco presets for UI guidance & selection.
    pub available_presets: Vec<TaxJurisdictionPresetView>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateStoreSettingsRequest {
    pub code: Option<String>,
    pub name: Option<String>,
    pub country_code: Option<String>,
    pub region_code: Option<String>,
    pub postal_code: Option<String>,
    pub currency: Option<String>,
    pub timezone: Option<String>,
    pub is_warehouse: Option<bool>,
}

fn country_code_str(country: Country) -> &'static str {
    match country {
        Country::Us => "US",
        Country::Ca => "CA",
    }
}

fn parse_country(code: &str) -> Option<Country> {
    match code {
        "US" => Some(Country::Us),
        "CA" => Some(Country::Ca),
        _ => None,
    }
}

fn build_store_settings_response(store: Store) -> StoreSettingsResponse {
    let presets = tax_presets();
    let eco_rules = eco_fee_presets();

    let count_eco = |country: Country, region: &str| -> usize {
        eco_rules
            .iter()
            .filter(|r| r.country == country && r.region == region)
            .count()
    };

    let available_presets: Vec<TaxJurisdictionPresetView> = presets
        .iter()
        .map(|rule| TaxJurisdictionPresetView {
            country_code: country_code_str(rule.country).to_string(),
            region_code: rule.region.clone(),
            total_rate: rule.total_rate().to_string(),
            components: rule
                .components
                .iter()
                .map(|c| TaxPresetComponentView {
                    kind: c.kind.code().to_string(),
                    rate: c.rate.to_string(),
                })
                .collect(),
            eco_fee_rule_count: count_eco(rule.country, &rule.region),
        })
        .collect();

    let (active_tax_preset, active_eco_fee_rule_count) = match parse_country(&store.country_code) {
        Some(country) => {
            let eco_count = count_eco(country, &store.region_code);
            let tax = find_tax_rule(&presets, country, &store.region_code).map(|rule| {
                TaxJurisdictionPresetView {
                    country_code: country_code_str(rule.country).to_string(),
                    region_code: rule.region.clone(),
                    total_rate: rule.total_rate().to_string(),
                    components: rule
                        .components
                        .iter()
                        .map(|c| TaxPresetComponentView {
                            kind: c.kind.code().to_string(),
                            rate: c.rate.to_string(),
                        })
                        .collect(),
                    eco_fee_rule_count: eco_count,
                }
            });
            (tax, eco_count)
        }
        None => (None, 0),
    };

    StoreSettingsResponse {
        store,
        active_tax_preset,
        active_eco_fee_rule_count,
        available_presets,
    }
}

pub(super) async fn get_store_settings(
    State(edge): State<Arc<Edge>>,
) -> HandlerResult<StoreSettingsResponse> {
    let store = match df_db::get_store(edge.pool(), edge.config().store_id).await {
        Ok(store) => store,
        Err(DbError::NotFound(_)) => {
            edge.ensure_configured_store(None, None)
                .await
                .map_err(err_response)?;
            df_db::get_store(edge.pool(), edge.config().store_id)
                .await
                .map_err(|e| err_response(e.into()))?
        }
        Err(err) => return Err(err_response(err.into())),
    };
    Ok(Json(build_store_settings_response(store)))
}

pub(super) async fn update_store_settings(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<UpdateStoreSettingsRequest>,
) -> HandlerResult<StoreSettingsResponse> {
    let mut store = match df_db::get_store(edge.pool(), edge.config().store_id).await {
        Ok(store) => store,
        Err(DbError::NotFound(_)) => {
            edge.ensure_configured_store(None, None)
                .await
                .map_err(err_response)?;
            df_db::get_store(edge.pool(), edge.config().store_id)
                .await
                .map_err(|e| err_response(e.into()))?
        }
        Err(err) => return Err(err_response(err.into())),
    };

    if let Some(code) = body.code {
        let trimmed = code.trim().to_ascii_uppercase();
        if trimmed.is_empty() {
            return Err(err_response(EdgeError::InvalidInput(
                "store code must not be blank".to_string(),
            )));
        }
        store.code = trimmed;
    }
    if let Some(name) = body.name {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return Err(err_response(EdgeError::InvalidInput(
                "store name must not be blank".to_string(),
            )));
        }
        store.name = trimmed;
    }
    if let Some(country_code) = body.country_code {
        store.country_code = country_code.trim().to_ascii_uppercase();
    }
    if let Some(region_code) = body.region_code {
        store.region_code = region_code.trim().to_ascii_uppercase();
    }
    if let Some(postal_code) = body.postal_code {
        store.postal_code = postal_code.trim().to_string();
    }
    if let Some(currency) = body.currency {
        let normalized = currency.trim().to_ascii_uppercase();
        if normalized != "USD" && normalized != "CAD" {
            return Err(err_response(EdgeError::InvalidInput(format!(
                "unsupported currency {normalized:?} (expected USD or CAD)"
            ))));
        }
        store.currency = normalized;
    }
    if let Some(timezone) = body.timezone {
        let trimmed = timezone.trim().to_string();
        if trimmed.is_empty() {
            return Err(err_response(EdgeError::InvalidInput(
                "timezone must not be blank".to_string(),
            )));
        }
        store.timezone = trimmed;
    }
    if let Some(is_warehouse) = body.is_warehouse {
        store.is_warehouse = is_warehouse;
    }

    df_db::update_store(edge.pool(), &store)
        .await
        .map_err(|e| err_response(e.into()))?;

    // A saved currency takes effect immediately: the running edge
    // prices and validates in the store row's currency, so changing
    // it here needs no restart and no env var.
    edge.apply_store_currency().await;

    Ok(Json(build_store_settings_response(store)))
}

// --- Hardware & terminal settings (post-v1.3.0 roadmap item 1) -----------

/// What the Admin screen sends to `POST /admin/hardware`. Every
/// field is the whole-form value: a missing field or an explicit
/// `null` / blank string clears that setting back to "unset" (env
/// vars / defaults govern again). Ports are `i32` on the wire so a
/// bad value can be rejected with a 400 instead of silently
/// truncating; the valid range is 1–65535.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateHardwareSettingsRequest {
    pub receipt_printer_host: Option<String>,
    pub receipt_printer_port: Option<i32>,
    pub zpl_printer_host: Option<String>,
    pub zpl_printer_port: Option<i32>,
    pub terminal_provider: Option<String>,
    pub terminal_reader_id: Option<String>,
    pub terminal_location_id: Option<String>,
}

/// `GET /admin/hardware` (and the `POST` response): the saved row
/// plus the *effective* terminal selection after saved-over-env
/// resolution — i.e. what was *asked for* — so the Admin screen can
/// show what is actually in use and where each value came from.
/// What actually got *installed* (after the no-credentials Mock
/// fallback, if any) is in `applied.terminal_provider` on the
/// `POST` response. `stripe_secret_configured`
/// is a boolean only — the secret key itself is never returned,
/// stored, or logged. `applied` is `Some` only on the `POST`
/// response: the outcome of re-applying the saved settings to the
/// running edge (provider installed, printers installed, fallback
/// note when a `stripe_terminal` selection had no env secret key).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareSettingsResponse {
    pub settings: HardwareSettings,
    pub effective_terminal_provider: String,
    /// `"saved"`, `"env"`, or `"default"` — see
    /// `df_payments::ResolvedTerminalSelection`.
    pub terminal_provider_source: String,
    pub effective_terminal_reader_id: Option<String>,
    pub terminal_reader_source: String,
    pub effective_terminal_location_id: Option<String>,
    pub terminal_location_source: String,
    pub stripe_secret_configured: bool,
    pub applied: Option<HardwareApplyOutcome>,
}

/// A printer host as stored: a bare hostname or IP. No scheme
/// (`tcp://…`), no port, no path, no whitespace — the port travels
/// in its own field. Blank means "unset".
fn normalise_printer_host(value: Option<String>, field: &str) -> Result<Option<String>, EdgeError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trimmed = value.trim().to_string();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains(char::is_whitespace)
        || trimmed.contains("://")
        || trimmed.contains('/')
        || trimmed.contains(':')
    {
        return Err(EdgeError::InvalidInput(format!(
            "{field} must be a bare hostname or IP (no scheme, port, or path), got {trimmed:?}"
        )));
    }
    Ok(Some(trimmed))
}

/// A printer port as stored: 1–65535, or `None` for "unset".
fn normalise_printer_port(value: Option<i32>, field: &str) -> Result<Option<i32>, EdgeError> {
    match value {
        None => Ok(None),
        Some(port) if (1..=65535).contains(&port) => Ok(Some(port)),
        Some(port) => Err(EdgeError::InvalidInput(format!(
            "{field} must be a TCP port (1-65535), got {port}"
        ))),
    }
}

/// A Stripe id as stored (reader / location): trimmed, blank means
/// "unset". Ids are opaque provider strings — no shape is enforced.
fn normalise_terminal_id(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Validate a whole-form hardware settings save into a
/// [`HardwareSettings`] row. A host without its port (or a port
/// without its host) is rejected: a half-configured printer target
/// would silently never install, and the Admin screen should say
/// so at save time instead.
fn validate_hardware_settings(
    store_id: Uuid,
    body: UpdateHardwareSettingsRequest,
) -> Result<HardwareSettings, EdgeError> {
    let receipt_printer_host =
        normalise_printer_host(body.receipt_printer_host, "receipt_printer_host")?;
    let receipt_printer_port =
        normalise_printer_port(body.receipt_printer_port, "receipt_printer_port")?;
    let zpl_printer_host = normalise_printer_host(body.zpl_printer_host, "zpl_printer_host")?;
    let zpl_printer_port = normalise_printer_port(body.zpl_printer_port, "zpl_printer_port")?;
    if receipt_printer_host.is_some() != receipt_printer_port.is_some() {
        return Err(EdgeError::InvalidInput(
            "receipt printer needs both a host and a port (or neither)".to_string(),
        ));
    }
    if zpl_printer_host.is_some() != zpl_printer_port.is_some() {
        return Err(EdgeError::InvalidInput(
            "ZPL printer needs both a host and a port (or neither)".to_string(),
        ));
    }
    let terminal_provider = match normalise_terminal_id(body.terminal_provider) {
        None => None,
        Some(provider) => {
            TerminalProviderKind::from_str_opt(&provider).ok_or_else(|| {
                EdgeError::InvalidInput(format!(
                    "terminal_provider {provider:?} is not a known provider (expected mock, standalone, stripe_terminal, or moneris)"
                ))
            })?;
            Some(provider.to_ascii_lowercase())
        }
    };
    Ok(HardwareSettings {
        store_id,
        receipt_printer_host,
        receipt_printer_port,
        zpl_printer_host,
        zpl_printer_port,
        terminal_provider,
        terminal_reader_id: normalise_terminal_id(body.terminal_reader_id),
        terminal_location_id: normalise_terminal_id(body.terminal_location_id),
    })
}

fn build_hardware_settings_response(
    settings: HardwareSettings,
    applied: Option<HardwareApplyOutcome>,
) -> Result<HardwareSettingsResponse, EdgeError> {
    let selection = resolve_terminal_selection_from_env(
        settings.terminal_provider.as_deref(),
        settings.terminal_reader_id.as_deref(),
        settings.terminal_location_id.as_deref(),
    )
    .map_err(|err| EdgeError::InvalidInput(err.to_string()))?;
    let stripe_secret_configured = std::env::var("DF_STRIPE_SECRET_KEY")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
        || std::env::var("STRIPE_API_KEY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
    Ok(HardwareSettingsResponse {
        settings,
        effective_terminal_provider: selection.kind.as_str().to_string(),
        terminal_provider_source: selection.kind_source.to_string(),
        effective_terminal_reader_id: selection.reader_id,
        terminal_reader_source: selection.reader_source.to_string(),
        effective_terminal_location_id: selection.location_id,
        terminal_location_source: selection.location_source.to_string(),
        stripe_secret_configured,
        applied,
    })
}

async fn load_hardware_settings(edge: &Edge) -> Result<HardwareSettings, EdgeError> {
    let store_id = edge.config().store_id;
    Ok(df_db::get_hardware_settings(edge.pool(), store_id)
        .await
        .map_err(EdgeError::from)?
        .unwrap_or_else(|| HardwareSettings::blank(store_id)))
}

pub(super) async fn get_hardware_settings(
    State(edge): State<Arc<Edge>>,
) -> HandlerResult<HardwareSettingsResponse> {
    let settings = load_hardware_settings(&edge).await.map_err(err_response)?;
    Ok(Json(
        build_hardware_settings_response(settings, None).map_err(err_response)?,
    ))
}

pub(super) async fn update_hardware_settings(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<UpdateHardwareSettingsRequest>,
) -> HandlerResult<HardwareSettingsResponse> {
    let settings =
        validate_hardware_settings(edge.config().store_id, body).map_err(err_response)?;
    df_db::upsert_hardware_settings(edge.pool(), &settings)
        .await
        .map_err(|e| err_response(e.into()))?;

    // A saved setting takes effect immediately: the running edge
    // re-installs its terminal provider and printers from the saved
    // row, so no restart and no env var edit is needed. The outcome
    // (including any Mock fallback) goes back in the response.
    let applied = edge.apply_hardware_settings().await.map_err(err_response)?;
    Ok(Json(
        build_hardware_settings_response(settings, Some(applied)).map_err(err_response)?,
    ))
}

// --- Staff & user administration (`Permission::UserManage`) ---------------

/// Safe projection of a `users` row for admin screens — NEVER includes
/// password, PIN, or badge hashes.
// --- Finance-charge defaults (decompile idea #2) ----------------------
/// What the Accounts screen sends to `POST
/// /admin/finance-charge-settings`. Every field is
/// `Option<Option<T>>`: absent means "leave it unchanged",
/// explicit `null` clears it back to the built-in default, a
/// value sets it. The response is the saved row.
/// Distinguish an absent JSON field (`None` = leave unchanged) from
/// an explicit JSON `null` (`Some(None)` = clear back to default).
fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateFinanceChargeSettingsRequest {
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub default_rate_pct_monthly: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub grace_days: Option<Option<i32>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub min_balance: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub min_assessment: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub description: Option<Option<String>>,
}

fn parse_optional_decimal(
    value: Option<String>,
    field: &str,
) -> Result<Option<Decimal>, EdgeError> {
    match value {
        None => Ok(None),
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            Decimal::from_str(trimmed).map(Some).map_err(|_| {
                EdgeError::InvalidInput(format!("{field} must be a decimal, got {text:?}"))
            })
        }
    }
}

pub(super) async fn get_finance_charge_settings(
    State(edge): State<Arc<Edge>>,
) -> HandlerResult<FinanceChargeSettings> {
    edge.finance_charge_settings()
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn update_finance_charge_settings(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<UpdateFinanceChargeSettingsRequest>,
) -> HandlerResult<FinanceChargeSettings> {
    let mut settings = edge.finance_charge_settings().await.map_err(err_response)?;
    if let Some(rate) = body.default_rate_pct_monthly {
        let parsed =
            parse_optional_decimal(rate, "default_rate_pct_monthly").map_err(err_response)?;
        if let Some(rate) = parsed {
            if rate < Decimal::ZERO || rate > Decimal::from(100) {
                return Err(err_response(EdgeError::InvalidInput(
                    "default_rate_pct_monthly must be between 0 and 100".to_string(),
                )));
            }
        }
        settings.default_rate_pct_monthly = parsed;
    }
    if let Some(grace) = body.grace_days {
        if let Some(grace) = grace {
            if !(0..=365).contains(&grace) {
                return Err(err_response(EdgeError::InvalidInput(
                    "grace_days must be between 0 and 365".to_string(),
                )));
            }
        }
        settings.grace_days = grace;
    }
    if let Some(min) = body.min_balance {
        let parsed = parse_optional_decimal(min, "min_balance").map_err(err_response)?;
        if let Some(min) = parsed {
            if min < Decimal::ZERO {
                return Err(err_response(EdgeError::InvalidInput(
                    "min_balance must not be negative".to_string(),
                )));
            }
        }
        settings.min_balance = parsed;
    }
    if let Some(min) = body.min_assessment {
        let parsed = parse_optional_decimal(min, "min_assessment").map_err(err_response)?;
        if let Some(min) = parsed {
            if min < Decimal::ZERO {
                return Err(err_response(EdgeError::InvalidInput(
                    "min_assessment must not be negative".to_string(),
                )));
            }
        }
        settings.min_assessment = parsed;
    }
    if let Some(description) = body.description {
        settings.description = match description {
            Some(text) => {
                let trimmed = text.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }
            None => None,
        };
    }
    df_db::upsert_finance_charge_settings(edge.pool(), &settings)
        .await
        .map_err(|e| err_response(e.into()))?;
    Ok(Json(settings))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminUserSummary {
    pub id: Uuid,
    pub org_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub active: bool,
    pub has_password: bool,
    pub has_pin: bool,
    pub has_badge: bool,
    pub portal_customer_id: Option<Uuid>,
}

impl AdminUserSummary {
    fn from_row(row: UserRow) -> Self {
        let role = role_from_id(row.role_id)
            .map(Role::as_str)
            .unwrap_or("Unknown")
            .to_string();
        Self {
            id: row.id,
            org_id: row.org_id,
            email: row.email,
            display_name: row.display_name,
            role,
            active: row.active,
            has_password: row.password_hash.is_some(),
            has_pin: row.counter_pin_hash.is_some(),
            has_badge: row.badge_token_hash.is_some(),
            portal_customer_id: row.portal_customer_id,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateAdminUserRequest {
    pub email: String,
    pub display_name: Option<String>,
    pub role: String,
    pub password: Option<String>,
    pub pin: Option<String>,
    pub badge_token: Option<String>,
    pub portal_customer_id: Option<Uuid>,
    pub active: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAdminUserRequest {
    pub display_name: Option<String>,
    pub role: Option<String>,
    pub active: Option<bool>,
    pub password: Option<String>,
    pub pin: Option<String>,
    #[serde(default)]
    pub clear_pin: bool,
    pub badge_token: Option<String>,
    #[serde(default)]
    pub clear_badge: bool,
    pub portal_customer_id: Option<Option<Uuid>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RevokeUserSessionsResponse {
    pub user_id: Uuid,
    pub revoked_count: u64,
}

fn parse_role(text: &str) -> Result<Role, (StatusCode, Json<ErrorResponse>)> {
    Role::from_str(text.trim()).map_err(|_| {
        err_response(EdgeError::InvalidInput(format!(
            "unknown role {:?} (expected Cashier, SalesAssociate, Warehouse, Driver, Manager, Admin, or PortalContractor)",
            text
        )))
    })
}

fn is_unique_email_err(err: &DbError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("unique") || msg.contains("duplicate key")
}

pub(super) async fn list_admin_users(
    State(edge): State<Arc<Edge>>,
) -> HandlerResult<Vec<AdminUserSummary>> {
    let rows = df_db::list_users_for_org(edge.pool(), edge.config().org_id)
        .await
        .map_err(|e| err_response(e.into()))?;
    Ok(Json(
        rows.into_iter().map(AdminUserSummary::from_row).collect(),
    ))
}

pub(super) async fn create_admin_user(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<CreateAdminUserRequest>,
) -> Result<(StatusCode, Json<AdminUserSummary>), (StatusCode, Json<ErrorResponse>)> {
    let email = body.email.trim().to_string();
    if email.is_empty() {
        return Err(err_response(EdgeError::InvalidInput(
            "email must not be blank".to_string(),
        )));
    }
    let role = parse_role(&body.role)?;
    if role == Role::PortalContractor && body.portal_customer_id.is_none() {
        return Err(err_response(EdgeError::InvalidInput(
            "PortalContractor users require a portal_customer_id".to_string(),
        )));
    }
    if role != Role::PortalContractor && body.portal_customer_id.is_some() {
        return Err(err_response(EdgeError::InvalidInput(
            "portal_customer_id is only allowed for PortalContractor users".to_string(),
        )));
    }

    let password_hash = match body.password.as_deref().filter(|s| !s.is_empty()) {
        Some(pw) => Some(hash_password(pw).map_err(|e| {
            err_response(EdgeError::InvalidInput(format!("invalid password: {e}")))
        })?),
        None => None,
    };
    let counter_pin_hash = match body.pin.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(pin) => Some(
            hash_pin(pin.trim())
                .map_err(|e| err_response(EdgeError::InvalidInput(format!("invalid PIN: {e}"))))?,
        ),
        None => None,
    };
    let badge_token_hash = match body.badge_token.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(badge) => Some(hash_badge_token(badge.trim()).map_err(|e| {
            err_response(EdgeError::InvalidInput(format!("invalid badge token: {e}")))
        })?),
        None => None,
    };
    if password_hash.is_none() && counter_pin_hash.is_none() && badge_token_hash.is_none() {
        return Err(err_response(EdgeError::InvalidInput(
            "provide at least a password, counter PIN, or badge token".to_string(),
        )));
    }

    let display_name = body
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| email.split('@').next().unwrap_or(&email).to_string());

    let new_user = NewUser {
        org_id: edge.config().org_id,
        email,
        display_name,
        password_hash,
        counter_pin_hash,
        badge_token_hash,
        role,
        portal_customer_id: body.portal_customer_id,
        active: body.active.unwrap_or(true),
    };

    let created = df_db::create_user(edge.pool(), &new_user)
        .await
        .map_err(|e| {
            if is_unique_email_err(&e) {
                (
                    StatusCode::CONFLICT,
                    Json(ErrorResponse {
                        error: format!("a user with email {:?} already exists", new_user.email),
                    }),
                )
            } else {
                err_response(e.into())
            }
        })?;

    Ok((
        StatusCode::CREATED,
        Json(AdminUserSummary::from_row(created)),
    ))
}

pub(super) async fn update_admin_user(
    State(edge): State<Arc<Edge>>,
    Extension(auth): Extension<AuthSession>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateAdminUserRequest>,
) -> HandlerResult<AdminUserSummary> {
    let existing = df_db::get_user_by_id(edge.pool(), id)
        .await
        .map_err(|e| err_response(e.into()))?;
    if existing.org_id != edge.config().org_id {
        return Err(err_response(EdgeError::NotFound(format!("user {id}"))));
    }
    let current_role = role_from_id(existing.role_id).ok_or_else(|| {
        err_response(EdgeError::InvalidInput(format!(
            "user {id} has an unrecognized role_id"
        )))
    })?;

    let target_role = match body.role.as_deref() {
        Some(role_text) => parse_role(role_text)?,
        None => current_role,
    };

    // Guardrails: an admin cannot lock themselves out.
    if auth.user_id == id {
        if body.active == Some(false) {
            return Err(err_response(EdgeError::InvalidInput(
                "cannot deactivate your own active admin account".to_string(),
            )));
        }
        if target_role != Role::Admin {
            return Err(err_response(EdgeError::InvalidInput(
                "cannot remove the Admin role from your own active account".to_string(),
            )));
        }
    }

    let target_display_name = match body.display_name {
        Some(name) => {
            let trimmed = name.trim().to_string();
            if trimmed.is_empty() {
                return Err(err_response(EdgeError::InvalidInput(
                    "display_name must not be blank".to_string(),
                )));
            }
            trimmed
        }
        None => existing.display_name.clone(),
    };

    let target_portal_customer_id = match body.portal_customer_id {
        Some(opt) => opt,
        None => existing.portal_customer_id,
    };
    if target_role == Role::PortalContractor && target_portal_customer_id.is_none() {
        return Err(err_response(EdgeError::InvalidInput(
            "PortalContractor users require a portal_customer_id".to_string(),
        )));
    }
    if target_role != Role::PortalContractor && target_portal_customer_id.is_some() {
        return Err(err_response(EdgeError::InvalidInput(
            "portal_customer_id is only allowed for PortalContractor users".to_string(),
        )));
    }

    // Validate new secrets up front before mutating anything.
    let new_password_hash = match body.password.as_deref().filter(|s| !s.is_empty()) {
        Some(pw) => Some(hash_password(pw).map_err(|e| {
            err_response(EdgeError::InvalidInput(format!("invalid password: {e}")))
        })?),
        None => None,
    };
    let new_pin_hash = match body.pin.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(pin) => Some(
            hash_pin(pin.trim())
                .map_err(|e| err_response(EdgeError::InvalidInput(format!("invalid PIN: {e}"))))?,
        ),
        None => None,
    };
    let new_badge_hash = match body.badge_token.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(badge) => Some(hash_badge_token(badge.trim()).map_err(|e| {
            err_response(EdgeError::InvalidInput(format!("invalid badge token: {e}")))
        })?),
        None => None,
    };

    if target_display_name != existing.display_name || target_role != current_role {
        df_db::update_user_profile(edge.pool(), id, &target_display_name, target_role)
            .await
            .map_err(|e| err_response(e.into()))?;
        // Revoke active sessions if the role changed so cached session
        // permissions cannot outlive a role downgrade.
        if target_role != current_role {
            let _ = df_db::revoke_sessions_for_user(edge.pool(), id).await;
        }
    }
    if target_portal_customer_id != existing.portal_customer_id {
        df_db::set_portal_customer(edge.pool(), id, target_portal_customer_id)
            .await
            .map_err(|e| err_response(e.into()))?;
    }
    if let Some(active) = body.active
        && active != existing.active
    {
        df_db::set_user_active(edge.pool(), id, active)
            .await
            .map_err(|e| err_response(e.into()))?;
        if !active {
            let _ = df_db::revoke_sessions_for_user(edge.pool(), id).await;
        }
    }
    if let Some(hash) = new_password_hash {
        df_db::set_password_hash(edge.pool(), id, Some(&hash))
            .await
            .map_err(|e| err_response(e.into()))?;
    }
    if body.clear_pin {
        df_db::set_pin_hash(edge.pool(), id, None)
            .await
            .map_err(|e| err_response(e.into()))?;
    } else if let Some(hash) = new_pin_hash {
        df_db::set_pin_hash(edge.pool(), id, Some(&hash))
            .await
            .map_err(|e| err_response(e.into()))?;
    }
    if body.clear_badge {
        df_db::set_badge_hash(edge.pool(), id, None)
            .await
            .map_err(|e| err_response(e.into()))?;
    } else if let Some(hash) = new_badge_hash {
        df_db::set_badge_hash(edge.pool(), id, Some(&hash))
            .await
            .map_err(|e| err_response(e.into()))?;
    }

    let updated = df_db::get_user_by_id(edge.pool(), id)
        .await
        .map_err(|e| err_response(e.into()))?;
    Ok(Json(AdminUserSummary::from_row(updated)))
}

pub(super) async fn revoke_admin_user_sessions(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<RevokeUserSessionsResponse> {
    let existing = df_db::get_user_by_id(edge.pool(), id)
        .await
        .map_err(|e| err_response(e.into()))?;
    if existing.org_id != edge.config().org_id {
        return Err(err_response(EdgeError::NotFound(format!("user {id}"))));
    }
    let revoked_count = df_db::revoke_sessions_for_user(edge.pool(), id)
        .await
        .map_err(|e| err_response(e.into()))?;
    Ok(Json(RevokeUserSessionsResponse {
        user_id: id,
        revoked_count,
    }))
}

// --- Store service tokens (`Permission::UserManage`) ----------------------

#[derive(Debug, Deserialize)]
pub struct CreateEdgeServiceTokenRequest {
    /// Target store UUID; defaults to the edge's own configured store.
    pub store_id: Option<Uuid>,
    pub label: String,
    /// Optional lifetime in days (`None` = non-expiring until revoked).
    pub ttl_days: Option<i64>,
}

/// Metadata summary for a store service token — NEVER includes `token_hash`
/// or raw secret material. Matches `df-api`'s `ServiceTokenSummary` wire shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeServiceTokenSummary {
    pub id: Uuid,
    pub org_id: Uuid,
    pub store_id: Uuid,
    pub label: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
}

impl EdgeServiceTokenSummary {
    fn from_row(row: ServiceToken) -> Self {
        Self {
            id: row.id,
            org_id: row.org_id,
            store_id: row.store_id,
            label: row.label,
            scopes: row.scopes,
            created_at: row.created_at.to_rfc3339(),
            expires_at: row.expires_at.map(|d| d.to_rfc3339()),
            revoked_at: row.revoked_at.map(|d| d.to_rfc3339()),
            last_used_at: row.last_used_at.map(|d| d.to_rfc3339()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateEdgeServiceTokenResponse {
    pub token: String,
    #[serde(flatten)]
    pub metadata: EdgeServiceTokenSummary,
}

#[derive(Debug, Deserialize)]
pub struct EdgeServiceTokenQuery {
    pub store_id: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RevokeEdgeServiceTokenResponse {
    pub id: Uuid,
    pub revoked: bool,
}

pub(super) async fn list_admin_service_tokens(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<EdgeServiceTokenQuery>,
) -> HandlerResult<Vec<EdgeServiceTokenSummary>> {
    let rows = df_db::list_service_tokens(edge.pool(), edge.config().org_id, query.store_id)
        .await
        .map_err(|e| err_response(e.into()))?;
    Ok(Json(
        rows.into_iter()
            .map(EdgeServiceTokenSummary::from_row)
            .collect(),
    ))
}

pub(super) async fn create_admin_service_token(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<CreateEdgeServiceTokenRequest>,
) -> Result<(StatusCode, Json<CreateEdgeServiceTokenResponse>), (StatusCode, Json<ErrorResponse>)> {
    let store_id = body.store_id.unwrap_or(edge.config().store_id);
    let ttl = match body.ttl_days {
        Some(days) if days <= 0 => {
            return Err(err_response(EdgeError::InvalidInput(
                "ttl_days must be a positive integer when provided".to_string(),
            )));
        }
        Some(days) => Some(Duration::days(days)),
        None => None,
    };
    let (raw, row) = df_db::create_service_token(
        edge.pool(),
        edge.config().org_id,
        store_id,
        &body.label,
        vec![SCOPE_SYNC_INGEST.to_string()],
        ttl,
    )
    .await
    .map_err(|e| match e {
        DbError::InvalidData(msg) => err_response(EdgeError::InvalidInput(msg)),
        other => err_response(other.into()),
    })?;
    Ok((
        StatusCode::CREATED,
        Json(CreateEdgeServiceTokenResponse {
            token: raw,
            metadata: EdgeServiceTokenSummary::from_row(row),
        }),
    ))
}

pub(super) async fn revoke_admin_service_token(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<RevokeEdgeServiceTokenResponse> {
    let revoked = df_db::revoke_service_token(edge.pool(), id)
        .await
        .map_err(|e| err_response(e.into()))?;
    if !revoked {
        return Err(err_response(EdgeError::NotFound(format!(
            "active service token {id} not found"
        ))));
    }
    Ok(Json(RevokeEdgeServiceTokenResponse { id, revoked }))
}

// --- Local SQLite backups (`Permission::SystemAdmin`) ----------------------
// Post-v1.2.9 (roadmap item 5): on-demand backup & staged restore
// from the Admin screen. See `crate::backup` for the semantics —
// restore is staged and applies on the next restart, never live,
// because replacing the file under the live pool would corrupt it.

fn backup_err(err: BackupError) -> (StatusCode, Json<ErrorResponse>) {
    match err {
        BackupError::NotFound(name) => {
            err_response(EdgeError::NotFound(format!("backup {name} not found")))
        }
        BackupError::InvalidBackup(_)
        | BackupError::OrgMismatch(_)
        | BackupError::NotAFileDb(_)
        | BackupError::InMemoryDb => err_response(EdgeError::InvalidInput(err.to_string())),
        BackupError::Db(sqlx_err) => err_response(EdgeError::Db(df_db::DbError::Sqlx(sqlx_err))),
        BackupError::Io(_) | BackupError::Serialization(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: "backup operation failed".to_string(),
            }),
        ),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupListResponse {
    pub backups: Vec<BackupInfo>,
    pub backups_dir: String,
    pub pending_restore: Option<PendingRestore>,
    /// Last off-machine replication attempt, if any (post-v1.3.0,
    /// roadmap item 4 — `None` when no replication was ever
    /// attempted or configured).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replication: Option<crate::backup_replica::ReplicaStatus>,
}

fn live_db_path(edge: &Edge) -> Result<std::path::PathBuf, (StatusCode, Json<ErrorResponse>)> {
    backup::db_path_for_url(&edge.config().db_url).map_err(backup_err)
}

/// `GET /admin/backups` — list timestamped backups (newest first)
/// plus any staged restore. An in-memory database has no backups
/// directory, so it answers an empty list rather than an error.
pub(super) async fn list_backups(
    State(edge): State<Arc<Edge>>,
) -> HandlerResult<BackupListResponse> {
    let Ok(db_path) = backup::db_path_for_url(&edge.config().db_url) else {
        return Ok(Json(BackupListResponse {
            backups: Vec::new(),
            backups_dir: String::new(),
            pending_restore: None,
            replication: None,
        }));
    };
    let dir = backup::backups_dir_for_db(&db_path);
    let backups = backup::list_backups(&dir).map_err(backup_err)?;
    Ok(Json(BackupListResponse {
        backups,
        backups_dir: dir.to_string_lossy().to_string(),
        pending_restore: backup::pending_restore(&db_path),
        replication: crate::backup_replica::read_replica_status(&dir),
    }))
}

/// `POST /admin/backups` — take a backup now (WAL checkpoint +
/// verified copy, pruned to the retention count). **201** with the
/// new backup's info, including its SHA-256. An in-memory database
/// is a **400** with a clear message.
pub(super) async fn create_backup(
    State(edge): State<Arc<Edge>>,
) -> Result<(StatusCode, Json<BackupInfo>), (StatusCode, Json<ErrorResponse>)> {
    let db_path = live_db_path(&edge)?;
    let dir = backup::backups_dir_for_db(&db_path);
    let info = backup::create_backup(edge.pool(), &db_path, &dir)
        .await
        .map_err(backup_err)?;
    Ok((StatusCode::CREATED, Json(info)))
}

/// `POST /admin/backups/{name}/restore` — validate the named
/// backup (SQLite header + integrity check + this org's row) and
/// stage it for the next restart. **202** with the staged restore
/// (`restart_required: true`); the live database is untouched
/// until the edge restarts and `apply_pending_restore` swaps the
/// file in. Unknown names are **404**, non-backup names **400**.
pub(super) async fn restore_backup(
    State(edge): State<Arc<Edge>>,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<PendingRestore>), (StatusCode, Json<ErrorResponse>)> {
    let db_path = live_db_path(&edge)?;
    let dir = backup::backups_dir_for_db(&db_path);
    let staged = backup::stage_restore(&db_path, &dir, &name, edge.config().org_id)
        .await
        .map_err(backup_err)?;
    Ok((StatusCode::ACCEPTED, Json(staged)))
}

/// `POST /admin/backups/{name}/replicate` — replicate an existing
/// local backup to the configured off-machine target(s) (post-v1.3.0,
/// roadmap item 4) and persist the attempt as the replication
/// status. **200** with the per-target report; a target that fails
/// is recorded in the report, not a 500 — replication is
/// best-effort, and the local backup it copies from is untouched.
/// Unknown names are **404**, non-backup names **400**; with no
/// target configured the report comes back with no targets and
/// `replicated_any: false`.
pub(super) async fn replicate_backup(
    State(edge): State<Arc<Edge>>,
    Path(name): Path<String>,
) -> Result<
    (StatusCode, Json<crate::backup_replica::ReplicaReport>),
    (StatusCode, Json<ErrorResponse>),
> {
    let db_path = live_db_path(&edge)?;
    let dir = backup::backups_dir_for_db(&db_path);
    if !crate::backup::is_backup_file_name(&name) {
        return Err(backup_err(BackupError::InvalidBackup(format!(
            "{name:?} is not a decor-pos backup file name"
        ))));
    }
    let backup_path = dir.join(&name);
    if !backup_path.is_file() {
        return Err(backup_err(BackupError::NotFound(name)));
    }
    let config = crate::backup_replica::ReplicaConfig::from_env();
    let report = crate::backup_replica::replicate_backup_file(&backup_path, None, &config)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    error: format!("backup replication failed: {e}"),
                }),
            )
        })?;
    crate::backup_replica::record_replication_status(&dir, &report);
    Ok((StatusCode::OK, Json(report)))
}

#[cfg(test)]
mod tests {
    use super::UpdateFinanceChargeSettingsRequest;

    #[test]
    fn finance_charge_settings_request_distinguishes_absent_null_and_value() {
        let req: UpdateFinanceChargeSettingsRequest =
            serde_json::from_str(r#"{"grace_days": null, "min_balance": "25.00"}"#).unwrap();
        assert_eq!(req.default_rate_pct_monthly, None);
        assert_eq!(req.grace_days, Some(None));
        assert_eq!(req.min_balance, Some(Some("25.00".to_string())));
        assert_eq!(req.min_assessment, None);
        assert_eq!(req.description, None);
    }
}
