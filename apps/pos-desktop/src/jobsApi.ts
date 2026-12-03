// Edge client for contractor jobs + month-end AR statements
// (post-v1.2.9 roadmap item #3). Mirrors the `http()` helper in
// api.ts (same Bearer session, same 401 handling) — the jobs /
// statement calls live here so api.ts stays untouched.

import { apiUrl } from './apiBase'
import {
  UnauthorizedError,
  authHeaders,
  clearSession,
  notifyUnauthorized,
} from './auth'
import type { Money } from './types'

export interface CustomerJob {
  id: string
  customer_id: string
  job_code: string
  job_name: string
  site_address_json: unknown
  tax_zone_override: string | null
  is_active: boolean
}

export interface StatementRunEntry {
  customer_id: string
  account_number: string
  statement_id: string
  closing_balance: Money
  pdf_bytes: number | null
  pdf_sha256: string | null
  error: string | null
}

export interface StatementRunSummary {
  period: string
  period_start: string
  period_end: string
  statements: StatementRunEntry[]
}

/** One frozen row of `statements` (decimals serialise as strings). */
export interface StatementRow {
  id: string
  customer_id: string
  period_start: string
  period_end: string
  opening_balance: string
  charges_total: string
  payments_total: string
  finance_charge_total: string
  closing_balance: string
  aging_json: Record<string, string>
  pdf_sha256: string | null
  created_at: string
}

export interface StatementLine {
  entry_id: string
  entry_date: string
  entry_type: string
  reference: string
  amount: Money
  due_date: string | null
}

export interface Statement {
  id: string
  customer_id: string
  account_number: string
  currency: string
  period_start: string
  period_end: string
  opening_balance: Money
  charges_total: Money
  payments_total: Money
  finance_charge_total: Money
  closing_balance: Money
  aging: {
    current: Money
    days_31_60: Money
    days_61_90: Money
    days_91_120: Money
    over_120: Money
  }
  lines: StatementLine[]
}

async function http<T>(path: string, body?: unknown): Promise<T> {
  const res = await fetch(await apiUrl(path), {
    method: body === undefined ? 'GET' : 'POST',
    credentials: 'include',
    headers: { 'content-type': 'application/json', ...authHeaders() },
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

/** `YYYY-MM` for the previous calendar month (the usual run). */
export function previousMonthPeriod(now = new Date()): string {
  const year = now.getMonth() === 0 ? now.getFullYear() - 1 : now.getFullYear()
  const month = now.getMonth() === 0 ? 12 : now.getMonth()
  return `${year}-${String(month).padStart(2, '0')}`
}

// --- customer jobs ----------------------------------------------------------

export async function listCustomerJobs(customerId: string): Promise<CustomerJob[]> {
  return http<CustomerJob[]>(`/pos/customers/${customerId}/jobs`)
}

export async function createCustomerJob(
  customerId: string,
  body: { job_code: string; job_name: string; site_address_json?: unknown; tax_zone_override?: string | null },
): Promise<CustomerJob> {
  return http<CustomerJob>(`/pos/customers/${customerId}/jobs`, body)
}

export async function updateCustomerJob(
  jobId: string,
  body: { job_code?: string; job_name?: string; site_address_json?: unknown; tax_zone_override?: string | null; is_active?: boolean },
): Promise<CustomerJob> {
  return http<CustomerJob>(`/pos/customers/jobs/${jobId}/update`, body)
}

export async function deleteCustomerJob(jobId: string): Promise<{ id: string; deleted: boolean }> {
  return http<{ id: string; deleted: boolean }>(`/pos/customers/jobs/${jobId}/delete`, {})
}

// --- month-end AR statements ------------------------------------------------

export async function listStatements(customerId: string): Promise<StatementRow[]> {
  return http<StatementRow[]>(`/ar/statements?customer_id=${customerId}`)
}

export async function runStatements(period: string): Promise<StatementRunSummary> {
  return http<StatementRunSummary>('/ar/statements/run', { period })
}

export async function previewStatement(customerId: string, period: string): Promise<Statement> {
  return http<Statement>(`/ar/statements/preview?customer_id=${customerId}&period=${period}`)
}

/** Download the rendered statement PDF (triggers a browser save). */
export async function downloadStatementPdf(
  customerId: string,
  period: string,
  filename: string,
): Promise<void> {
  const res = await fetch(
    await apiUrl(`/ar/statements/pdf?customer_id=${customerId}&period=${period}`),
    { credentials: 'include', headers: { ...authHeaders() } },
  )
  if (!res.ok) {
    if (res.status === 401) {
      clearSession()
      notifyUnauthorized()
      throw new UnauthorizedError()
    }
    const json = await res.json().catch(() => null)
    throw new Error(typeof json?.error === 'string' ? json.error : `HTTP ${res.status}`)
  }
  const blob = await res.blob()
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  document.body.appendChild(a)
  a.click()
  a.remove()
  URL.revokeObjectURL(url)
}

// --- finance charges (decompile idea #2) ------------------------------------

/** One row of `store_finance_charge_settings` (decimals serialise as strings). */
export interface FinanceChargeSettings {
  store_id: string
  default_rate_pct_monthly: string | null
  grace_days: number | null
  min_balance: string | null
  min_assessment: string | null
  description: string | null
}

export interface FinanceChargePosted {
  customer_id: string
  entry_id: string
  period_start: string
  period_end: string
  overdue_balance: Money
  rate_pct: string
  amount: Money
}

export interface FinanceChargePreview {
  customer_id: string
  account_number: string
  overdue_balance: Money
  rate_pct: string
  amount: Money
  skipped_reason: string | null
}

export interface FinanceChargeRunSummary {
  as_of: string
  period_start: string
  period_end: string
  posted: FinanceChargePosted[]
  skipped: number
}

export interface FinanceChargeJournalEntry {
  entry_id: string
  customer_id: string
  account_number: string
  amount: Money
  assessed_on: string
  period_start: string
  period_end: string
}

/** Dry run: what a finance-charge assessment as of `asOf` would post. Posts nothing. */
export async function previewFinanceCharges(asOf: string): Promise<FinanceChargePreview[]> {
  return http<FinanceChargePreview[]>(`/ar/finance-charges/preview?as_of=${asOf}`)
}

/** Assess finance charges as of `asOf` (idempotent per calendar month). */
export async function runFinanceCharges(
  asOf: string,
  ratePctMonthly?: string,
): Promise<FinanceChargeRunSummary> {
  return http<FinanceChargeRunSummary>('/ar/finance-charges/run', {
    as_of: asOf,
    ...(ratePctMonthly ? { rate_pct_monthly: ratePctMonthly } : {}),
  })
}

/** Posted finance charges for a calendar month (`YYYY-MM`) — the journal. */
export async function financeChargeJournal(period: string): Promise<FinanceChargeJournalEntry[]> {
  return http<FinanceChargeJournalEntry[]>(`/ar/finance-charges?period=${period}`)
}

export async function getFinanceChargeSettings(): Promise<FinanceChargeSettings> {
  return http<FinanceChargeSettings>('/admin/finance-charge-settings')
}

export async function updateFinanceChargeSettings(body: {
  default_rate_pct_monthly?: string | null
  grace_days?: number | null
  min_balance?: string | null
  min_assessment?: string | null
  description?: string | null
}): Promise<FinanceChargeSettings> {
  return http<FinanceChargeSettings>('/admin/finance-charge-settings', body)
}
