// Contractor portal client: plain HTTP to the edge (Vite proxies
// `/api/*` to a `df-server edge` on 127.0.0.1:8080). No mocks —
// every call hits the real edge API.
//
// Phase 7: the portal is signed in with email + password (POST
// /pos/auth/login). The login response carries the contractor's
// customer id; that session-derived id — never a `?customer=` URL
// parameter or a stored customer id — is the scope for every call,
// and every call carries `Authorization: Bearer <token>` (localStorage
// key `df-pos-token`, same as the other Phase 7 apps). A 401 clears
// the session and returns to the login screen. The backend scopes all
// portal data to the logged-in contractor server-side.

import {
  UnauthorizedError,
  authHeaders,
  clearSession,
  notifyUnauthorized,
} from './auth'
import type {
  BillPayResult,
  Money,
  PortalCustomerView,
  PortalPaymentRow,
  PortalReorderResponse,
  StatementRow,
  TintFormula,
  Transaction,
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

export async function getPortalCustomer(customerId: string): Promise<PortalCustomerView> {
  return http(`/portal/customers/${customerId}`)
}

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

export async function getPortalInvoices(customerId: string): Promise<Transaction[]> {
  return http(`/portal/customers/${customerId}/invoices`)
}

export async function getPortalStatements(customerId: string): Promise<StatementRow[]> {
  return http(`/portal/customers/${customerId}/statements`)
}

export async function getPortalFormulas(customerId: string): Promise<TintFormula[]> {
  return http(`/portal/customers/${customerId}/formulas`)
}

export async function getPortalPayments(customerId: string): Promise<PortalPaymentRow[]> {
  return http(`/portal/customers/${customerId}/payments`)
}

export async function createReorder(body: {
  customer_id: string
  formula_id: string
  qty: string
  job_id: string | null
  fulfillment: 'Pickup' | 'Delivery'
}): Promise<PortalReorderResponse> {
  return http('/portal/reorders', body)
}

export async function payBill(body: {
  customer_id: string
  amount: Money
  method: 'card' | 'ach'
  idempotency_key: string
}): Promise<BillPayResult> {
  return http('/portal/payments', body)
}
