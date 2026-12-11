// Back-office HTTP API helpers absorbed into pos-desktop (counts, shelf tags,
// matrix pricing rules, CRM, deliveries/POD, EDI intake/832, reports/BI,
// and Scheduling+). Uses the same Bearer session & 401 handling as api.ts.

import { apiUrl } from './apiBase'
import {
  UnauthorizedError,
  authHeaders,
  clearSession,
  notifyUnauthorized,
} from './auth'
import type {
  AdminUserSummary,
  Appointment,
  BarcodeLabelsRequest,
  BarcodeLabelsResponse,
  BulkMatrixPreview,
  BulkMatrixResult,
  BulkMatrixUpdateRequest,
  CatalogImportResponse,
  CountReconcileResponse,
  CountVarianceReport,
  CoverageCheck,
  CreateAdminUserRequest,
  CreateServiceTokenResponse,
  CreditHoldReport,
  CrmActivity,
  CrmSavedView,
  DailyUsageReport,
  DeadLetterActionResponse,
  DeadLetterEntry,
  DeliveryView,
  EcoRemittanceReport,
  EmailDelivery,
  ForecastReport,
  HardwareSettingsResponse,
  HqSyncConflict,
  InquiryRow,
  IntakeResponse,
  LapsedReport,
  LowStockReport,
  PackingSlipView,
  PhysicalCount,
  PriceCatalogApplicationRow,
  PriceMatrixPage,
  PriceMatrixRow,
  PricingRuleRow,
  CreatePromotionRequest,
  Promotion,
  PrintBarcodeLabelsResponse,
  RevokeServiceTokenResponse,
  RevokeUserSessionsResponse,
  SavedViewCustomer,
  SendQueuedMailSummary,
  ServiceTokenSummary,
  ShelfTagResponse,
  ShiftTemplate,
  SlowStockReport,
  StaffShift,
  StoreSettingsResponse,
  TimeclockEntry,
  UpdateAdminUserRequest,
  UpdateHardwareSettingsRequest,
  UpdateStoreSettingsRequest,
} from './backofficeTypes'

async function http<T>(path: string, body?: unknown): Promise<T> {
  const res = await fetch(await apiUrl(path), {
    method: body === undefined ? 'GET' : 'POST',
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

// --- Physical counts -------------------------------------------------------

export async function startCount(
  storeId: string,
  opts?: {
    name?: string
    category?: string
    line_code?: string
    vendor_id?: string
  },
): Promise<PhysicalCount> {
  return http('/inventory/counts', {
    store_id: storeId,
    name: opts?.name ?? null,
    category: opts?.category ?? null,
    line_code: opts?.line_code ?? null,
    vendor_id: opts?.vendor_id ?? null,
  })
}

export async function listCounts(storeId: string): Promise<PhysicalCount[]> {
  return http(`/inventory/counts?store_id=${encodeURIComponent(storeId)}`)
}

export async function getCountVariance(id: string): Promise<CountVarianceReport> {
  return http(`/inventory/counts/${encodeURIComponent(id)}/variance`)
}

export async function scanCount(
  id: string,
  productId: string,
  countedQty: string,
  opts?: { increment?: boolean; reason?: string },
): Promise<PhysicalCount> {
  return http(`/inventory/counts/${encodeURIComponent(id)}/scan`, {
    product_id: productId,
    counted_qty: countedQty,
    increment: opts?.increment ?? false,
    reason: opts?.reason ?? null,
  })
}

export async function reconcileCount(id: string): Promise<CountReconcileResponse> {
  return http(`/inventory/counts/${encodeURIComponent(id)}/reconcile`, {})
}

// --- Shelf tags & bulk matrix pricing --------------------------------------

export async function getShelfTag(productId: string): Promise<ShelfTagResponse> {
  return http(`/inventory/shelf-tags?product_id=${encodeURIComponent(productId)}`)
}

// --- Barcode labels ---------------------------------------------------------

export async function previewBarcodeLabels(
  req: BarcodeLabelsRequest,
): Promise<BarcodeLabelsResponse> {
  return http('/inventory/labels/preview', req)
}

export async function printBarcodeLabels(
  req: BarcodeLabelsRequest,
): Promise<PrintBarcodeLabelsResponse> {
  return http('/inventory/labels/print', req)
}

export async function listPricingRules(): Promise<PricingRuleRow[]> {
  return http('/pricing/rules')
}

export async function bulkUpdatePricingRules(
  rules: {
    id: string
    calc_method: string
    calc_value: string
    min_margin_floor: string | null
  }[],
): Promise<PricingRuleRow[]> {
  return http('/pricing/rules', { rules })
}

// --- Promotional pricing -----------------------------------------------------

export async function listPromotions(includeInactive = true): Promise<Promotion[]> {
  return http(`/pricing/promotions${includeInactive ? '?include_inactive=true' : ''}`)
}

export async function createPromotion(body: CreatePromotionRequest): Promise<Promotion> {
  return http('/pricing/promotions', body)
}

export async function endPromotion(id: string): Promise<Promotion> {
  return http(`/pricing/promotions/${encodeURIComponent(id)}/end`, {})
}

// --- Price-list matrix -----------------------------------------------------

export async function getPriceMatrix(params: {
  q?: string
  category?: string
  line_code?: string
  manufacturer_code?: string
  page?: number
  page_size?: number
}): Promise<PriceMatrixPage> {
  const q = new URLSearchParams()
  if (params.q) q.set('q', params.q)
  if (params.category) q.set('category', params.category)
  if (params.line_code) q.set('line_code', params.line_code)
  if (params.manufacturer_code) q.set('manufacturer_code', params.manufacturer_code)
  if (params.page !== undefined) q.set('page', String(params.page))
  if (params.page_size !== undefined) q.set('page_size', String(params.page_size))
  const suffix = q.toString() ? `?${q}` : ''
  return http(`/pricing/matrix${suffix}`)
}

export async function updateMatrixProduct(
  productId: string,
  body: { list_price?: string | null; standard_cost?: string | null },
): Promise<PriceMatrixRow> {
  return http(`/pricing/matrix/products/${encodeURIComponent(productId)}`, body)
}

export async function previewBulkMatrixUpdate(
  body: BulkMatrixUpdateRequest,
): Promise<BulkMatrixPreview> {
  return http('/pricing/matrix/bulk-preview', body)
}

export async function applyBulkMatrixUpdate(
  body: BulkMatrixUpdateRequest,
): Promise<BulkMatrixResult> {
  return http('/pricing/matrix/bulk-update', body)
}

// --- CRM -------------------------------------------------------------------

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
  due_at?: string | null
}): Promise<CrmActivity> {
  return http('/crm/activities', body)
}

export async function completeActivity(id: string): Promise<CrmActivity> {
  return http(`/crm/activities/${encodeURIComponent(id)}/complete`, {})
}

export async function snoozeActivity(id: string, snoozedUntil: string): Promise<CrmActivity> {
  return http(`/crm/activities/${encodeURIComponent(id)}/snooze`, {
    snoozed_until: snoozedUntil,
  })
}

export async function deleteActivity(id: string): Promise<{ id: string; deleted: boolean }> {
  return http(`/crm/activities/${encodeURIComponent(id)}/delete`, {})
}

export async function listDueReminders(asOf?: string): Promise<CrmActivity[]> {
  const suffix = asOf ? `?as_of=${encodeURIComponent(asOf)}` : ''
  return http(`/crm/reminders/due${suffix}`)
}

export async function listOverdueReminders(asOf?: string): Promise<CrmActivity[]> {
  const suffix = asOf ? `?as_of=${encodeURIComponent(asOf)}` : ''
  return http(`/crm/reminders/overdue${suffix}`)
}

export async function listAppointments(params?: {
  date?: string
  customer_id?: string
  staff_id?: string
}): Promise<Appointment[]> {
  const q = new URLSearchParams()
  if (params?.date) q.set('date', params.date)
  if (params?.customer_id) q.set('customer_id', params.customer_id)
  if (params?.staff_id) q.set('staff_id', params.staff_id)
  const suffix = q.toString() ? `?${q}` : ''
  return http(`/crm/appointments${suffix}`)
}

export async function createAppointment(body: {
  customer_id?: string | null
  staff_id?: string | null
  title: string
  starts_at: string
  ends_at: string
  notes?: string | null
}): Promise<Appointment> {
  return http('/crm/appointments', body)
}

export async function cancelAppointment(id: string): Promise<Appointment> {
  return http(`/crm/appointments/${encodeURIComponent(id)}/cancel`, {})
}

export async function deleteAppointment(id: string): Promise<{ id: string; deleted: boolean }> {
  return http(`/crm/appointments/${encodeURIComponent(id)}/delete`, {})
}

export async function listSavedViews(): Promise<CrmSavedView[]> {
  return http('/crm/saved-views')
}

export async function createSavedView(body: {
  name: string
  filter_json: unknown
}): Promise<CrmSavedView> {
  return http('/crm/saved-views', body)
}

export async function runSavedView(id: string): Promise<CrmActivity[]> {
  return http(`/crm/saved-views/${encodeURIComponent(id)}/run`)
}

export async function runSavedViewCustomers(id: string): Promise<SavedViewCustomer[]> {
  return http(`/crm/saved-views/${encodeURIComponent(id)}/run-customers`)
}

export async function deleteSavedView(id: string): Promise<{ id: string; deleted: boolean }> {
  return http(`/crm/saved-views/${encodeURIComponent(id)}/delete`, {})
}

export async function getLapsedReport(params: {
  store_id?: string
  as_of?: string
  inactive_days?: number
  include_never?: boolean
}): Promise<LapsedReport> {
  const q = new URLSearchParams()
  if (params.store_id) q.set('store_id', params.store_id)
  if (params.as_of) q.set('as_of', params.as_of)
  if (params.inactive_days !== undefined) q.set('inactive_days', String(params.inactive_days))
  if (params.include_never !== undefined) q.set('include_never', String(params.include_never))
  const suffix = q.toString() ? `?${q}` : ''
  return http(`/crm/reports/lapsed${suffix}`)
}

// --- Deliveries & POD ------------------------------------------------------

export async function createDelivery(body: {
  transaction_id?: string | null
  customer_id?: string | null
  address_json: unknown
  scheduled_date?: string | null
  priority?: number
  vehicle?: string | null
}): Promise<DeliveryView> {
  return http('/deliveries', body)
}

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
  return http(`/deliveries/${encodeURIComponent(id)}`)
}

export async function assignDelivery(
  id: string,
  body: {
    driver_id: string
    vehicle?: string | null
    actor_user_id?: string | null
    note?: string | null
  },
): Promise<DeliveryView> {
  return http(`/deliveries/${encodeURIComponent(id)}/assign`, body)
}

export async function setDeliveryStatus(
  id: string,
  body: { status: string; actor_user_id?: string | null; note?: string | null },
): Promise<DeliveryView> {
  return http(`/deliveries/${encodeURIComponent(id)}/status`, body)
}

export async function getPackingSlip(id: string): Promise<PackingSlipView> {
  return http(`/deliveries/${encodeURIComponent(id)}/packing-slip`)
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
  },
): Promise<DeliveryView> {
  return http(`/deliveries/${encodeURIComponent(id)}/pod`, body)
}

// --- EDI intake, 832 price review & catalog CSV ----------------------------

export async function intakeEdi(body: {
  doc_type: string
  raw_text: string
  vendor_id: string
  related_po_id?: string | null
}): Promise<IntakeResponse> {
  return http('/edi/intake', body)
}

export async function getPriceApplication(id: string): Promise<PriceCatalogApplicationRow> {
  return http(`/edi/price-applications/${encodeURIComponent(id)}`)
}

export async function markPriceApplicationApplied(
  id: string,
  reviewedBy: string,
): Promise<PriceCatalogApplicationRow> {
  return http(`/edi/price-applications/${encodeURIComponent(id)}/mark-applied`, {
    reviewed_by: reviewedBy,
  })
}

export async function importEdiCatalog(
  csvText: string,
  vendorId: string,
): Promise<CatalogImportResponse> {
  return http('/edi/catalog/import', { csv_text: csvText, vendor_id: vendorId })
}

// --- Reports & BI ----------------------------------------------------------

export async function getDailyUsageReport(date?: string): Promise<DailyUsageReport> {
  const suffix = date ? `?date=${encodeURIComponent(date)}` : ''
  return http(`/pos/reports/daily-usage${suffix}`)
}

export async function getLowStockReport(date?: string): Promise<LowStockReport> {
  const suffix = date ? `?date=${encodeURIComponent(date)}` : ''
  return http(`/pos/reports/low-stock${suffix}`)
}

export async function getEcoRemittance(start: string, end: string): Promise<EcoRemittanceReport> {
  const q = new URLSearchParams({ start, end })
  return http(`/bi/eco?${q}`)
}

export async function getSlowStockReport(params: {
  storeId?: string
  asOf?: string
  slowMonths?: number
  deadMonths?: number
}): Promise<SlowStockReport> {
  const q = new URLSearchParams()
  if (params.storeId) q.set('store_id', params.storeId)
  if (params.asOf) q.set('as_of', params.asOf)
  if (params.slowMonths !== undefined) q.set('slow_months', String(params.slowMonths))
  if (params.deadMonths !== undefined) q.set('dead_months', String(params.deadMonths))
  return http(`/bi/slow-stock?${q}`)
}

export async function getSlowStockCsv(params: {
  storeId?: string
  asOf?: string
  slowMonths?: number
  deadMonths?: number
}): Promise<string> {
  const q = new URLSearchParams({ format: 'csv' })
  if (params.storeId) q.set('store_id', params.storeId)
  if (params.asOf) q.set('as_of', params.asOf)
  if (params.slowMonths !== undefined) q.set('slow_months', String(params.slowMonths))
  if (params.deadMonths !== undefined) q.set('dead_months', String(params.deadMonths))
  const res = await fetch(await apiUrl(`/bi/slow-stock?${q}`), {
    headers: { ...authHeaders() },
    credentials: 'include',
  })
  if (!res.ok) {
    if (res.status === 401) {
      clearSession()
      notifyUnauthorized()
      throw new UnauthorizedError()
    }
    const json = await res.json().catch(() => null)
    throw new Error(typeof json?.error === 'string' ? json.error : `HTTP ${res.status}`)
  }
  return res.text()
}

export async function getCreditHoldReport(params: {
  asOf?: string
}): Promise<CreditHoldReport> {
  const q = new URLSearchParams()
  if (params.asOf) q.set('as_of', params.asOf)
  return http(`/bi/credit-hold?${q}`)
}

export async function getCreditHoldCsv(params: { asOf?: string }): Promise<string> {
  const q = new URLSearchParams({ format: 'csv' })
  if (params.asOf) q.set('as_of', params.asOf)
  const res = await fetch(await apiUrl(`/bi/credit-hold?${q}`), {
    headers: { ...authHeaders() },
    credentials: 'include',
  })
  if (!res.ok) {
    if (res.status === 401) {
      clearSession()
      notifyUnauthorized()
      throw new UnauthorizedError()
    }
    const json = await res.json().catch(() => null)
    throw new Error(typeof json?.error === 'string' ? json.error : `HTTP ${res.status}`)
  }
  return res.text()
}

export async function getEcoRemittanceCsv(start: string, end: string): Promise<string> {
  const q = new URLSearchParams({ start, end, format: 'csv' })
  const res = await fetch(await apiUrl(`/bi/eco?${q}`), {
    headers: { ...authHeaders() },
    credentials: 'include',
  })
  if (!res.ok) {
    if (res.status === 401) {
      clearSession()
      notifyUnauthorized()
      throw new UnauthorizedError()
    }
    const json = await res.json().catch(() => null)
    throw new Error(typeof json?.error === 'string' ? json.error : `HTTP ${res.status}`)
  }
  return res.text()
}

export async function runInquiry(params: {
  storeId: string
  start: string
  end: string
  customerId?: string
  productId?: string
  docType?: string
}): Promise<InquiryRow[]> {
  const q = new URLSearchParams({
    store_id: params.storeId,
    start: params.start,
    end: params.end,
  })
  if (params.customerId) q.set('customer_id', params.customerId)
  if (params.productId) q.set('product_id', params.productId)
  if (params.docType) q.set('doc_type', params.docType)
  return http(`/bi/inquiry?${q}`)
}

export async function listEmailOutbox(): Promise<EmailDelivery[]> {
  return http('/bi/email-outbox')
}

export async function sendQueuedMail(): Promise<SendQueuedMailSummary> {
  return http('/bi/email-outbox/send', {})
}

export type AccountingJournal = 'daily-sales' | 'tax' | 'ar-payments' | 'cogs'
export type AccountingExportFormat = 'csv' | 'iif'

export async function getAccountingExport(params: {
  journal: AccountingJournal
  format: AccountingExportFormat
  storeId?: string
  start: string
  end: string
}): Promise<string> {
  const q = new URLSearchParams({
    journal: params.journal,
    format: params.format,
    start: params.start,
    end: params.end,
  })
  if (params.storeId) q.set('store_id', params.storeId)
  const res = await fetch(await apiUrl(`/bi/accounting-export?${q}`), {
    headers: { ...authHeaders() },
    credentials: 'include',
  })
  if (!res.ok) {
    if (res.status === 401) {
      clearSession()
      notifyUnauthorized()
      throw new UnauthorizedError()
    }
    const json = await res.json().catch(() => null)
    throw new Error(typeof json?.error === 'string' ? json.error : `HTTP ${res.status}`)
  }
  return res.text()
}

// --- Scheduling+ -----------------------------------------------------------

export async function listShiftTemplates(): Promise<ShiftTemplate[]> {
  return http('/scheduling/templates')
}

export async function createShiftTemplate(body: {
  name: string
  weekday: number
  starts_at: string
  ends_at: string
  role?: string | null
  staff_id?: string | null
  required_count: number
}): Promise<ShiftTemplate> {
  return http('/scheduling/templates', body)
}

export async function listStaffShifts(date: string): Promise<StaffShift[]> {
  return http(`/scheduling/shifts?date=${encodeURIComponent(date)}`)
}

export async function createStaffShift(body: {
  staff_id: string
  shift_date: string
  starts_at: string
  ends_at: string
  template_id?: string | null
  notes?: string | null
}): Promise<StaffShift> {
  return http('/scheduling/shifts', body)
}

export async function setShiftStatus(id: string, status: string): Promise<StaffShift> {
  return http(`/scheduling/shifts/${encodeURIComponent(id)}/status`, { status })
}

export async function clockIn(staffId: string): Promise<TimeclockEntry> {
  return http('/scheduling/timeclock/clock-in', { staff_id: staffId })
}

export async function clockOut(staffId: string): Promise<TimeclockEntry> {
  return http('/scheduling/timeclock/clock-out', { staff_id: staffId })
}

export async function listTimeclock(date: string): Promise<TimeclockEntry[]> {
  return http(`/scheduling/timeclock?date=${encodeURIComponent(date)}`)
}

export async function getLaborForecast(params: {
  from: string
  days?: number
  salesPerLaborHour?: string
}): Promise<ForecastReport> {
  const q = new URLSearchParams({ from: params.from })
  if (params.days !== undefined) q.set('days', String(params.days))
  if (params.salesPerLaborHour) q.set('sales_per_labor_hour', params.salesPerLaborHour)
  return http(`/scheduling/forecast?${q}`)
}

export async function getLaborCoverage(date: string): Promise<CoverageCheck> {
  return http(`/scheduling/coverage?date=${encodeURIComponent(date)}`)
}

// --- Sync dead-letters & Edge Admin ----------------------------------------

export async function listSyncDeadLetters(limit = 100): Promise<DeadLetterEntry[]> {
  return http(`/pos/sync/dead-letters?limit=${encodeURIComponent(String(limit))}`)
}

export async function requeueSyncDeadLetter(id: string): Promise<DeadLetterActionResponse> {
  return http(`/pos/sync/dead-letters/${encodeURIComponent(id)}/requeue`, {})
}

export async function dismissSyncDeadLetter(
  id: string,
  reason: string,
): Promise<DeadLetterActionResponse> {
  return http(`/pos/sync/dead-letters/${encodeURIComponent(id)}/dismiss`, { reason })
}

// --- HQ sync conflicts (post-v1.3.0, roadmap item 4) ------------------------
// Proxied through the edge to the remote HQ (`GET/POST
// /api/v1/sync/conflicts`); with no remote HQ configured the edge
// answers 503 and the caller sees "no remote HQ configured".
export async function listHqSyncConflicts(
  includeResolved = false,
): Promise<HqSyncConflict[]> {
  return http(`/pos/sync/conflicts?include_resolved=${includeResolved ? 'true' : 'false'}`)
}

export async function resolveHqSyncConflict(
  id: string,
  resolutionNote: string,
): Promise<DeadLetterActionResponse> {
  return http(`/pos/sync/conflicts/${encodeURIComponent(id)}/resolve`, {
    resolution_note: resolutionNote,
  })
}

export async function getStoreSettings(): Promise<StoreSettingsResponse> {
  return http('/admin/store')
}

export async function updateStoreSettings(
  body: UpdateStoreSettingsRequest,
): Promise<StoreSettingsResponse> {
  return http('/admin/store', body)
}

// --- Hardware & terminal settings (post-v1.3.0 roadmap item 1) ------------
// GET /admin/hardware (Manager / Admin) + POST /admin/hardware (Admin
// only). Saving re-applies the settings to the running edge
// immediately — no restart, no env var edit. The Stripe secret key
// stays env-only on the server and is never sent here.
export async function getHardwareSettings(): Promise<HardwareSettingsResponse> {
  return http('/admin/hardware')
}

export async function updateHardwareSettings(
  body: UpdateHardwareSettingsRequest,
): Promise<HardwareSettingsResponse> {
  return http('/admin/hardware', body)
}

export async function listAdminUsers(): Promise<AdminUserSummary[]> {
  return http('/admin/users')
}

export async function createAdminUser(
  body: CreateAdminUserRequest,
): Promise<AdminUserSummary> {
  return http('/admin/users', body)
}

export async function updateAdminUser(
  id: string,
  body: UpdateAdminUserRequest,
): Promise<AdminUserSummary> {
  return http(`/admin/users/${encodeURIComponent(id)}`, body)
}

export async function revokeAdminUserSessions(
  id: string,
): Promise<RevokeUserSessionsResponse> {
  return http(`/admin/users/${encodeURIComponent(id)}/revoke-sessions`, {})
}

export async function listAdminServiceTokens(
  storeId?: string,
): Promise<ServiceTokenSummary[]> {
  const q = storeId ? `?store_id=${encodeURIComponent(storeId)}` : ''
  return http(`/admin/service-tokens${q}`)
}

export async function createAdminServiceToken(body: {
  store_id?: string
  label: string
  ttl_days?: number | null
}): Promise<CreateServiceTokenResponse> {
  return http('/admin/service-tokens', body)
}

export async function revokeAdminServiceToken(
  id: string,
): Promise<RevokeServiceTokenResponse> {
  return http(`/admin/service-tokens/${encodeURIComponent(id)}/revoke`, {})
}

// --- Local SQLite backups (post-v1.2.9, roadmap item 5) ---------------------
// Admin-only (`Permission::SystemAdmin`). A backup is a verified
// copy of the edge SQLite file under `<db dir>/backups/`; a
// restore is STAGED and applies on the next edge restart — the
// live database is never swapped under the running pool.

export interface BackupInfo {
  file_name: string
  size_bytes: number
  created_at: string
  sha256?: string | null
  backups_dir: string
}

export interface PendingRestore {
  backup_name: string
  staged_at: string
  restart_required: boolean
}

// Off-machine backup replication status (post-v1.3.0, roadmap
// item 4) — persisted as `replica-status.json` in the local
// backups directory and embedded in `GET /admin/backups`.
export interface ReplicaTargetOutcome {
  target: string
  ok: boolean
  error?: string | null
}

export interface ReplicaStatus {
  last_attempt_at: string
  last_success_at?: string | null
  file_name?: string | null
  sha256?: string | null
  targets: ReplicaTargetOutcome[]
}

export interface ReplicaReport {
  file_name: string
  sha256: string
  targets: ReplicaTargetOutcome[]
  replicated_any: boolean
}

export interface BackupListResponse {
  backups: BackupInfo[]
  backups_dir: string
  pending_restore: PendingRestore | null
  replication?: ReplicaStatus | null
}

export async function listBackups(): Promise<BackupListResponse> {
  return http('/admin/backups')
}

export async function createBackup(): Promise<BackupInfo> {
  return http('/admin/backups', {})
}

export async function restoreBackup(fileName: string): Promise<PendingRestore> {
  return http(`/admin/backups/${encodeURIComponent(fileName)}/restore`, {})
}

export async function replicateBackup(fileName: string): Promise<ReplicaReport> {
  return http(`/admin/backups/${encodeURIComponent(fileName)}/replicate`, {})
}

// --- Store hardware diagnostics -------------------------------------------
// POST /pos/hardware/diagnostics: ESC/POS printer + drawer, barcode
// scanner (samples resolved against the real product_barcodes table),
// ZPL shelf-tag, and payment-provider readiness. Per-check pass/fail;
// the checks that need a physical step say so and fail without real
// hardware attached, by design.
export interface HardwareCheckView {
  name: string
  passed: boolean
  detail: string
}

export interface HardwareDiagnosticsReport {
  printer: HardwareCheckView[]
  scanner: HardwareCheckView[]
  labels: HardwareCheckView[]
  terminal: HardwareCheckView
  summary: string
}

export async function runHardwareDiagnostics(scannerSamples: string[]): Promise<HardwareDiagnosticsReport> {
  return http<HardwareDiagnosticsReport>('/pos/hardware/diagnostics', { scanner_samples: scannerSamples })
}
