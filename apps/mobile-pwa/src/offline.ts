// Offline outbox for the mobile PWA (Phase 5, v0.6).
//
// Mutations attempted while offline (or when the fetch itself fails
// at the network level) are stored in localStorage and replayed by
// the Sync button when the device is back online.
//
// Post-v1.3.0 roadmap item 5 — idempotency: every mutation the
// PWA sends carries a client-generated UUIDv7 idempotency key
// (added by `api.ts` `mutate()`, stable across the live attempt
// and the outbox replay). The edge dedups POD, cycle-count scan /
// reconcile, and PO-receive replays by that key
// (`mobile_idempotency_keys`, migration 0022), so a replay that
// actually reached the server before the connection dropped
// applies once and returns the original result. Entries queued by
// older builds carry no key and replay as before (no dedup).
//
// A queued POD can also carry its photo bytes (`photo_data_url`):
// the photo could not be uploaded while offline, so the replay
// uploads it first (POST `/deliveries/{id}/pod/photo`) and then
// submits the POD with the stored reference. The POD gate is
// unchanged — signature + photo, server-verified.
//
// Phase 7: replay sends the session token with every entry, and
// refuses to run while logged out (the outbox is KEPT on logout —
// queued work is never deleted, it just waits for the next sign-in).
// A 401 mid-replay stops the replay immediately, keeps the remaining
// entries queued, and returns to the login screen.

import {
  UnauthorizedError,
  authHeaders,
  clearSession,
  getToken,
  notifyUnauthorized,
} from './auth'

export interface OutboxEntry {
  id: string
  label: string
  path: string
  body: unknown
  created_at: string
}

/** A client-generated UUIDv7 idempotency key: 48-bit Unix-ms
 * timestamp + version 7 + variant bits + random. Sortable by
 * creation time, unique per mutation attempt — the key the edge
 * dedups outbox replays on. */
export function newIdempotencyKey(): string {
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  let ms = Date.now()
  for (let i = 5; i >= 0; i--) {
    bytes[i] = ms % 256
    ms = Math.floor(ms / 256)
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x70
  bytes[8] = (bytes[8] & 0x3f) | 0x80
  const hex = [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('')
  return (
    `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-` +
    `${hex.slice(16, 20)}-${hex.slice(20)}`
  )
}

const KEY = 'decor-pos-mobile-outbox-v1'

export function loadOutbox(): OutboxEntry[] {
  try {
    const raw = localStorage.getItem(KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw) as OutboxEntry[]
    return Array.isArray(parsed) ? parsed : []
  } catch {
    return []
  }
}

function saveOutbox(entries: OutboxEntry[]): void {
  localStorage.setItem(KEY, JSON.stringify(entries))
}

export function addToOutbox(label: string, path: string, body: unknown): OutboxEntry {
  const entry: OutboxEntry = {
    id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    label,
    path,
    body,
    created_at: new Date().toISOString(),
  }
  saveOutbox([...loadOutbox(), entry])
  return entry
}

export function removeFromOutbox(id: string): void {
  saveOutbox(loadOutbox().filter((e) => e.id !== id))
}

export function clearOutbox(): void {
  localStorage.removeItem(KEY)
}

export interface ReplayResult {
  sent: string[]
  failed: { label: string; error: string }[]
}

/** Replay every queued mutation in order. Successes are removed;
 * failures stay queued and the rest are still attempted. Refuses to
 * run while logged out; a 401 stops the replay at once (remaining
 * entries stay queued for the next sign-in). A queued POD that
 * carries its photo bytes uploads the photo first, then submits
 * the POD with the stored reference. */
export async function replayOutbox(): Promise<ReplayResult> {
  const result: ReplayResult = { sent: [], failed: [] }
  if (!getToken()) {
    result.failed.push({
      label: 'Outbox replay',
      error: 'Not signed in — sign in to sync the outbox.',
    })
    return result
  }
  const entries = loadOutbox()
  // A 401 anywhere in the replay stops everything: the session is
  // gone, the current entry and all later ones stay queued.
  const abortForAuth = (label: string, i: number): never => {
    clearSession()
    notifyUnauthorized()
    result.failed.push({
      label,
      error: 'Session expired — sign in again to sync.',
    })
    for (const rest of entries.slice(i + 1)) {
      result.failed.push({ label: rest.label, error: 'Not attempted — session expired.' })
    }
    throw new UnauthorizedError()
  }
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i]
    try {
      const body = await prepareReplayBody(entry, () => abortForAuth(entry.label, i))
      const res = await fetch(`/api${entry.path}`, {
        method: 'POST',
        credentials: 'include',
        headers: { 'content-type': 'application/json', ...authHeaders() },
        body: JSON.stringify(body),
      })
      const json = await res.json().catch(() => null)
      if (!res.ok) {
        if (res.status === 401) abortForAuth(entry.label, i)
        throw new Error(
          typeof json?.error === 'string' ? json.error : `HTTP ${res.status}`,
        )
      }
      removeFromOutbox(entry.id)
      result.sent.push(entry.label)
    } catch (err) {
      if (err instanceof UnauthorizedError) throw err
      result.failed.push({
        label: entry.label,
        error: err instanceof Error ? err.message : String(err),
      })
    }
  }
  return result
}

/**
 * The body to replay for an entry. A queued POD carries its photo
 * bytes (`photo_data_url`, set when the photo could not be
 * uploaded while offline): upload them first, then rewrite the
 * body with the stored reference + server hash and drop the bytes
 * — the POD submission itself never carries them. Throws on a
 * failed upload (the entry stays queued, photo included) and calls
 * `onAuthFailure` on a 401 (which stops the whole replay).
 */
async function prepareReplayBody(
  entry: OutboxEntry,
  onAuthFailure: () => never,
): Promise<unknown> {
  const body = entry.body
  if (!body || typeof body !== 'object' || Array.isArray(body)) return body
  const obj = body as Record<string, unknown>
  if (typeof obj.photo_data_url !== 'string' || !obj.photo_data_url) return body
  const match = /^\/deliveries\/([^/]+)\/pod$/.exec(entry.path)
  if (!match) return body
  const dataUrl = obj.photo_data_url
  const photoB64 = dataUrl.includes(',') ? dataUrl.split(',').slice(1).join(',') : dataUrl
  const res = await fetch(`/api/deliveries/${match[1]}/pod/photo`, {
    method: 'POST',
    credentials: 'include',
    headers: { 'content-type': 'application/json', ...authHeaders() },
    body: JSON.stringify({
      filename:
        typeof obj.photo_filename === 'string' && obj.photo_filename
          ? obj.photo_filename
          : 'delivery.jpg',
      content_type:
        typeof obj.photo_content_type === 'string' && obj.photo_content_type
          ? obj.photo_content_type
          : 'image/jpeg',
      photo_b64: photoB64,
    }),
  })
  const json = await res.json().catch(() => null)
  if (!res.ok) {
    if (res.status === 401) onAuthFailure()
    throw new Error(
      typeof json?.error === 'string'
        ? `Photo upload failed: ${json.error}`
        : `Photo upload failed: HTTP ${res.status}`,
    )
  }
  const { photo_data_url: _dropped, photo_filename: _f, photo_content_type: _c, ...rest } = obj
  return {
    ...rest,
    photo_ref: (json as { photo_ref?: unknown }).photo_ref,
    photo_sha256: (json as { sha256_hex?: unknown }).sha256_hex,
  }
}
