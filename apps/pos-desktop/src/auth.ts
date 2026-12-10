// Phase 7 (v1.1) — session auth for the counter POS.
// Post-v1.2.9 (roadmap item 5) — the session token no longer lives
// in localStorage: the server sets it as an httpOnly cookie
// (`rp-pos-session`) on login/setup, and every fetch sends it with
// `credentials: 'include'`. A script on this origin can no longer
// read the token — that was the Phase 7 known limit ("tokens live
// in localStorage, readable by any script").
// Post-v1.3.0 (roadmap item 3) — CSRF: login also sets a
// readable `rp-pos-csrf` cookie and returns its token in the
// body; `authHeaders()` echoes it as `X-CSRF-Token` on every
// request, which the server requires for cookie-authenticated
// mutations (Bearer requests are exempt).
//
// How the pieces fit:
//   * Browser: the cookie is the credential. `getToken()` returns a
//     non-null marker while a session is stored, so existing
//     truthiness checks ("are we signed in?") keep working; the
//     marker is NEVER sent as a Bearer token — `authHeaders()`
//     only sends a real token held in memory.
//   * Native Tauri: the token is kept in memory AND persisted in
//     the OS keychain via the `auth_keychain_*` Tauri commands
//     (post-v1.3.0 roadmap item 3 — see
//     `src-tauri/src/keychain.rs`): on startup
//     `restoreTauriSession()` reads it back, so a restart no
//     longer forces a fresh sign-in while the 8h session is still
//     live; logout clears the keychain entry. The loopback cookie
//     also works via `credentials: 'include'`, so a restart is only
//     needed when the cookie itself has expired.
//   * The JSON body still carries `token` (the server keeps
//     sending it) — that is what populates the in-memory token
//     after login; a session restored from storage after reload
//     has no in-memory token and relies on the cookie alone.
//
// Storage: only the session USER is persisted, under
// `rp-pos-session`. `TOKEN_KEY` (`rp-pos-token`) is retained as
// an export for interface stability; nothing writes it anymore,
// and `clearSession()` removes any leftover value, including the pre-rename `df-pos-token` key.
//
// Endpoints (through the Vite `/api` proxy in browser dev mode, or
// the embedded loopback `rp-edge` HTTP server in the native app):
//   POST /pos/auth/login          { email, password }
//   POST /pos/auth/counter-switch { email, pin?, badge_token? }
//   POST /pos/auth/logout         {}
//   POST /pos/auth/override-verify { user_id, pin, reason_code }
// Expected success shape (rp-auth-http LoginResponse, flat):
//   { token: "rsp_...", user_id, email, display_name, role,
//     customer_id, expires_at }
// The normalizer also accepts `access_token` / `session_token`
// for the token and a nested `user` / `staff` / `account` object.
// The HQ equivalents under `/api/v1/auth/*` are NOT used here:
// this app has no HQ base URL (everything proxies to the edge).

import { apiUrl, isTauri, tauriInvoke } from './apiBase'

export const TOKEN_KEY = 'rp-pos-token'
export const SESSION_KEY = 'rp-pos-session'
export { isTauri }

/**
 * Non-null stand-in returned by `getToken()` while a cookie
 * session is stored but no token is held in memory (after a page
 * reload). It means "signed in" only — it is not a credential and
 * is never sent as a Bearer token (see `authHeaders()`).
 */
const SESSION_MARKER = 'cookie-session'

/** The token held in memory since the last login (native Tauri path). */
let memoryToken: string | null = null

/** The CSRF token from the last login response (see `csrfHeaders`). */
let memoryCsrfToken: string | null = null

export interface SessionUser {
  id: string
  email: string
  display_name: string | null
  /** Role string as the backend sends it, e.g. "Cashier" / "Manager". */
  role: string
  /** Portal contractor only: the customer id the session is scoped to. */
  customer_id: string | null
}

export interface AuthSession {
  token: string
  user: SessionUser
  /** Double-submit CSRF token minted at login (absent for cookie-only restores). */
  csrf_token?: string
}

/** Thrown (instead of a plain Error) when the backend answers 401. */
export class UnauthorizedError extends Error {
  readonly status = 401
  constructor(message = 'Session expired — sign in again.') {
    super(message)
    this.name = 'UnauthorizedError'
  }
}

function storedUser(): SessionUser | null {
  try {
    const raw = window.localStorage.getItem(SESSION_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as { user?: Partial<SessionUser> | null }
    const user = parsed?.user
    if (typeof user?.id !== 'string') return null
    return user as SessionUser
  } catch {
    return null
  }
}

/**
 * The in-memory token when held, else the session marker while a
 * cookie session is stored, else null. Callers must only use this
 * as a "signed in" check — the marker is not a credential.
 */
export function getToken(): string | null {
  if (memoryToken) return memoryToken
  return storedUser() ? SESSION_MARKER : null
}

export function getSession(): AuthSession | null {
  const user = storedUser()
  if (!user) return null
  return { token: memoryToken ?? SESSION_MARKER, user }
}

/**
 * Native Tauri only: restore the in-memory token from the OS
 * keychain (post-v1.3.0 roadmap item 3), so a restart does not
 * force a fresh sign-in while the session is still live
 * server-side. Returns true when a token was restored AND a
 * session user is stored locally (the token alone names no user
 * — the user comes from localStorage, as before). No-op (false)
 * in browser mode, when nothing is stored, or when the keychain
 * is unavailable. Call once at app startup, before the first
 * authenticated fetch.
 */
export async function restoreTauriSession(): Promise<boolean> {
  if (!isTauri) return false
  try {
    const token = await tauriInvoke<string | null>('auth_keychain_get')
    if (typeof token !== 'string' || !token) return false
    if (!storedUser()) return false
    memoryToken = token
    return true
  } catch {
    return false
  }
}

/**
 * Persist the session user and hold the token in memory only.
 * The token is never written to localStorage anymore; leftover `rp-pos-token` values are removed, as is the
 * pre-rename `df-pos-token` key (v1.5.0 and earlier). In the native Tauri app
 * the token is ALSO stored in the OS keychain (best-effort: a
 * keychain failure never breaks the login — the in-memory token
 * still works for the app's lifetime).
 */
export function saveSession(session: AuthSession): void {
  if (session.token && session.token !== SESSION_MARKER) {
    memoryToken = session.token
    if (isTauri) {
      // Fire-and-forget: login must not wait on the keychain.
      tauriInvoke('auth_keychain_store', { token: session.token }).catch(() => {
        // Keychain unavailable (e.g. no OS store on this machine):
        // the session still works until the app restarts.
      })
    }
  }
  if (session.csrf_token) {
    memoryCsrfToken = session.csrf_token
  }
  window.localStorage.setItem(
    SESSION_KEY,
    JSON.stringify({ token: SESSION_MARKER, user: session.user }),
  )
  try {
    window.localStorage.removeItem(TOKEN_KEY)
    window.localStorage.removeItem('df-pos-token')
  } catch {
    // Storage unavailable — the in-memory token still works.
  }
}

export function clearSession(): void {
  memoryToken = null
  memoryCsrfToken = null
  if (isTauri) {
    // Fire-and-forget: local session is cleared regardless, and
    // logout must not fail because the keychain is unavailable.
    tauriInvoke('auth_keychain_clear').catch(() => {
      // Nothing stored, or no OS store — nothing to do.
    })
  }
  window.localStorage.removeItem(SESSION_KEY)
  try {
    window.localStorage.removeItem(TOKEN_KEY)
    window.localStorage.removeItem('df-pos-token')
  } catch {
    // Already gone.
  }
}

/**
 * Extra headers for an authenticated call. Sends a Bearer token
 * ONLY when a real token is held in memory; a cookie session
 * authenticates through the cookie (`credentials: 'include'` on
 * the fetch), so no header is needed — and the session marker
 * must never be sent as if it were a token.
 */
/**
 * The double-submit CSRF token for this session, read from the
 * readable `rp-pos-csrf` cookie the server set at login (the
 * source of truth after a reload, when no in-memory token
 * exists), falling back to the token from the login response.
 * Returns {} when no session exists. The header is harmless on
 * Bearer-authenticated requests (the server exempts them) and on
 * GETs (reads never need it) — it is sent whenever available so
 * every mutating fetch is covered without each caller thinking
 * about it.
 */
export function csrfHeaders(): Record<string, string> {
  const token = readCsrfCookie() ?? memoryCsrfToken
  return token ? { 'x-csrf-token': token } : {}
}

function readCsrfCookie(): string | null {
  try {
    for (const pair of document.cookie.split(';')) {
      const [name, ...rest] = pair.trim().split('=')
      if (name === 'rp-pos-csrf') {
        const value = rest.join('=').trim()
        return value ? value : null
      }
    }
  } catch {
    // No document.cookie (non-browser context) — fall back to memory.
  }
  return null
}

export function authHeaders(): Record<string, string> {
  return {
    ...(memoryToken ? { authorization: `Bearer ${memoryToken}` } : {}),
    ...csrfHeaders(),
  }
}

// --- 401 fan-out -----------------------------------------------------------
// api.ts calls notifyUnauthorized() on a 401; App listens for the
// `rust-pos-unauthorized` window event (and/or registers a callback)
// and returns to the login screen. Login/logout/override calls use
// authPost() below, which deliberately does NOT call this — a 401 from
// /pos/auth/login is a wrong password, not an expired session.

type UnauthorizedListener = () => void
let unauthorizedListener: UnauthorizedListener | null = null

export function setUnauthorizedListener(fn: UnauthorizedListener | null): void {
  unauthorizedListener = fn
}

export function notifyUnauthorized(): void {
  unauthorizedListener?.()
  window.dispatchEvent(new Event('rust-pos-unauthorized'))
}

// --- auth endpoint calls ---------------------------------------------------

interface ErrorWithStatus extends Error {
  status?: number
}

async function authPost(path: string, body: unknown): Promise<unknown> {
  const res = await fetch(await apiUrl(path), {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...authHeaders() },
    // The session cookie rides along; without this the browser
    // drops it on cross-origin calls (Tauri webview → loopback).
    credentials: 'include',
    body: JSON.stringify(body),
  })
  const json: unknown = await res.json().catch(() => null)
  if (!res.ok) {
    const message =
      typeof (json as { error?: unknown } | null)?.error === 'string'
        ? (json as { error: string }).error
        : `HTTP ${res.status}`
    const err = new Error(message) as ErrorWithStatus
    err.status = res.status
    throw err
  }
  return json
}

/**
 * Accept the contracted shape plus the two most likely renames.
 * Unknown/missing role defaults to Cashier (least privilege) rather
 * than failing the login — the backend still enforces RBAC.
 * The token may be absent: a cookie-only login response (the
 * cookie carries the credential) normalizes to the session marker.
 */
export function normalizeSession(json: unknown): AuthSession {
  const obj = (json ?? {}) as Record<string, unknown>
  const token = [obj.token, obj.access_token, obj.session_token].find(
    (t): t is string => typeof t === 'string' && t.length > 0,
  )
  // The real backend (rp-auth-http LoginResponse) is FLAT — {token, user_id,
  // email, display_name, role, customer_id, expires_at} — with no nested
  // `user` object. Fall back to the top-level object itself so the flat
  // shape parses; the nested shapes stay accepted as before.
  const rawUser = (obj.user ?? obj.staff ?? obj.account ?? obj) as Record<string, unknown>
  const id = [rawUser.id, rawUser.user_id].find(
    (v): v is string => typeof v === 'string' && v.length > 0,
  )
  if (!id) throw new Error('Login response did not include a user id.')
  const role =
    typeof rawUser.role === 'string' && rawUser.role
      ? rawUser.role
      : typeof obj.role === 'string' && obj.role
        ? obj.role
        : 'Cashier'
  return {
    token: token ?? SESSION_MARKER,
    csrf_token:
      typeof obj.csrf_token === 'string' && obj.csrf_token
        ? obj.csrf_token
        : undefined,
    user: {
      id,
      email: typeof rawUser.email === 'string' ? rawUser.email : '',
      display_name:
        typeof rawUser.display_name === 'string'
          ? rawUser.display_name
          : typeof rawUser.name === 'string'
            ? rawUser.name
            : null,
      role,
      customer_id:
        typeof rawUser.customer_id === 'string'
          ? rawUser.customer_id
          : typeof obj.customer_id === 'string'
            ? obj.customer_id
            : null,
    },
  }
}

export async function login(email: string, password: string): Promise<AuthSession> {
  const session = normalizeSession(await authPost('/pos/auth/login', { email, password }))
  saveSession(session)
  return session
}

// --- first-run setup -------------------------------------------------------
//   GET  /pos/auth/setup-status  → { needs_setup: true/false }
//   POST /pos/auth/setup  { email, display_name, password }
// Both go through `apiUrl()` — Vite `/api` proxy in browser dev mode,
// or the embedded loopback `rp-edge` HTTP server in the native Tauri app.

/**
 * True when this is a fresh install with no users yet. Any failure
 * (server down, unexpected shape) returns false — the caller falls
 * back to the normal login form and login is never blocked by this
 * check.
 */
export async function getSetupStatus(): Promise<boolean> {
  try {
    const res = await fetch(await apiUrl('/pos/auth/setup-status'), {
      credentials: 'include',
    })
    if (!res.ok) return false
    const json: unknown = await res.json().catch(() => null)
    return (json as { needs_setup?: unknown } | null)?.needs_setup === true
  } catch {
    return false
  }
}

/**
 * Create the first (admin) account and sign straight in: the returned
 * session is saved exactly like `login()` does (user persisted,
 * token in memory only), so there is no second sign-in step.
 */
export async function setupAdmin(
  email: string,
  displayName: string,
  password: string,
): Promise<AuthSession> {
  const session = normalizeSession(
    await authPost('/pos/auth/setup', {
      email,
      display_name: displayName,
      password,
    }),
  )
  saveSession(session)
  return session
}

/**
 * Fast operator switch. The email identifies the operator — a bare
 * PIN/badge cannot (Argon2id hashes cannot be searched) — so the
 * caller passes the email from the login form's Email field, and it
 * is sent on the HTTP body too (the `/pos/auth/counter-switch`
 * handler requires it; without it the request 422s).
 */
export async function counterSwitch(opts: {
  email: string
  pin?: string
  badgeToken?: string
}): Promise<AuthSession> {
  const body: Record<string, string> = { email: opts.email }
  if (opts.pin) body.pin = opts.pin
  if (opts.badgeToken) body.badge_token = opts.badgeToken
  const session = normalizeSession(await authPost('/pos/auth/counter-switch', body))
  saveSession(session)
  return session
}

/** Best-effort server logout; the local session is cleared regardless. */
export async function logout(): Promise<void> {
  try {
    await authPost('/pos/auth/logout', {})
  } catch {
    // A failed logout must not strand the operator on a signed-in UI.
  } finally {
    clearSession()
  }
}

/**
 * Manager override check. `reasonCode` is 'void' or 'price_override'
 * (assumed values — the backend defines the accepted set). A 401/403
 * answer means "not verified"; other failures are thrown.
 */
export async function verifyOverride(
  userId: string,
  pin: string,
  reasonCode: string,
): Promise<boolean> {
  try {
    const json = (await authPost('/pos/auth/override-verify', {
      user_id: userId,
      pin,
      reason_code: reasonCode,
    })) as Record<string, unknown> | null
    if (json && (json.ok === false || json.verified === false || json.approved === false)) {
      return false
    }
    return true
  } catch (err) {
    if ((err as ErrorWithStatus).status === 401 || (err as ErrorWithStatus).status === 403) {
      return false
    }
    throw err
  }
}

// --- role helpers (rp-auth RBAC: only Manager/Admin hold PosVoid and
// PosPriceOverride). UI-side only — the backend still enforces. --------

function normalizedRole(role: string): string {
  return role.trim().toLowerCase()
}

export function canVoid(role: string): boolean {
  const r = normalizedRole(role)
  return r === 'manager' || r === 'admin'
}

export function canPriceOverride(role: string): boolean {
  const r = normalizedRole(role)
  return r === 'manager' || r === 'admin'
}
