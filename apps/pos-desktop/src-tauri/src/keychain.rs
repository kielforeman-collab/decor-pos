//! OS-keychain persistence for the native Tauri session token
//! (post-v1.3.0 roadmap item 3).
//!
//! The native desktop app keeps its session token in memory only
//! (see `src/auth.ts`); before this module a restart forced a
//! fresh sign-in even though the 8h session was still live
//! server-side. The token now also lives in the OS credential
//! store, under service `decor-pos`, account
//! `pos-session-token`:
//!
//! * Windows — Credential Manager (`windows-native` feature).
//! * macOS — Keychain (`apple-native` feature).
//! * Linux — the kernel keyring via `keyutils`
//!   (`linux-native` feature): the token survives app restarts
//!   within a login session (it is cleared at logout / reboot,
//!   which is the honest scope of a kernel keyring — it is not
//!   the desktop Secret Service store; a store PC with
//!   gnome-keyring / KWallet could switch this target to
//!   `sync-secret-service`, but that needs a running Secret
//!   Service daemon, which a headless counter PC cannot be
//!   assumed to have).
//!
//! The token is never written to a plaintext file: the only
//! writers are [`store_session_token`] (called by the Tauri
//! `auth_login` / `auth_setup` / `auth_counter_switch` commands
//! and by the frontend's `auth_keychain_store` invoke) and the
//! only readers are [`load_session_token`] (frontend restore on
//! startup) and [`clear_session_token`] (logout). A keychain
//! failure never fails a login or logout — the callers treat it
//! as best-effort and the in-memory / cookie session still works
//! for the app's lifetime; the failure is returned to the caller
//! so the frontend can surface it if it wants to.
//!
//! Proven in this VM (Linux, `linux-native`): a token stored by
//! one process is readable by a later process and gone after
//! `clear` (see plan.md item 3 for the exact commands). Windows
//! Credential Manager / macOS Keychain paths are compiled via
//! their target-gated features but cannot run in this VM — they
//! need Kiel's machines to verify.

/// Keychain service name — the entry is `decor-pos /
/// pos-session-token`.
pub const KEYCHAIN_SERVICE: &str = "decor-pos";
/// Keychain account name for the single counter session token.
pub const KEYCHAIN_ACCOUNT: &str = "pos-session-token";

/// Store (create or replace) the session token in the OS
/// keychain. An empty token is refused — callers must
/// [`clear_session_token`] instead.
pub fn store_session_token(token: &str) -> Result<(), String> {
    store_token_for(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, token)
}

/// Load the stored session token, or `None` when nothing is
/// stored (fresh install, or after logout cleared it).
pub fn load_session_token() -> Result<Option<String>, String> {
    load_token_for(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
}

/// Delete the stored session token. Succeeds when nothing was
/// stored — logout must never fail on a missing entry.
pub fn clear_session_token() -> Result<(), String> {
    clear_token_for(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
}

fn entry_for(service: &str, account: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(service, account).map_err(|err| format!("keychain entry: {err}"))
}

fn store_token_for(service: &str, account: &str, token: &str) -> Result<(), String> {
    if token.trim().is_empty() {
        return Err("refusing to store an empty session token".to_string());
    }
    entry_for(service, account)?
        .set_password(token)
        .map_err(|err| format!("keychain store failed: {err}"))
}

fn load_token_for(service: &str, account: &str) -> Result<Option<String>, String> {
    match entry_for(service, account)?.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(format!("keychain load failed: {err}")),
    }
}

fn clear_token_for(service: &str, account: &str) -> Result<(), String> {
    match entry_for(service, account)?.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(format!("keychain clear failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test entries live under a distinct service so the suite
    /// never touches a real stored session token.
    const TEST_SERVICE: &str = "decor-pos-test";

    #[test]
    fn keychain_round_trip_store_load_clear() {
        let account = "round-trip";
        // Start clean (a previous interrupted run may have left one).
        let _ = clear_token_for(TEST_SERVICE, account);
        assert_eq!(load_token_for(TEST_SERVICE, account).unwrap(), None);

        store_token_for(TEST_SERVICE, account, "dfp_testtoken123").unwrap();
        assert_eq!(
            load_token_for(TEST_SERVICE, account).unwrap().as_deref(),
            Some("dfp_testtoken123")
        );

        // Storing again replaces, never duplicates.
        store_token_for(TEST_SERVICE, account, "dfp_secondtoken456").unwrap();
        assert_eq!(
            load_token_for(TEST_SERVICE, account).unwrap().as_deref(),
            Some("dfp_secondtoken456")
        );

        clear_token_for(TEST_SERVICE, account).unwrap();
        assert_eq!(load_token_for(TEST_SERVICE, account).unwrap(), None);

        // Clearing an already-absent entry still succeeds.
        clear_token_for(TEST_SERVICE, account).unwrap();
    }

    #[test]
    fn empty_token_is_refused() {
        assert!(store_token_for(TEST_SERVICE, "empty", "").is_err());
        assert!(store_token_for(TEST_SERVICE, "empty", "   ").is_err());
        assert_eq!(load_token_for(TEST_SERVICE, "empty").unwrap(), None);
    }
}
