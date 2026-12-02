// Mobile client: plain HTTP to the edge (Vite proxies `/api/*` to
// a `df-server edge` on 127.0.0.1:8080). No mocks — every call hits
// the real edge API. Request shapes match
// apps/web-backoffice/src/api.ts exactly where the endpoint is shared.
//
// Phase 7: every call carries `Authorization: Bearer <token>` from
// localStorage key `df-pos-token` (same key in all four Phase 7 apps).
// A 401 clears the session and notifies the app (see src/auth.ts),
// which returns to the login screen. Queued outbox mutations are
// replayed with the token too (see src/offline.ts) — and never while
// logged out.
//
// Writes go through `mutate()`: while offline (or when the network
// fails) the mutation is queued in the localStorage outbox instead
// of being lost; see src/offline.ts for the idempotency caveat.

import {
  UnauthorizedError,
  authHeaders,
  clearSession,
  notifyUnauthorized,
} from './auth'
import { addToOutbox, newIdempotencyKey } from './offline'
import type {
  CrmActivity,
  DeliveryView,
  MobileKpis,
  PhysicalCount,
  PurchaseOrderView,
  SaleInput,
  Transfer,
} from './types'

async function http<T>(path: string, body?: unknown, method?: 'GET' | 'POST' | 'PUT'): Promise<T> {
  const res = await fetch(`/api${path}`, {
    method: method ?? (body === undefined ? 'GET' : 'POST'),
    headers: { 'content-type': 'application/json', ...authHeaders() },
    // Post-v1.2.9 the session is an httpOnly cookie — send it.
    credentials: 'include',
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const json = await res.json().catch(() => null)
  if (!res.ok) {
    if (res.status === 401) {
      clearSession()
      notifyUnauthorized()
      throw new UnauthorizedError()
    }
    throw new Error(typeof json?.error === 'string' ? json.error : `HTTP ${res.status}`)
  }
  return json as T
}

export type MutationResult<T> = { queued: true } | { queued: false; data: T }

/** The signed-in account's saved theme pick (GET /pos/auth/me/theme).
 * Null when the account never picked one — the browser-local choice
 * is the fallback. The hook in shared-themes calls this on sign-in. */
export async function getAccountTheme(): Promise<string | null> {
  const res = await http<{ theme: string | null }>('/pos/auth/me/theme')
  return res.theme
}

/** Save the account's theme pick (PUT /pos/auth/me/theme). Only the
 * five builtin ids are ever sent; custom themes stay browser-local. */
export async function saveAccountTheme(theme: string): Promise<void> {
  await http<{ theme: string | null }>('/pos/auth/me/theme', { theme }, 'PUT')
}

/** Stamp a client-generated UUIDv7 idempotency key onto a
 * mutation body (post-v1.3.0 roadmap item 5). The key is
 * generated once per `mutate()` call, so the live attempt and
 * any outbox replay of the same mutation carry the same key and
 * the edge dedups the replay. Bodies that already carry a key
 * keep it; non-object bodies pass through unchanged. */
function withIdempotencyKey(body: unknown): unknown {
  if (body && typeof body === 'object' && !Array.isArray(body)) {
    const obj = body as Record<string, unknown>
    if (typeof obj.idempotency_key !== 'string' || !obj.idempotency_key) {
      return { ...obj, idempotency_key: newIdempotencyKey() }
    }
  }
  return body
}

/** POST, or queue in the outbox when offline / unreachable.
 * Server rejections (4xx/5xx with a body) throw and are NOT queued:
 * replaying a rejected write cannot make it valid. */
function queue(label: string, path: string, body: unknown): void {
  addToOutbox(label, path, body)
  window.dispatchEvent(new Event('decor-pos-outbox'))
}

async function mutate<T>(label: string, path: string, body: unknown): Promise<MutationResult<T>> {
  const keyed = withIdempotencyKey(body)
  if (!navigator.onLine) {
    queue(label, path, keyed)
    return { queued: true }
  }
  try {
    const data = await http<T>(path, keyed)
    return { queued: false, data }
  } catch (err) {
    // A fetch TypeError means the request never reached the server
    // (edge down, Wi-Fi dropped): queue it — with the SAME
    // idempotency key, so a replay after a half-delivered attempt
    // dedups server-side instead of applying twice. Anything else
    // is a server-side rejection — surface it, don't queue it.
    if (err instanceof TypeError) {
      queue(label, path, keyed)
      return { queued: true }
    }
    throw err
  }
}

export const DEMO_STORE_ID = '00000000-0000-0000-0000-00000000a000'
export const DEMO_ORG_ID = '00000000-0000-0000-0000-00000000b000'

export async function getHealth(): Promise<{ store_id: string; status: string }> {
  return http('/health')
}

// --- Outside Sales: KPIs ----------------------------------------------------

export async function getKpis(storeId: string): Promise<MobileKpis> {
  return http(`/mobile/kpis?store_id=${storeId}`)
}

// --- Warehouse: purchasing --------------------------------------------------

export async function listPurchaseOrders(storeId: string): Promise<PurchaseOrderView[]> {
  return http(`/purchasing/orders?store_id=${storeId}`)
}

export async function receivePurchaseOrder(
  poId: string,
  lines: { product_id: string; qty: string }[],
): Promise<MutationResult<PurchaseOrderView>> {
  return mutate(`PO receive ${poId.slice(0, 8)}`, `/purchasing/orders/${poId}/receive`, { lines })
}

// --- Warehouse: counts ------------------------------------------------------

export async function startCount(storeId: string): Promise<MutationResult<PhysicalCount>> {
  return mutate('Start count', '/inventory/counts', { store_id: storeId })
}

export async function listCounts(storeId: string): Promise<PhysicalCount[]> {
  return http(`/inventory/counts?store_id=${storeId}`)
}

export async function scanCount(
  id: string,
  productId: string,
  countedQty: string,
): Promise<MutationResult<PhysicalCount>> {
  return mutate(`Count scan ${id.slice(0, 8)}`, `/inventory/counts/${id}/scan`, {
    product_id: productId,
    counted_qty: countedQty,
  })
}

export async function reconcileCount(
  id: string,
): Promise<
  MutationResult<{
    count_id: string
    adjustments: { product_id: string; on_hand_before: string; counted_qty: string; adjustment: string }[]
  }>
> {
  return mutate(`Count reconcile ${id.slice(0, 8)}`, `/inventory/counts/${id}/reconcile`, {})
}

// --- Warehouse: transfers ---------------------------------------------------

export async function createTransfer(body: {
  from_store_id: string
  to_store_id: string
  lines: { product_id: string; qty: string; unit_cost: string }[]
}): Promise<MutationResult<Transfer>> {
  return mutate('Create transfer', '/inventory/transfers', body)
}

export async function listTransfers(storeId: string): Promise<Transfer[]> {
  return http(`/inventory/transfers?store_id=${storeId}`)
}

export async function shipTransfer(id: string): Promise<MutationResult<Transfer>> {
  return mutate(`Ship transfer ${id.slice(0, 8)}`, `/inventory/transfers/${id}/ship`, {})
}

export async function receiveTransfer(id: string): Promise<MutationResult<Transfer>> {
  return mutate(`Receive transfer ${id.slice(0, 8)}`, `/inventory/transfers/${id}/receive`, {})
}

// --- Outside Sales: CRM -----------------------------------------------------

export async function listActivities(params?: {
  customer_id?: string
  activity_type?: string
  completed?: boolean
}): Promise<CrmActivity[]> {
  const q = new URLSearchParams()
  if (params?.customer_id) q.set('customer_id', params.customer_id)
  if (params?.activity_type) q.set('activity_type', params.activity_type)
  if (params?.completed !== undefined) q.set('completed', String(params.completed))
  const suffix = q.toString() ? `?${q}` : ''
  return http(`/crm/activities${suffix}`)
}

export async function createActivity(body: {
  customer_id?: string | null
  activity_type: string
  subject: string
  notes?: string | null
  created_by?: string | null
  due_at?: string | null
}): Promise<MutationResult<CrmActivity>> {
  return mutate(`Activity: ${body.subject.slice(0, 40)}`, '/crm/activities', body)
}

// --- Outside Sales: quotes --------------------------------------------------

export async function recordQuote(input: SaleInput): Promise<MutationResult<{ transaction_id: string }>> {
  return mutate('Record quote', '/pos/quotes', input)
}

// --- Delivery Driver --------------------------------------------------------

export async function listDispatch(params?: {
  status?: string
  driver_id?: string
  scheduled_date?: string
}): Promise<DeliveryView[]> {
  const q = new URLSearchParams()
  if (params?.status) q.set('status', params.status)
  if (params?.driver_id) q.set('driver_id', params.driver_id)
  if (params?.scheduled_date) q.set('scheduled_date', params.scheduled_date)
  const suffix = q.toString() ? `?${q}` : ''
  return http(`/deliveries/dispatch${suffix}`)
}

export async function getDelivery(id: string): Promise<DeliveryView> {
  return http(`/deliveries/${id}`)
}

export async function setDeliveryStatus(
  id: string,
  body: { status: string; actor_user_id?: string | null; note?: string | null },
): Promise<MutationResult<DeliveryView>> {
  return mutate(`Delivery ${id.slice(0, 8)} → ${body.status}`, `/deliveries/${id}/status`, body)
}

export async function submitPod(
  id: string,
  body: {
    signature_b64: string
    photo_ref?: string | null
    photo_sha256?: string | null
    received_by: string
    signed_at?: string | null
    actor_user_id?: string | null
    /** Queued-offline photo bytes (data URL) + its filename /
     * content type: the outbox replay uploads them first and
     * rewrites `photo_ref` / `photo_sha256` before submitting.
     * Never sent on a live submit (the photo is uploaded first). */
    photo_data_url?: string | null
    photo_filename?: string | null
    photo_content_type?: string | null
  },
): Promise<MutationResult<DeliveryView>> {
  return mutate(`POD ${id.slice(0, 8)}`, `/deliveries/${id}/pod`, body)
}

/** Upload a POD photo to the edge (base64 bytes + content type,
 * 5 MB cap server-side). Returns the stored reference + SHA-256
 * to record on the POD submission. Throws TypeError when the
 * edge is unreachable — the caller queues the POD with the photo
 * bytes instead. */
export async function uploadPodPhoto(
  deliveryId: string,
  photo: { filename: string; content_type: string; photo_b64: string },
): Promise<{
  photo_ref: string
  sha256_hex: string
  size_bytes: number
  content_type: string
}> {
  return http(`/deliveries/${deliveryId}/pod/photo`, photo)
}

/** SHA-256 hex of a file's bytes, computed in-browser (WebCrypto). */
export async function sha256Hex(bytes: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', bytes)
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join('')
}
