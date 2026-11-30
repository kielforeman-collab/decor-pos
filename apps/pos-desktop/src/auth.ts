// Phase 7 (v1.1) — session auth for the counter POS.
// Post-v1.2.9 (roadmap item 5) — the session token no longer lives
// in localStorage: the server sets it as an httpOnly cookie
// (`df-pos-session`) on login/setup, and every fetch sends it with
// `credentials: 'include'`. A script on this origin can no longer
// read the token — that was the Phase 7 known limit ("tokens live
// in localStorage, readable by any script").
//
// How the pieces fit:
//   * Browser: the cookie is the credential. `getToken()` returns a
//     non-null marker while a session is stored, so existing
//     truthiness checks ("are we signed in?") keep working; the
//     marker is NEVER sent as a Bearer token — `authHeaders()`
//     only sends a real token held in memory.
//   * Native Tauri: there is no OS-keychain plumbing in this app
//     (no keyring/stronghold in `src-tauri`, and the `auth_*`
//     Tauri commands are never called from TS — login goes over
//     HTTP to the loopback edge), so the token is kept in memory
//     only: it survives for the app's lifetime, and signing in
//     again is required after a restart. The loopback cookie also
//     works via `credentials: 'include'`, so a restart is only
//     needed when the cookie itself has expired.
//   * The JSON body still carries `token` (the server keeps
//     sending it) — that is what populates the in-memory token
//     after login; a session restored from storage after reload
//     has no in-memory token and relies on the cookie alone.
//
// Storage: only the session USER is persisted, under
// `df-pos-session`. `TOKEN_KEY` (`df-pos-token`) is retained as
// an export for interface stability; nothing writes it anymore,
// and `clearSession()` removes any leftover v1.1 value.
//
// Endpoints (through the Vite `/api` proxy in browser dev mode, or
// the embedded loopback `df-edge` HTTP server in the native app):
//   POST /pos/auth/login          { email, password }
//   POST /pos/auth/counter-switch { email, pin?, badge_token? }
//   POST /pos/auth/logout         {}
//   POST /pos/auth/override-verify { user_id, pin, reason_code }
// Expected success shape (df-auth-http LoginResponse, flat):
//   { token: "dfp_...", user_id, email, display_name, role,
//     customer_id, expires_at }
// The normalizer also accepts `access_token` / `session_token`
// for the token and a nested `user` / `staff` / `account` object.
// The HQ equivalents under `/api/v1/auth/*` are NOT used here:
// this app has no HQ base URL (everything proxies to the edge).

import { apiUrl, isTauri } from './apiBase'

export const TOKEN_KEY = 'df-pos-token'
export const SESSION_KEY = 'df-pos-session'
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
 * Persist the session user and hold the token in memory only.
 * The token is never written to localStorage anymore; a leftover
 * v1.1 `df-pos-token` value is removed.
 */
export function saveSession(session: AuthSession): void {
  if (session.token && session.token !== SESSION_MARKER) {
    memoryToken = session.token
  }
  window.localStorage.setItem(
    SESSION_KEY,
    JSON.stringify({ token: SESSION_MARKER, user: session.user }),
  )
  try {
    window.localStorage.removeItem(TOKEN_KEY)
  } catch {
    // Storage unavailable — the in-memory token still works.
  }
}

export function clearSession(): void {
  memoryToken = null
  window.localStorage.removeItem(SESSION_KEY)
  try {
    window.localStorage.removeItem(TOKEN_KEY)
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
export function authHeaders(): Record<string, string> {
  return memoryToken ? { authorization: `Bearer ${memoryToken}` } : {}
}

// --- 401 fan-out -----------------------------------------------------------
// api.ts calls notifyUnauthorized() on a 401; App listens for the
// `decor-pos-unauthorized` window event (and/or registers a callback)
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
  window.dispatchEvent(new Event('decor-pos-unauthorized'))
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
  // The real backend (df-auth-http LoginResponse) is FLAT — {token, user_id,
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
// or the embedded loopback `df-edge` HTTP server in the native Tauri app.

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

// --- role helpers (df-auth RBAC: only Manager/Admin hold PosVoid and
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
