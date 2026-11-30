// Admin — Store & tax jurisdiction settings, Staff & users CRUD (with
// password/PIN/badge rotation and session revocation), and dfs_ store
// service token management. Uses existing pos-desktop CSS tokens so all
// themes (mono, dark, expanse, lcars, tos, custom) stay consistent.

import { useCallback, useEffect, useState } from 'react'
import { listStores, type Store } from '../api'
import {
  createAdminServiceToken,
  createAdminUser,
  createBackup,
  getHardwareSettings,
  getStoreSettings,
  listAdminServiceTokens,
  listAdminUsers,
  listBackups,
  replicateBackup,
  restoreBackup,
  revokeAdminServiceToken,
  revokeAdminUserSessions,
  runHardwareDiagnostics,
  updateAdminUser,
  updateHardwareSettings,
  updateStoreSettings,
} from '../backofficeApi'
import type {
  AdminUserSummary,
  CreateServiceTokenResponse,
  HardwareSettingsResponse,
  ServiceTokenSummary,
  StoreProfile,
  StoreSettingsResponse,
} from '../backofficeTypes'
import type {
  BackupInfo,
  HardwareDiagnosticsReport,
  PendingRestore,
  ReplicaStatus,
} from '../backofficeApi'

type AdminTab = 'store' | 'hardware' | 'users' | 'tokens' | 'backups'

const ROLES = [
  'Cashier',
  'SalesAssociate',
  'Warehouse',
  'Driver',
  'Manager',
  'Admin',
  'PortalContractor',
] as const

const COMMON_TIMEZONES = [
  'America/Vancouver',
  'America/Edmonton',
  'America/Winnipeg',
  'America/Toronto',
  'America/Halifax',
  'America/Los_Angeles',
  'America/Denver',
  'America/Chicago',
  'America/New_York',
  'UTC',
]

function fmtRatePct(decimalStr: string): string {
  const n = Number(decimalStr)
  if (!Number.isFinite(n)) return decimalStr
  return `${(n * 100).toFixed(3).replace(/\.?0+$/, '')}%`
}

function fmtTime(iso: string | null): string {
  if (!iso) return '—'
  const d = new Date(iso)
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString()
}

function fmtSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
}

export default function AdminScreen({
  currentUserId,
  userRole,
  storeId,
  onStoreUpdated,
  onToast,
}: {
  currentUserId: string
  userRole: string
  storeId: string | null
  onStoreUpdated: (store: StoreProfile) => void
  onToast: (msg: string) => void
}) {
  const isAdmin = userRole === 'Admin'
  const canReadStore = isAdmin || userRole === 'Manager'

  const [tab, setTab] = useState<AdminTab>('store')
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  // --- Store & tax tab ---
  const [storeResp, setStoreResp] = useState<StoreSettingsResponse | null>(null)
  const [storeCode, setStoreCode] = useState('')
  const [storeName, setStoreName] = useState('')
  const [countryCode, setCountryCode] = useState('')
  const [regionCode, setRegionCode] = useState('')
  const [postalCode, setPostalCode] = useState('')
  const [currency, setCurrency] = useState('USD')
  const [timezone, setTimezone] = useState('UTC')
  const [isWarehouse, setIsWarehouse] = useState(false)

  // --- Staff & users tab ---
  const [users, setUsers] = useState<AdminUserSummary[]>([])
  const [selectedUserId, setSelectedUserId] = useState<string | null>(null)
  const [creatingUser, setCreatingUser] = useState(false)
  // New user form
  const [newEmail, setNewEmail] = useState('')
  const [newName, setNewName] = useState('')
  const [newRole, setNewRole] = useState<string>('Cashier')
  const [newPassword, setNewPassword] = useState('')
  const [newPin, setNewPin] = useState('')
  const [newBadge, setNewBadge] = useState('')
  const [newPortalCustomerId, setNewPortalCustomerId] = useState('')
  // Edit selected user form
  const [editName, setEditName] = useState('')
  const [editRole, setEditRole] = useState<string>('Cashier')
  const [editActive, setEditActive] = useState(true)
  const [editPassword, setEditPassword] = useState('')
  const [editPin, setEditPin] = useState('')
  const [editClearPin, setEditClearPin] = useState(false)
  const [editBadge, setEditBadge] = useState('')
  const [editClearBadge, setEditClearBadge] = useState(false)
  const [editPortalCustomerId, setEditPortalCustomerId] = useState('')

  // --- Service tokens tab ---
  const [stores, setStores] = useState<Store[]>([])
  const [tokens, setTokens] = useState<ServiceTokenSummary[]>([])
  const [tokenLabel, setTokenLabel] = useState('')
  const [tokenStoreId, setTokenStoreId] = useState(storeId ?? '')
  const [tokenTtlDays, setTokenTtlDays] = useState('')
  const [mintedToken, setMintedToken] = useState<CreateServiceTokenResponse | null>(null)

  // --- Backups tab ---
  const [backups, setBackups] = useState<BackupInfo[]>([])
  const [backupsDir, setBackupsDir] = useState('')
  // Off-machine replication status (post-v1.3.0, roadmap item 4).
  const [replication, setReplication] = useState<ReplicaStatus | null>(null)
  // Store hardware diagnostics (POST /pos/hardware/diagnostics).
  const [hwReport, setHwReport] = useState<HardwareDiagnosticsReport | null>(null)
  const [hwRunning, setHwRunning] = useState(false)
  const [scannerSamples, setScannerSamples] = useState('')
  const [pendingRestore, setPendingRestore] = useState<PendingRestore | null>(null)

  // Hardware & terminal settings (GET/POST /admin/hardware).
  const [hwSettingsResp, setHwSettingsResp] = useState<HardwareSettingsResponse | null>(null)
  const [receiptHost, setReceiptHost] = useState('')
  const [receiptPort, setReceiptPort] = useState('')
  const [zplHost, setZplHost] = useState('')
  const [zplPort, setZplPort] = useState('')
  const [terminalProvider, setTerminalProvider] = useState('')
  const [terminalReaderId, setTerminalReaderId] = useState('')
  const [terminalLocationId, setTerminalLocationId] = useState('')

  const populateStoreForm = useCallback((resp: StoreSettingsResponse) => {
    setStoreResp(resp)
    setStoreCode(resp.store.code)
    setStoreName(resp.store.name)
    setCountryCode(resp.store.country_code)
    setRegionCode(resp.store.region_code)
    setPostalCode(resp.store.postal_code)
    setCurrency(resp.store.currency)
    setTimezone(resp.store.timezone)
    setIsWarehouse(resp.store.is_warehouse)
  }, [])

  const populateHardwareForm = useCallback((resp: HardwareSettingsResponse) => {
    setHwSettingsResp(resp)
    setReceiptHost(resp.settings.receipt_printer_host ?? '')
    setReceiptPort(
      resp.settings.receipt_printer_port === null
        ? ''
        : String(resp.settings.receipt_printer_port),
    )
    setZplHost(resp.settings.zpl_printer_host ?? '')
    setZplPort(
      resp.settings.zpl_printer_port === null ? '' : String(resp.settings.zpl_printer_port),
    )
    setTerminalProvider(resp.settings.terminal_provider ?? '')
    setTerminalReaderId(resp.settings.terminal_reader_id ?? '')
    setTerminalLocationId(resp.settings.terminal_location_id ?? '')
  }, [])

  const populateEditUser = useCallback((u: AdminUserSummary | null) => {
    if (!u) return
    setEditName(u.display_name)
    setEditRole(u.role)
    setEditActive(u.active)
    setEditPassword('')
    setEditPin('')
    setEditClearPin(false)
    setEditBadge('')
    setEditClearBadge(false)
    setEditPortalCustomerId(u.portal_customer_id ?? '')
  }, [])

  const loadStore = useCallback(async () => {
    if (!canReadStore) return
    setLoading(true)
    setError(null)
    try {
      const resp = await getStoreSettings()
      populateStoreForm(resp)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [canReadStore, populateStoreForm])

  const loadHardware = useCallback(async () => {
    if (!canReadStore) return
    setLoading(true)
    setError(null)
    try {
      const resp = await getHardwareSettings()
      populateHardwareForm(resp)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [canReadStore, populateHardwareForm])

  const loadUsers = useCallback(async () => {
    if (!isAdmin) return
    setLoading(true)
    setError(null)
    try {
      const list = await listAdminUsers()
      setUsers(list)
      setSelectedUserId((prev) => {
        const nextId = prev && list.some((u) => u.id === prev) ? prev : (list[0]?.id ?? null)
        const target = list.find((u) => u.id === nextId) ?? null
        populateEditUser(target)
        return nextId
      })
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [isAdmin, populateEditUser])

  const loadTokens = useCallback(async () => {
    if (!isAdmin) return
    setLoading(true)
    setError(null)
    try {
      const [toks, orgStores] = await Promise.all([
        listAdminServiceTokens(),
        listStores().catch(() => [] as Store[]),
      ])
      setTokens(toks)
      setStores(orgStores)
      setTokenStoreId((prev) => prev || storeId || orgStores[0]?.id || '')
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [isAdmin, storeId])

  const loadBackups = useCallback(async () => {
    if (!isAdmin) return
    setLoading(true)
    setError(null)
    try {
      const resp = await listBackups()
      setBackups(resp.backups)
      setBackupsDir(resp.backups_dir)
      setPendingRestore(resp.pending_restore)
      setReplication(resp.replication ?? null)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [isAdmin])

  useEffect(() => {
    if (tab === 'store') void loadStore()
    else if (tab === 'hardware') void loadHardware()
    else if (tab === 'users') void loadUsers()
    else if (tab === 'tokens') void loadTokens()
    else void loadBackups()
  }, [tab, loadStore, loadHardware, loadUsers, loadTokens, loadBackups])

  async function doBackupNow() {
    setSaving(true)
    setError(null)
    try {
      const info = await createBackup()
      onToast(`Backup created: ${info.file_name} (${fmtSize(info.size_bytes)}).`)
      await loadBackups()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  async function doReplicateNow() {
    const latest = backups[0]
    if (!latest) return
    setSaving(true)
    setError(null)
    try {
      const report = await replicateBackup(latest.file_name)
      const ok = report.targets.filter((t) => t.ok).length
      onToast(
        report.replicated_any
          ? `Replicated ${report.file_name} to ${ok}/${report.targets.length} target(s).`
          : `Replication failed on all ${report.targets.length} target(s) — see status below.`,
      )
      await loadBackups()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  async function doRestore(fileName: string) {
    if (
      !window.confirm(
        `Restore ${fileName}? The backup is validated first, then staged — ` +
          `the live database is NOT replaced until the edge restarts. ` +
          `The current database is kept as a .pre-restore backup.`,
      )
    ) {
      return
    }
    setSaving(true)
    setError(null)
    try {
      const staged = await restoreBackup(fileName)
      setPendingRestore(staged)
      onToast(
        `Restore staged: ${staged.backup_name}. Restart the edge to apply it.`,
      )
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  async function doRunHardwareDiagnostics() {
    setHwRunning(true)
    setError(null)
    try {
      const samples = scannerSamples
        .split('\n')
        .map((s) => s.trim())
        .filter((s) => s.length > 0)
      const report = await runHardwareDiagnostics(samples)
      setHwReport(report)
      onToast(report.summary)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setHwRunning(false)
    }
  }

  async function saveStore(e: React.FormEvent) {
    e.preventDefault()
    if (!isAdmin) return
    setSaving(true)
    setError(null)
    try {
      const resp = await updateStoreSettings({
        code: storeCode,
        name: storeName,
        country_code: countryCode,
        region_code: regionCode,
        postal_code: postalCode,
        currency,
        timezone,
        is_warehouse: isWarehouse,
      })
      populateStoreForm(resp)
      onStoreUpdated(resp.store)
      onToast(`Store settings saved (${resp.store.name}).`)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  async function saveHardware(e: React.FormEvent) {
    e.preventDefault()
    if (!isAdmin) return
    setSaving(true)
    setError(null)
    try {
      // Blank means "unset — env var / default governs"; the server
      // validates host/port pairs and the provider name.
      const resp = await updateHardwareSettings({
        receipt_printer_host: receiptHost.trim() || null,
        receipt_printer_port: receiptPort.trim() === '' ? null : Number(receiptPort),
        zpl_printer_host: zplHost.trim() || null,
        zpl_printer_port: zplPort.trim() === '' ? null : Number(zplPort),
        terminal_provider: terminalProvider || null,
        terminal_reader_id: terminalReaderId.trim() || null,
        terminal_location_id: terminalLocationId.trim() || null,
      })
      populateHardwareForm(resp)
      // Saving re-applies immediately on the server (provider +
      // printers swapped in place, no restart); surface the
      // outcome — including a Mock fallback — in the toast.
      onToast(
        resp.applied
          ? `Hardware settings saved. ${resp.applied.note}`
          : 'Hardware settings saved.',
      )
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  async function doCreateUser(e: React.FormEvent) {
    e.preventDefault()
    setSaving(true)
    setError(null)
    try {
      const created = await createAdminUser({
        email: newEmail.trim(),
        display_name: newName.trim() || undefined,
        role: newRole,
        password: newPassword || undefined,
        pin: newPin.trim() || undefined,
        badge_token: newBadge.trim() || undefined,
        portal_customer_id:
          newRole === 'PortalContractor' ? newPortalCustomerId.trim() || null : null,
      })
      setNewEmail('')
      setNewName('')
      setNewRole('Cashier')
      setNewPassword('')
      setNewPin('')
      setNewBadge('')
      setNewPortalCustomerId('')
      setCreatingUser(false)
      onToast(`Created ${created.role} account for ${created.email}.`)
      const list = await listAdminUsers()
      setUsers(list)
      setSelectedUserId(created.id)
      populateEditUser(created)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  async function doUpdateUser(e: React.FormEvent) {
    e.preventDefault()
    if (!selectedUserId) return
    setSaving(true)
    setError(null)
    try {
      const updated = await updateAdminUser(selectedUserId, {
        display_name: editName.trim(),
        role: editRole,
        active: editActive,
        password: editPassword || undefined,
        pin: editClearPin ? undefined : editPin.trim() || undefined,
        clear_pin: editClearPin,
        badge_token: editClearBadge ? undefined : editBadge.trim() || undefined,
        clear_badge: editClearBadge,
        portal_customer_id:
          editRole === 'PortalContractor' ? editPortalCustomerId.trim() || null : null,
      })
      onToast(`Updated ${updated.email}.`)
      const list = await listAdminUsers()
      setUsers(list)
      populateEditUser(updated)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  async function doRevokeSessions(u: AdminUserSummary) {
    setSaving(true)
    setError(null)
    try {
      const res = await revokeAdminUserSessions(u.id)
      onToast(`Revoked ${res.revoked_count} active session(s) for ${u.email}.`)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  async function doCreateToken(e: React.FormEvent) {
    e.preventDefault()
    if (!tokenLabel.trim()) {
      setError('Enter a descriptive label for the service token.')
      return
    }
    const parsedTtl = tokenTtlDays.trim() ? Number(tokenTtlDays.trim()) : null
    if (parsedTtl !== null && (!Number.isInteger(parsedTtl) || parsedTtl <= 0)) {
      setError('TTL days must be a positive whole number (or leave blank for non-expiring).')
      return
    }
    setSaving(true)
    setError(null)
    try {
      const created = await createAdminServiceToken({
        store_id: tokenStoreId || undefined,
        label: tokenLabel.trim(),
        ttl_days: parsedTtl,
      })
      setMintedToken(created)
      setTokenLabel('')
      setTokenTtlDays('')
      onToast(`Issued service token "${created.label}". Copy it now — it will not be shown again.`)
      await loadTokens()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  async function doRevokeToken(tok: ServiceTokenSummary) {
    setSaving(true)
    setError(null)
    try {
      await revokeAdminServiceToken(tok.id)
      onToast(`Revoked service token "${tok.label}".`)
      await loadTokens()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  async function copyText(text: string, label: string) {
    try {
      await navigator.clipboard.writeText(text)
      onToast(`${label} copied to clipboard.`)
    } catch {
      onToast('Clipboard unavailable — select and copy the token manually.')
    }
  }

  const selectedUser = users.find((u) => u.id === selectedUserId) ?? null
  const isEditingSelf = selectedUser?.id === currentUserId

  return (
    <section className="screen" aria-label="Administration">
      <div className="screen-head">
        <h2>Administration</h2>
        <div className="screen-tabs" role="tablist">
          {(
            [
              ['store', 'Store & tax'],
              ['hardware', 'Hardware & terminal'],
              ['users', 'Staff & users'],
              ['tokens', 'Service tokens'],
              ['backups', 'Backups'],
            ] as [AdminTab, string][]
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={tab === id}
              className={tab === id ? 'active' : ''}
              onClick={() => {
                setError(null)
                setTab(id)
              }}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>
            ✕
          </button>
        </div>
      )}

      {tab === 'store' && (
        !canReadStore ? (
          <div className="screen-panel">
            <h3>Store &amp; tax settings</h3>
            <p className="screen-note">
              Signed in as <strong>{userRole}</strong>. Viewing store configuration requires a{' '}
              <strong>Manager</strong> or <strong>Admin</strong> role.
            </p>
          </div>
        ) : (
          <div className="screen-split">
            <form className="screen-panel" onSubmit={(e) => void saveStore(e)}>
              <h3>Store profile</h3>
              {!isAdmin && (
                <p className="screen-meta">
                  Read-only view (signed in as <strong>{userRole}</strong>; editing requires <strong>Admin</strong>).
                </p>
              )}
              <div className="screen-form-row">
                <label>
                  Store name
                  <input
                    className="screen-input"
                    value={storeName}
                    disabled={!isAdmin || saving}
                    onChange={(e) => setStoreName(e.target.value)}
                    required
                  />
                </label>
                <label>
                  Store code
                  <input
                    className="screen-input mono"
                    value={storeCode}
                    disabled={!isAdmin || saving}
                    onChange={(e) => setStoreCode(e.target.value)}
                    required
                  />
                </label>
              </div>
              <div className="screen-form-row">
                <label>
                  Country code
                  <select
                    className="screen-input"
                    value={countryCode}
                    disabled={!isAdmin || saving}
                    onChange={(e) => setCountryCode(e.target.value)}
                  >
                    <option value="">Not configured (0% tax)</option>
                    <option value="US">US — United States</option>
                    <option value="CA">CA — Canada</option>
                  </select>
                </label>
                <label>
                  Region / State / Province
                  <input
                    className="screen-input mono"
                    value={regionCode}
                    disabled={!isAdmin || saving}
                    placeholder="e.g. BC, ON, CA, TX, WA"
                    onChange={(e) => setRegionCode(e.target.value.toUpperCase())}
                  />
                </label>
                <label>
                  Postal / ZIP
                  <input
                    className="screen-input mono"
                    value={postalCode}
                    disabled={!isAdmin || saving}
                    placeholder="e.g. V6B 1A1 or 94107"
                    onChange={(e) => setPostalCode(e.target.value)}
                  />
                </label>
              </div>
              <div className="screen-form-row">
                <label>
                  Currency
                  <select
                    className="screen-input"
                    value={currency}
                    disabled={!isAdmin || saving}
                    onChange={(e) => setCurrency(e.target.value)}
                  >
                    <option value="USD">USD</option>
                    <option value="CAD">CAD</option>
                  </select>
                </label>
                <label>
                  Timezone
                  <input
                    className="screen-input"
                    list="df-timezones"
                    value={timezone}
                    disabled={!isAdmin || saving}
                    onChange={(e) => setTimezone(e.target.value)}
                    required
                  />
                  <datalist id="df-timezones">
                    {COMMON_TIMEZONES.map((tz) => (
                      <option key={tz} value={tz} />
                    ))}
                  </datalist>
                </label>
              </div>
              <div className="screen-form-row">
                <label style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <input
                    type="checkbox"
                    checked={isWarehouse}
                    disabled={!isAdmin || saving}
                    onChange={(e) => setIsWarehouse(e.target.checked)}
                  />
                  <span>Acts as distribution warehouse</span>
                </label>
              </div>
              {isAdmin && (
                <div className="screen-actions">
                  <button type="submit" className="screen-btn screen-btn-primary" disabled={saving || loading}>
                    {saving ? 'Saving…' : 'Save store settings'}
                  </button>
                  <button type="button" className="screen-btn" disabled={loading} onClick={() => void loadStore()}>
                    Reload
                  </button>
                </div>
              )}
            </form>

            <div className="screen-panel">
              <h3>Active tax &amp; PaintCare / eco-fee rules</h3>
              {storeResp?.active_tax_preset ? (
                <>
                  <dl className="screen-facts">
                    <div>
                      <dt>Jurisdiction</dt>
                      <dd className="mono">
                        {storeResp.active_tax_preset.country_code}-{storeResp.active_tax_preset.region_code}
                      </dd>
                    </div>
                    <div>
                      <dt>Combined rate</dt>
                      <dd className="mono">{fmtRatePct(storeResp.active_tax_preset.total_rate)}</dd>
                    </div>
                    <div>
                      <dt>Eco-fee rules</dt>
                      <dd className="mono">{storeResp.active_eco_fee_rule_count}</dd>
                    </div>
                  </dl>
                  {storeResp.active_tax_preset.components.length > 0 ? (
                    <table className="screen-table">
                      <thead>
                        <tr>
                          <th>Component</th>
                          <th className="num">Rate</th>
                        </tr>
                      </thead>
                      <tbody>
                        {storeResp.active_tax_preset.components.map((c) => (
                          <tr key={c.kind}>
                            <td className="mono">{c.kind}</td>
                            <td className="num">{fmtRatePct(c.rate)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  ) : (
                    <p className="screen-note">0% statewide sales tax jurisdiction.</p>
                  )}
                </>
              ) : (
                <p className="screen-empty">
                  No built-in tax preset matches{' '}
                  <span className="mono">
                    {countryCode || '—'}-{regionCode || '—'}
                  </span>
                  . Register sales calculate 0% tax until a supported jurisdiction is selected.
                </p>
              )}

              <div className="screen-sub">
                <h4>Shipped US / CA presets</h4>
                <p className="screen-note" style={{ marginBottom: 6 }}>
                  Click a preset to fill country, region, and currency (remember to click Save). Preset rates
                  are development defaults — verify against statutory schedules before live production.
                </p>
                <table className="screen-table screen-table-clickable">
                  <thead>
                    <tr>
                      <th>Jurisdiction</th>
                      <th className="num">Tax rate</th>
                      <th className="num">Eco rules</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(storeResp?.available_presets ?? []).map((p) => {
                      const active =
                        p.country_code === countryCode && p.region_code === regionCode
                      return (
                        <tr
                          key={`${p.country_code}-${p.region_code}`}
                          className={active ? 'selected' : ''}
                          onClick={() => {
                            if (!isAdmin) return
                            setCountryCode(p.country_code)
                            setRegionCode(p.region_code)
                            setCurrency(p.country_code === 'CA' ? 'CAD' : 'USD')
                          }}
                        >
                          <td className="mono">
                            {p.country_code}-{p.region_code}
                          </td>
                          <td className="num">{fmtRatePct(p.total_rate)}</td>
                          <td className="num">{p.eco_fee_rule_count}</td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        )
      )}

      {tab === 'hardware' && (
        !canReadStore ? (
          <div className="screen-panel">
            <h3>Hardware &amp; terminal settings</h3>
            <p className="screen-note">
              Signed in as <strong>{userRole}</strong>. Viewing hardware configuration requires a{' '}
              <strong>Manager</strong> or <strong>Admin</strong> role.
            </p>
          </div>
        ) : (
          <div className="screen-split">
            <form className="screen-panel" onSubmit={(e) => void saveHardware(e)}>
              <h3>Hardware &amp; terminal</h3>
              {!isAdmin && (
                <p className="screen-meta">
                  Read-only view (signed in as <strong>{userRole}</strong>; editing requires <strong>Admin</strong>).
                </p>
              )}
              <p className="screen-note" style={{ marginBottom: 8 }}>
                Printer and terminal targets for this counter PC. Blank means &ldquo;unset&rdquo; —
                the server environment variable (or the mock default) still applies. Saving
                re-applies immediately: the terminal provider and printers are swapped in place,
                no restart needed. The Stripe secret key is never stored here — it stays in the
                server environment (<span className="mono">DF_STRIPE_SECRET_KEY</span>).
              </p>
              <div className="screen-form-row">
                <label>
                  Receipt printer host
                  <input
                    className="screen-input mono"
                    value={receiptHost}
                    disabled={!isAdmin || saving}
                    placeholder="192.168.1.50"
                    onChange={(e) => setReceiptHost(e.target.value)}
                  />
                </label>
                <label>
                  Receipt printer port
                  <input
                    className="screen-input mono"
                    value={receiptPort}
                    disabled={!isAdmin || saving}
                    placeholder="9100"
                    inputMode="numeric"
                    onChange={(e) => setReceiptPort(e.target.value.replace(/[^0-9]/g, ''))}
                  />
                </label>
              </div>
              <div className="screen-form-row">
                <label>
                  ZPL label printer host
                  <input
                    className="screen-input mono"
                    value={zplHost}
                    disabled={!isAdmin || saving}
                    placeholder="192.168.1.51"
                    onChange={(e) => setZplHost(e.target.value)}
                  />
                </label>
                <label>
                  ZPL label printer port
                  <input
                    className="screen-input mono"
                    value={zplPort}
                    disabled={!isAdmin || saving}
                    placeholder="9100"
                    inputMode="numeric"
                    onChange={(e) => setZplPort(e.target.value.replace(/[^0-9]/g, ''))}
                  />
                </label>
              </div>
              <p className="screen-note" style={{ marginBottom: 8 }}>
                Network printers only (TCP, usually port 9100). The ZPL printer is a separate
                device from the receipt printer — ZPL is never sent to the receipt printer.
                A host without its port (or vice versa) will not save.
              </p>
              <div className="screen-form-row">
                <label>
                  Terminal provider
                  <select
                    className="screen-input"
                    value={terminalProvider}
                    disabled={!isAdmin || saving}
                    onChange={(e) => setTerminalProvider(e.target.value)}
                  >
                    <option value="">Unset (use environment / mock default)</option>
                    <option value="mock">Mock (no live terminal)</option>
                    <option value="standalone">Standalone terminal</option>
                    <option value="stripe_terminal">Stripe Terminal</option>
                    <option value="moneris">Moneris (not implemented — stub)</option>
                  </select>
                </label>
              </div>
              <div className="screen-form-row">
                <label>
                  Terminal reader ID
                  <input
                    className="screen-input mono"
                    value={terminalReaderId}
                    disabled={!isAdmin || saving}
                    placeholder="tmr_…"
                    onChange={(e) => setTerminalReaderId(e.target.value)}
                  />
                </label>
                <label>
                  Terminal location ID
                  <input
                    className="screen-input mono"
                    value={terminalLocationId}
                    disabled={!isAdmin || saving}
                    placeholder="tml_…"
                    onChange={(e) => setTerminalLocationId(e.target.value)}
                  />
                </label>
              </div>
              <p className="screen-note" style={{ marginBottom: 8 }}>
                Reader and location IDs are the paired Stripe Terminal reader and its location.
                With Stripe Terminal selected but no secret key in the server environment, the
                edge falls back to the mock provider and says so — card tenders then approve
                locally and no live terminal is in use.
              </p>
              {isAdmin && (
                <div className="screen-form-row">
                  <button type="submit" className="screen-btn screen-btn-primary" disabled={saving}>
                    {saving ? 'Saving…' : 'Save hardware settings'}
                  </button>
                </div>
              )}
            </form>

            <div className="screen-panel">
              <h3>Currently in effect</h3>
              {loading ? (
                <p className="screen-meta">Loading…</p>
              ) : hwSettingsResp ? (
                <>
                  <p className="screen-meta">
                    Terminal provider: <strong>{hwSettingsResp.effective_terminal_provider}</strong>{' '}
                    (from {hwSettingsResp.terminal_provider_source})
                  </p>
                  <p className="screen-meta">
                    Reader: <strong>{hwSettingsResp.effective_terminal_reader_id ?? '—'}</strong>{' '}
                    (from {hwSettingsResp.terminal_reader_source})
                  </p>
                  <p className="screen-meta">
                    Location: <strong>{hwSettingsResp.effective_terminal_location_id ?? '—'}</strong>{' '}
                    (from {hwSettingsResp.terminal_location_source})
                  </p>
                  <p className="screen-meta">
                    Stripe secret key in server environment:{' '}
                    <strong>{hwSettingsResp.stripe_secret_configured ? 'yes' : 'no'}</strong>
                  </p>
                  <p className="screen-meta">
                    Receipt printer:{' '}
                    <strong>{hwSettingsResp.applied?.receipt_printer ?? hwSettingsResp.settings.receipt_printer_host ? `${hwSettingsResp.settings.receipt_printer_host}:${hwSettingsResp.settings.receipt_printer_port}` : '—'}</strong>
                  </p>
                  <p className="screen-meta">
                    ZPL printer:{' '}
                    <strong>{hwSettingsResp.applied?.zpl_printer ?? hwSettingsResp.settings.zpl_printer_host ? `${hwSettingsResp.settings.zpl_printer_host}:${hwSettingsResp.settings.zpl_printer_port}` : '—'}</strong>
                  </p>
                  {hwSettingsResp.applied && (
                    <p className="screen-note" style={{ marginTop: 8 }}>
                      Last save: {hwSettingsResp.applied.note}
                    </p>
                  )}
                  <p className="screen-note" style={{ marginTop: 8 }}>
                    After saving, run diagnostics on the Store &amp; tax tab to check the
                    configured printer, scanner samples, ZPL tag, and terminal readiness on
                    this machine. Paper out, drawer open, a printed UPC read, and a live
                    card sale still need the real store hardware.
                  </p>
                </>
              ) : (
                <p className="screen-meta">No hardware settings loaded yet.</p>
              )}
            </div>
          </div>
        )
      )}

      {tab === 'users' && (
        !isAdmin ? (
          <div className="screen-panel">
            <h3>Staff &amp; users</h3>
            <p className="screen-note">
              Signed in as <strong>{userRole}</strong>. Managing staff accounts, PINs, and sessions requires
              the <strong>Admin</strong> role.
            </p>
          </div>
        ) : (
          <div className="screen-split">
            <div className="screen-panel">
              <div className="screen-group-head">
                <span>Org accounts ({users.length})</span>
                <span />
                <button
                  type="button"
                  className="screen-btn screen-btn-primary"
                  onClick={() => {
                    setCreatingUser((v) => !v)
                    setError(null)
                  }}
                >
                  {creatingUser ? 'Cancel new user' : 'New user'}
                </button>
              </div>
              {users.length === 0 ? (
                <p className="screen-empty">No users loaded.</p>
              ) : (
                <table className="screen-table screen-table-clickable">
                  <thead>
                    <tr>
                      <th>Name</th>
                      <th>Role</th>
                      <th>Auth</th>
                      <th>Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {users.map((u) => (
                      <tr
                        key={u.id}
                        className={!creatingUser && u.id === selectedUserId ? 'selected' : ''}
                        onClick={() => {
                          setCreatingUser(false)
                          setSelectedUserId(u.id)
                          populateEditUser(u)
                          setError(null)
                        }}
                      >
                        <td>
                          <div>{u.display_name}</div>
                          <div className="screen-note-inline mono">{u.email}</div>
                        </td>
                        <td className="mono">{u.role}</td>
                        <td className="mono">
                          {[
                            u.has_password ? 'PW' : null,
                            u.has_pin ? 'PIN' : null,
                            u.has_badge ? 'BDG' : null,
                          ]
                            .filter(Boolean)
                            .join(' · ') || '—'}
                        </td>
                        <td>{u.active ? 'Active' : 'Disabled'}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>

            {creatingUser ? (
              <form className="screen-panel" onSubmit={(e) => void doCreateUser(e)}>
                <h3>Create staff / portal account</h3>
                <div className="screen-form-row">
                  <label>
                    Email
                    <input
                      type="email"
                      className="screen-input"
                      value={newEmail}
                      disabled={saving}
                      onChange={(e) => setNewEmail(e.target.value)}
                      required
                    />
                  </label>
                  <label>
                    Display name
                    <input
                      className="screen-input"
                      value={newName}
                      disabled={saving}
                      placeholder="Defaults to email prefix"
                      onChange={(e) => setNewName(e.target.value)}
                    />
                  </label>
                </div>
                <div className="screen-form-row">
                  <label>
                    Role
                    <select
                      className="screen-input"
                      value={newRole}
                      disabled={saving}
                      onChange={(e) => setNewRole(e.target.value)}
                    >
                      {ROLES.map((r) => (
                        <option key={r} value={r}>
                          {r}
                        </option>
                      ))}
                    </select>
                  </label>
                  {newRole === 'PortalContractor' && (
                    <label>
                      Linked customer UUID
                      <input
                        className="screen-input mono"
                        value={newPortalCustomerId}
                        disabled={saving}
                        placeholder="Customer UUID"
                        onChange={(e) => setNewPortalCustomerId(e.target.value)}
                        required
                      />
                    </label>
                  )}
                </div>
                <div className="screen-form-row">
                  <label>
                    Password (min 8 chars)
                    <input
                      type="password"
                      className="screen-input"
                      value={newPassword}
                      disabled={saving}
                      autoComplete="new-password"
                      onChange={(e) => setNewPassword(e.target.value)}
                    />
                  </label>
                  <label>
                    Counter PIN (4–12 digits, optional)
                    <input
                      type="password"
                      inputMode="numeric"
                      className="screen-input mono"
                      value={newPin}
                      disabled={saving}
                      autoComplete="off"
                      onChange={(e) => setNewPin(e.target.value)}
                    />
                  </label>
                  <label>
                    Badge token (optional)
                    <input
                      type="password"
                      className="screen-input mono"
                      value={newBadge}
                      disabled={saving}
                      autoComplete="off"
                      onChange={(e) => setNewBadge(e.target.value)}
                    />
                  </label>
                </div>
                <div className="screen-actions">
                  <button type="submit" className="screen-btn screen-btn-primary" disabled={saving}>
                    {saving ? 'Creating…' : 'Create account'}
                  </button>
                  <button
                    type="button"
                    className="screen-btn"
                    disabled={saving}
                    onClick={() => setCreatingUser(false)}
                  >
                    Cancel
                  </button>
                </div>
              </form>
            ) : (
              <form className="screen-panel" onSubmit={(e) => void doUpdateUser(e)}>
                <h3>Edit account</h3>
                {!selectedUser ? (
                  <p className="screen-empty">Select a user from the table to edit credentials or role.</p>
                ) : (
                  <>
                    <p className="screen-meta mono">
                      {selectedUser.email}
                      {isEditingSelf ? ' (signed in as you)' : ''}
                    </p>
                    <div className="screen-form-row">
                      <label>
                        Display name
                        <input
                          className="screen-input"
                          value={editName}
                          disabled={saving}
                          onChange={(e) => setEditName(e.target.value)}
                          required
                        />
                      </label>
                      <label>
                        Role
                        <select
                          className="screen-input"
                          value={editRole}
                          disabled={saving || isEditingSelf}
                          onChange={(e) => setEditRole(e.target.value)}
                        >
                          {ROLES.map((r) => (
                            <option key={r} value={r}>
                              {r}
                            </option>
                          ))}
                        </select>
                      </label>
                    </div>
                    {editRole === 'PortalContractor' && (
                      <div className="screen-form-row">
                        <label>
                          Linked customer UUID
                          <input
                            className="screen-input mono"
                            value={editPortalCustomerId}
                            disabled={saving}
                            onChange={(e) => setEditPortalCustomerId(e.target.value)}
                            required
                          />
                        </label>
                      </div>
                    )}
                    <div className="screen-form-row">
                      <label style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                        <input
                          type="checkbox"
                          checked={editActive}
                          disabled={saving || isEditingSelf}
                          onChange={(e) => setEditActive(e.target.checked)}
                        />
                        <span>Account active</span>
                      </label>
                    </div>
                    {isEditingSelf && (
                      <p className="screen-note" style={{ marginBottom: 8 }}>
                        You cannot deactivate or demote your own active Admin session.
                      </p>
                    )}

                    <div className="screen-sub">
                      <h4>Rotate credentials (leave blank to keep existing)</h4>
                      <div className="screen-form-row">
                        <label>
                          New password (min 8 chars)
                          <input
                            type="password"
                            className="screen-input"
                            value={editPassword}
                            disabled={saving}
                            autoComplete="new-password"
                            placeholder={selectedUser.has_password ? 'Password set' : 'Not set'}
                            onChange={(e) => setEditPassword(e.target.value)}
                          />
                        </label>
                        <label>
                          New counter PIN
                          <input
                            type="password"
                            inputMode="numeric"
                            className="screen-input mono"
                            value={editPin}
                            disabled={saving || editClearPin}
                            autoComplete="off"
                            placeholder={selectedUser.has_pin ? 'PIN set' : 'Not set'}
                            onChange={(e) => setEditPin(e.target.value)}
                          />
                        </label>
                        <label>
                          New badge token
                          <input
                            type="password"
                            className="screen-input mono"
                            value={editBadge}
                            disabled={saving || editClearBadge}
                            autoComplete="off"
                            placeholder={selectedUser.has_badge ? 'Badge set' : 'Not set'}
                            onChange={(e) => setEditBadge(e.target.value)}
                          />
                        </label>
                      </div>
                      <div className="screen-form-row">
                        {selectedUser.has_pin && (
                          <label style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                            <input
                              type="checkbox"
                              checked={editClearPin}
                              disabled={saving}
                              onChange={(e) => setEditClearPin(e.target.checked)}
                            />
                            <span>Clear counter PIN</span>
                          </label>
                        )}
                        {selectedUser.has_badge && (
                          <label style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                            <input
                              type="checkbox"
                              checked={editClearBadge}
                              disabled={saving}
                              onChange={(e) => setEditClearBadge(e.target.checked)}
                            />
                            <span>Clear badge token</span>
                          </label>
                        )}
                      </div>
                    </div>

                    <div className="screen-actions">
                      <button type="submit" className="screen-btn screen-btn-primary" disabled={saving}>
                        {saving ? 'Saving…' : 'Save changes'}
                      </button>
                      <button
                        type="button"
                        className="screen-btn"
                        disabled={saving}
                        onClick={() => void doRevokeSessions(selectedUser)}
                      >
                        Revoke all sessions
                      </button>
                    </div>
                  </>
                )}
              </form>
            )}
          </div>
        )
      )}

      {tab === 'tokens' && (
        !isAdmin ? (
          <div className="screen-panel">
            <h3>Store service tokens</h3>
            <p className="screen-note">
              Signed in as <strong>{userRole}</strong>. Issuing or revoking <span className="mono">dfs_</span>{' '}
              service tokens requires the <strong>Admin</strong> role.
            </p>
          </div>
        ) : (
          <>
            {mintedToken && (
              <div className="notice" role="status" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                  <strong>
                    New service token issued for “{mintedToken.label}” — copy now (shown once only):
                  </strong>
                  <button
                    type="button"
                    className="banner-x"
                    aria-label="Dismiss token reveal"
                    onClick={() => setMintedToken(null)}
                  >
                    ✕
                  </button>
                </div>
                <pre className="screen-pre" style={{ margin: 0 }}>{mintedToken.token}</pre>
                <div className="screen-actions">
                  <button
                    type="button"
                    className="screen-btn screen-btn-primary"
                    onClick={() => void copyText(mintedToken.token, 'Service token')}
                  >
                    Copy raw token
                  </button>
                  <button
                    type="button"
                    className="screen-btn"
                    onClick={() => void copyText(`DF_HQ_TOKEN=${mintedToken.token}`, 'Env export')}
                  >
                    Copy DF_HQ_TOKEN=…
                  </button>
                </div>
              </div>
            )}

            <form className="screen-panel" onSubmit={(e) => void doCreateToken(e)}>
              <h3>Issue store sync service token</h3>
              <p className="screen-note" style={{ marginBottom: 8 }}>
                Service tokens (<span className="mono">dfs_…</span>) are scoped strictly to{' '}
                <span className="mono">sync:ingest</span> for a single store and are hashed with SHA-256 at rest.
              </p>
              <div className="screen-form-row">
                <label>
                  Label
                  <input
                    className="screen-input"
                    value={tokenLabel}
                    disabled={saving}
                    placeholder="e.g. Front Counter Edge Daemon"
                    onChange={(e) => setTokenLabel(e.target.value)}
                    required
                  />
                </label>
                <label>
                  Store
                  {stores.length > 0 ? (
                    <select
                      className="screen-input"
                      value={tokenStoreId}
                      disabled={saving}
                      onChange={(e) => setTokenStoreId(e.target.value)}
                    >
                      {stores.map((s) => (
                        <option key={s.id} value={s.id}>
                          {s.code} — {s.name}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      className="screen-input mono"
                      value={tokenStoreId}
                      disabled={saving}
                      placeholder="Defaults to this store"
                      onChange={(e) => setTokenStoreId(e.target.value)}
                    />
                  )}
                </label>
                <label>
                  TTL days (optional)
                  <input
                    type="number"
                    min={1}
                    className="screen-input mono"
                    value={tokenTtlDays}
                    disabled={saving}
                    placeholder="Non-expiring"
                    onChange={(e) => setTokenTtlDays(e.target.value)}
                  />
                </label>
                <button type="submit" className="screen-btn screen-btn-primary" disabled={saving}>
                  {saving ? 'Issuing…' : 'Issue token'}
                </button>
              </div>
            </form>

            <div className="screen-panel">
              <div className="screen-group-head">
                <span>Service tokens ({tokens.length})</span>
                <span />
                <button type="button" className="screen-btn" disabled={loading} onClick={() => void loadTokens()}>
                  Refresh
                </button>
              </div>
              {tokens.length === 0 ? (
                <p className="screen-empty">No store service tokens issued yet.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>Label</th>
                      <th>Store</th>
                      <th>Scopes</th>
                      <th>Created</th>
                      <th>Expires</th>
                      <th>Last used</th>
                      <th>Status</th>
                      <th aria-label="Action" />
                    </tr>
                  </thead>
                  <tbody>
                    {tokens.map((tok) => {
                      const storeLabel =
                        stores.find((s) => s.id === tok.store_id)?.code ?? tok.store_id.slice(0, 8)
                      const isRevoked = !!tok.revoked_at
                      return (
                        <tr key={tok.id}>
                          <td>{tok.label}</td>
                          <td className="mono" title={tok.store_id}>{storeLabel}</td>
                          <td className="mono">{tok.scopes.join(', ')}</td>
                          <td>{fmtTime(tok.created_at)}</td>
                          <td>{tok.expires_at ? fmtTime(tok.expires_at) : 'Never'}</td>
                          <td>{fmtTime(tok.last_used_at)}</td>
                          <td>{isRevoked ? 'Revoked' : 'Active'}</td>
                          <td>
                            {!isRevoked && (
                              <button
                                type="button"
                                className="screen-btn"
                                disabled={saving}
                                onClick={() => void doRevokeToken(tok)}
                              >
                                Revoke
                              </button>
                            )}
                          </td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              )}
            </div>
          </>
        )
      )}

      {tab === 'backups' && (
        !isAdmin ? (
          <div className="screen-panel">
            <h3>Database backups</h3>
            <p className="screen-note">
              Signed in as <strong>{userRole}</strong>. Backing up or restoring the edge database
              requires the <strong>Admin</strong> role.
            </p>
          </div>
        ) : (
          <>
            {pendingRestore && (
              <div className="notice" role="status" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6 }}>
                <strong>
                  Restore staged: {pendingRestore.backup_name} — restart the edge to apply it.
                </strong>
                <span>
                  Staged {fmtTime(pendingRestore.staged_at)}. The live database is untouched until
                  restart; the current database is kept as a .pre-restore backup when the swap happens.
                </span>
              </div>
            )}

            <div className="screen-panel">
              <div className="screen-group-head">
                <span>Local SQLite backups ({backups.length})</span>
                <span />
                <button type="button" className="screen-btn" disabled={loading} onClick={() => void loadBackups()}>
                  Refresh
                </button>
                <button
                  type="button"
                  className="screen-btn screen-btn-primary"
                  disabled={saving}
                  onClick={() => void doBackupNow()}
                >
                  {saving ? 'Backing up…' : 'Back up now'}
                </button>
                <button
                  type="button"
                  className="screen-btn"
                  disabled={saving || backups.length === 0}
                  onClick={() => void doReplicateNow()}
                  title="Copy the newest backup to the configured off-machine target(s)"
                >
                  Replicate now
                </button>
              </div>
              <p className="screen-note" style={{ marginBottom: 8 }}>
                A backup is a verified copy of the edge database file
                {backupsDir ? (
                  <>
                    {' '}in <span className="mono">{backupsDir}</span>
                  </>
                ) : null}
                . The newest 14 are kept; a daily backup is also scheduled (03:00 UTC). Restoring
                validates the file first and applies on the next restart — never live.
              </p>
              {replication && (
                <p className="screen-meta" style={{ marginBottom: 8 }}>
                  <strong>Off-machine replication:</strong>{' '}
                  {replication.file_name ? (
                    <>
                      last attempt {fmtTime(replication.last_attempt_at)} for{' '}
                      <span className="mono">{replication.file_name}</span>
                      {replication.last_success_at ? (
                        <> — last verified copy {fmtTime(replication.last_success_at)}</>
                      ) : (
                        <> — no verified copy yet</>
                      )}
                      .
                    </>
                  ) : (
                    <>no replication attempt recorded yet.</>
                  )}
                  {replication.targets.map((t) => (
                    <span key={t.target} style={{ display: 'block' }}>
                      {t.ok ? '✓' : '✗'} <span className="mono">{t.target}</span>
                      {t.error ? <> — {t.error}</> : null}
                    </span>
                  ))}
                  {!replication.targets.length && (
                    <span style={{ display: 'block' }}>
                      No target configured — set DF_BACKUP_REPLICA_PATH (network share) or the
                      DF_BACKUP_S3_* variables (S3 / R2 / B2) on the edge to copy backups
                      off-machine.
                    </span>
                  )}
                </p>
              )}
              {backups.length === 0 ? (
                <p className="screen-empty">No backups yet.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>File</th>
                      <th>Created</th>
                      <th>Size</th>
                      <th>SHA-256</th>
                      <th aria-label="Action" />
                    </tr>
                  </thead>
                  <tbody>
                    {backups.map((b) => (
                      <tr key={b.file_name}>
                        <td className="mono">{b.file_name}</td>
                        <td>{fmtTime(b.created_at)}</td>
                        <td>{fmtSize(b.size_bytes)}</td>
                        <td className="mono" title={b.sha256 ?? ''}>
                          {b.sha256 ? `${b.sha256.slice(0, 12)}…` : '—'}
                        </td>
                        <td>
                          <button
                            type="button"
                            className="screen-btn"
                            disabled={saving}
                            onClick={() => void doRestore(b.file_name)}
                          >
                            Restore
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>

            <div className="screen-panel">
              <div className="screen-group-head">
                <span>Store hardware diagnostics</span>
                <span />
                <button
                  type="button"
                  className="screen-btn screen-btn-primary"
                  disabled={hwRunning}
                  onClick={() => void doRunHardwareDiagnostics()}
                >
                  {hwRunning ? 'Running…' : 'Run diagnostics'}
                </button>
              </div>
              <p className="screen-note" style={{ marginBottom: 8 }}>
                Self-tests the configured receipt printer and cash drawer (ESC/POS bytes + driver
                handoff), the payment terminal provider, and ZPL shelf tags. Paste raw scanner
                reads below — one per line, e.g. a scanned UPC or <span className="mono">2*012345678905</span> —
                to resolve them against the real barcode tables. The checks that need a physical
                step (paper out, drawer open, a printed UPC read, a tag printed) say so in their
                detail and fail without real hardware attached, by design.
              </p>
              <div className="screen-form-row">
                <label style={{ maxWidth: 'none' }}>
                  Scanner samples (one per line, optional)
                  <textarea
                    className="screen-input mono"
                    rows={3}
                    value={scannerSamples}
                    disabled={hwRunning}
                    placeholder={'012345678905\n2*012345678905'}
                    onChange={(e) => setScannerSamples(e.target.value)}
                  />
                </label>
              </div>
              {hwReport && (
                <>
                  <p className="screen-meta">{hwReport.summary}</p>
                  {(
                    [
                      ['Receipt printer', hwReport.printer],
                      ['Barcode scanner', hwReport.scanner],
                      ['Shelf tags', hwReport.labels],
                    ] as const
                  ).map(([title, checks]) => (
                    <div key={title} className="screen-sub">
                      <h4>{title}</h4>
                      <table className="screen-table">
                        <tbody>
                          {checks.map((c) => (
                            <tr key={c.name}>
                              <td className="mono">{c.name}</td>
                              <td>{c.passed ? '✓ Pass' : '✗ Fail'}</td>
                              <td>{c.detail}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  ))}
                  <div className="screen-sub">
                    <h4>Payment terminal</h4>
                    <p className="screen-meta">
                      {hwReport.terminal.passed ? '✓ Pass' : '✗ Fail'} — {hwReport.terminal.detail}
                    </p>
                  </div>
                </>
              )}
            </div>
          </>
        )
      )}
    </section>
  )
}
