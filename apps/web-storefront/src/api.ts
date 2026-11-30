// Storefront client: plain HTTP to the edge (Vite proxies
// `/api/*` to a `df-server edge` on 127.0.0.1:8080). No mocks —
// every call hits the real edge API. Guest checkout: no login,
// no card fields — checkout is authorized by the mock provider
// in dev (no live payment API, no card data stored).

import type { BopisOrderResponse, BopisOrderView, CatalogProduct } from './types'

/**
 * Double-submit CSRF header for the staff-gated calls (counter
 * pickup completion runs as a signed-in session, so it needs the
 * `X-CSRF-Token` header matching the `df-pos-csrf` cookie — see
 * `df-auth-http/src/csrf.rs`). Public catalog / BOPIS-order calls
 * are ungated, so the header is harmless there. Read from
 * `document.cookie`; absent when no session exists.
 */
function csrfHeaders(): Record<string, string> {
  try {
    for (const pair of document.cookie.split(';')) {
      const [name, ...rest] = pair.trim().split('=')
      if (name === 'df-pos-csrf') {
        const value = rest.join('=').trim()
        return value ? { 'x-csrf-token': value } : {}
      }
    }
  } catch {
    // Non-browser context — no cookie to read.
  }
  return {}
}

async function http<T>(path: string, body?: unknown): Promise<T> {
  const res = await fetch(`/api${path}`, {
    method: body === undefined ? 'GET' : 'POST',
    headers: { 'content-type': 'application/json', ...csrfHeaders() },
    // Post-v1.2.9: send the httpOnly session cookie when one
    // exists (counter pickup completion runs as a signed-in
    // session); public catalog calls are unaffected.
    credentials: 'include',
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const json = await res.json().catch(() => null)
  if (!res.ok) {
    throw new Error(
      typeof json?.error === 'string'
        ? json.error
        : typeof json?.message === 'string'
          ? json.message
          : `HTTP ${res.status}`,
    )
  }
  return json as T
}

export async function getHealth(): Promise<{ store_id: string; status: string }> {
  return http('/health')
}

export async function getCatalog(): Promise<CatalogProduct[]> {
  return http('/catalog/products')
}

export async function placeBopisOrder(body: {
  lines: { product_id: string; qty: string }[]
  pickup_name: string
  contact: string
  scheduled_at: string
}): Promise<BopisOrderResponse> {
  return http('/bopis/orders', body)
}

export async function getBopisOrder(orderId: string): Promise<BopisOrderView> {
  return http(`/bopis/orders/${encodeURIComponent(orderId)}`)
}

export async function completePickup(orderId: string): Promise<BopisOrderView> {
  return http(`/bopis/orders/${encodeURIComponent(orderId)}/complete-pickup`, {})
}
