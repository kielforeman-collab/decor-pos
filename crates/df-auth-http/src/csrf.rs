//! CSRF protection + the `Secure` cookie toggle (post-v1.3.0
//! roadmap item 3).
//!
//! Design — double-submit cookie, stateless on the server:
//!
//! * On login / setup / counter-switch / portal-login the server
//!   mints a fresh random CSRF token, sets it as a readable (not
//!   `HttpOnly`) cookie (`df-pos-csrf`, `SameSite=Lax`, same
//!   `Max-Age` as the session), and also returns it in the
//!   [`crate::LoginResponse::csrf_token`] field so a client that
//!   logged in over a channel where it cannot read the cookie yet
//!   still learns the token.
//! * Browser clients read the token back out of `document.cookie`
//!   (or keep the `csrf_token` from the login response in memory)
//!   and send it as the `X-CSRF-Token` header on every
//!   state-changing request. The [`crate::gate`] then requires,
//!   for cookie-authenticated mutating requests only, that the
//!   header value equals the cookie value (constant-time compare).
//! * Bearer-token requests (native Tauri in-memory token, service
//!   tokens, `?token=` WebSocket upgrades) are unaffected: a
//!   `Bearer <redacted>` is not ambient browser state, so a cross-site
//!   page cannot make the browser send one — there is nothing for
//!   CSRF to add, and requiring a token there would break the
//!   native/legacy clients. Read-only `GET`/`HEAD`/`OPTIONS`
//!   requests never need a CSRF token either.
//! * A cross-site page cannot read the CSRF cookie value (same
//!   origin policy) and therefore cannot forge the header, even
//!   though `SameSite=Lax` would still send the session cookie on
//!   a top-level navigation. The double-submit check is what
//!   closes that hole — `SameSite=Lax` alone did not (see the old
//!   CSRF note in `lib.rs`, now superseded by this module).
//!
//! `Secure` cookie toggle: `DF_COOKIE_SECURE=true` (also `1` /
//! `yes` / `on`) adds the `Secure` attribute to the session and
//! CSRF cookies. It is **off by default** because the edge serves
//! plain HTTP on the store LAN / loopback, where a `Secure` cookie
//! would never be sent back at all. Only enable it behind a TLS
//! reverse proxy serving the POS over HTTPS — with it on over plain
//! HTTP, login appears to succeed and every later request 401s.
//! The toggle is read from the environment at each login/logout so
//! no server state has to carry it; the pure builders below take
//! the flag as a parameter and are what the tests exercise.

use axum::http::Method;
use axum::http::header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use rand::RngCore;

/// Name of the readable CSRF cookie set on login/setup.
pub const CSRF_COOKIE_NAME: &str = "df-pos-csrf";

/// Header browser clients send the CSRF token back in.
pub const CSRF_HEADER_NAME: &str = "x-csrf-token";

/// Environment variable enabling the `Secure` cookie attribute.
pub const COOKIE_SECURE_ENV: &str = "DF_COOKIE_SECURE";

/// Mint a fresh CSRF token: 32 random bytes, base64url without
/// padding (43 chars). Random per login, never derived from the
/// session token, never logged.
pub fn generate_csrf_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Parse a `DF_COOKIE_SECURE`-style value: `1` / `true` / `yes` /
/// `on` (case-insensitive, surrounding whitespace ignored) enable
/// it; anything else — including an empty or absent value — leaves
/// it off.
pub fn parse_cookie_secure(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Read the `Secure` toggle from the environment (see
/// [`parse_cookie_secure`]). Unset or unparseable means off.
pub fn cookie_secure_from_env() -> bool {
    std::env::var(COOKIE_SECURE_ENV)
        .map(|value| parse_cookie_secure(&value))
        .unwrap_or(false)
}

/// `Max-Age` for a CSRF cookie: same lifetime as the session
/// cookie (see `cookie_max_age_secs` in `lib.rs`), floored at 60s.
fn csrf_max_age_secs(expires_at: DateTime<Utc>) -> i64 {
    (expires_at - Utc::now()).num_seconds().max(60)
}

fn secure_suffix(secure: bool) -> &'static str {
    if secure { "; Secure" } else { "" }
}

/// Build the `Set-Cookie` value for a fresh CSRF token: readable
/// by JS (that is the point — the client must echo it back in a
/// header), `Path=/`, `SameSite=Lax`, `Max-Age` from the session
/// expiry, and `Secure` only when `secure` is true.
pub fn csrf_cookie_header_value(token: &str, expires_at: DateTime<Utc>, secure: bool) -> String {
    format!(
        "{CSRF_COOKIE_NAME}={token}; Path=/; SameSite=Lax; Max-Age={}{}",
        csrf_max_age_secs(expires_at),
        secure_suffix(secure)
    )
}

/// Build the `Set-Cookie` value that clears the CSRF cookie
/// (logout): same attributes, `Max-Age=0`, empty value.
pub fn clear_csrf_cookie_header_value(secure: bool) -> String {
    format!(
        "{CSRF_COOKIE_NAME}=; Path=/; SameSite=Lax; Max-Age=0{}",
        secure_suffix(secure)
    )
}

/// Attach a CSRF cookie to a response's headers. The `Secure`
/// flag comes from the environment ([`cookie_secure_from_env`]).
pub fn set_csrf_cookie(headers: &mut HeaderMap, token: &str, expires_at: DateTime<Utc>) {
    let secure = cookie_secure_from_env();
    if let Ok(value) = HeaderValue::from_str(&csrf_cookie_header_value(token, expires_at, secure)) {
        headers.append(SET_COOKIE, value);
    }
}

/// Attach a CSRF-clearing cookie to a response's headers.
pub fn clear_csrf_cookie(headers: &mut HeaderMap) {
    let secure = cookie_secure_from_env();
    if let Ok(value) = HeaderValue::from_str(&clear_csrf_cookie_header_value(secure)) {
        headers.append(SET_COOKIE, value);
    }
}

/// Read a named cookie value out of a request's `Cookie` header.
fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let cookie = headers.get(COOKIE)?.to_str().ok()?;
    cookie.split(';').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        if key.trim() == name {
            let value = value.trim().to_string();
            (!value.is_empty()).then_some(value)
        } else {
            None
        }
    })
}

/// The CSRF token from the request's `df-pos-csrf` cookie, if any.
pub fn cookie_csrf_token(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, CSRF_COOKIE_NAME)
}

/// The CSRF token from the request's `X-CSRF-Token` header, if any.
pub fn header_csrf_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(CSRF_HEADER_NAME)?.to_str().ok()?;
    let value = value.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// Constant-time equality for two token strings: same length and
/// no differing byte. (A plain `==` would leak the first differing
/// position through timing; the tokens are random, so this is
/// defence in depth rather than load-bearing, but it costs one
/// loop.)
fn tokens_equal(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Whether a request method mutates state (and therefore needs a
/// CSRF token when cookie-authenticated). `GET` / `HEAD` /
/// `OPTIONS` are reads; everything else — including `POST` logout
/// — is a mutation.
pub fn is_mutating_method(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// The double-submit check: the `X-CSRF-Token` header must equal
/// the `df-pos-csrf` cookie, both present and non-empty. Either
/// one missing, or any mismatch, fails.
pub fn csrf_token_valid(headers: &HeaderMap) -> bool {
    match (header_csrf_token(headers), cookie_csrf_token(headers)) {
        (Some(header), Some(cookie)) => tokens_equal(&header, &cookie),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::HeaderValue;
    use chrono::Duration;

    fn headers_with(cookie: &str, csrf_header: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, HeaderValue::from_str(cookie).unwrap());
        if let Some(value) = csrf_header {
            headers.insert(CSRF_HEADER_NAME, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn generated_tokens_are_unique_and_url_safe() {
        let a = generate_csrf_token();
        let b = generate_csrf_token();
        assert_ne!(a, b);
        assert_eq!(a.len(), 43, "32 bytes base64url, no padding");
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "no cookie-hostile characters: {a}"
        );
    }

    #[test]
    fn csrf_cookie_is_readable_and_secure_flag_follows_toggle() {
        let expires = Utc::now() + Duration::hours(8);
        let plain = csrf_cookie_header_value("tok123", expires, false);
        assert!(plain.starts_with("df-pos-csrf=tok123;"));
        assert!(plain.contains("; Path=/;"));
        assert!(plain.contains("; SameSite=Lax;"));
        assert!(plain.contains("; Max-Age="));
        assert!(!plain.contains("HttpOnly"), "JS must read it: {plain}");
        assert!(!plain.contains("Secure"), "off by default: {plain}");
        let secure = csrf_cookie_header_value("tok123", expires, true);
        assert!(secure.contains("; Secure"), "on with toggle: {secure}");
        assert_eq!(
            clear_csrf_cookie_header_value(true),
            "df-pos-csrf=; Path=/; SameSite=Lax; Max-Age=0; Secure"
        );
        assert_eq!(
            clear_csrf_cookie_header_value(false),
            "df-pos-csrf=; Path=/; SameSite=Lax; Max-Age=0"
        );
    }

    #[test]
    fn parse_cookie_secure_accepts_truthy_values_only() {
        for truthy in ["1", "true", "TRUE", "yes", "Yes", "on", "  on  "] {
            assert!(parse_cookie_secure(truthy), "{truthy:?} enables Secure");
        }
        for falsy in ["", "0", "false", "no", "off", "maybe", "2"] {
            assert!(!parse_cookie_secure(falsy), "{falsy:?} leaves Secure off");
        }
    }

    #[test]
    fn double_submit_accepts_match_and_rejects_everything_else() {
        let good = headers_with("df-pos-session=dfp_x; df-pos-csrf=tok-abc", Some("tok-abc"));
        assert!(csrf_token_valid(&good));
        // Missing header.
        assert!(!csrf_token_valid(&headers_with(
            "df-pos-session=dfp_x; df-pos-csrf=tok-abc",
            None
        )));
        // Missing cookie.
        assert!(!csrf_token_valid(&headers_with(
            "df-pos-session=dfp_x",
            Some("tok-abc")
        )));
        // Mismatched token (one byte off).
        assert!(!csrf_token_valid(&headers_with(
            "df-pos-csrf=tok-abc",
            Some("tok-abd")
        )));
        // Empty header value.
        assert!(!csrf_token_valid(&headers_with(
            "df-pos-csrf=tok-abc",
            Some("   ")
        )));
        // A lookalike cookie name does not count.
        assert!(!csrf_token_valid(&headers_with(
            "df-pos-csrf-evil=tok-abc",
            Some("tok-abc")
        )));
    }

    #[test]
    fn mutating_methods_are_post_put_patch_delete() {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(is_mutating_method(&method), "{method} mutates");
        }
        for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
            assert!(!is_mutating_method(&method), "{method} is a read");
        }
    }
}
