// Accounts — charge accounts. Ports the back-office 'ar' tab
// (aging, collections) and the customer side of 'crm' (search,
// price level, purchase history). Taking a payment opens the Apply
// Payment modal: oldest open invoice or a specific invoice, with a
// proof step before anything posts (see ApplyPaymentModal). A
// recorded ledger posting with a method label, not a card
// authorization (the portal's bill-pay route is portal-gated and
// forces card auth, so it is not used here). History and invoice
// reprint reuse the register's HistoryModal / InvoiceView.

import { useCallback, useEffect, useState } from 'react'
import {
  getArAging,
  getArCollections,
  getCustomer,
  getCustomerSummary,
  getPriceLevels,
  searchCustomers,
  setCustomerPriceLevel,
  type AgingView,
  type CollectionsView,
  type PostedArPayment,
} from '../api'
import { cad, cmpDecimal, fmtMoney, type ArCustomerSummary, type CustomerSearchResult, type InvoiceData, type PriceLevel } from '../types'
import {
  createCustomerJob,
  deleteCustomerJob,
  downloadStatementPdf,
  financeChargeJournal,
  getFinanceChargeSettings,
  listCustomerJobs,
  listStatements,
  previewFinanceCharges,
  previewStatement,
  previousMonthPeriod,
  runFinanceCharges,
  runStatements,
  updateCustomerJob,
  updateFinanceChargeSettings,
  type CustomerJob,
  type FinanceChargeJournalEntry,
  type FinanceChargePreview,
  type FinanceChargeSettings,
  type Statement,
  type StatementRow,
} from '../jobsApi'
import ApplyPaymentModal from './ApplyPaymentModal'
import CustomerFormModal from './CustomerFormModal'
import HistoryModal from './HistoryModal'
import InvoiceView from './InvoiceView'

function displayName(c: CustomerSearchResult): string {
  return c.company_name ?? ([c.first_name, c.last_name].filter(Boolean).join(' ') || c.account_number)
}

function formatAddress(c: CustomerSearchResult): string | null {
  const line1 = [c.address_line1, c.address_line2].filter(Boolean).join(', ')
  const line2 = [c.city, c.province, c.postal_code].filter(Boolean).join(' ')
  const full = [line1, line2].filter(Boolean).join(' · ')
  return full || null
}

function jobSiteText(j: CustomerJob): string | null {
  const v = j.site_address_json
  if (typeof v === 'string') return v || null
  if (v && typeof v === 'object') return JSON.stringify(v)
  return null
}

export default function AccountsScreen({
  storeId,
  userRole,
  onToast,
}: {
  storeId: string | null
  userRole: string
  onToast: (msg: string) => void
}) {
  const [aging, setAging] = useState<AgingView | null>(null)
  const [collections, setCollections] = useState<CollectionsView | null>(null)
  const [arTab, setArTab] = useState<'aging' | 'collections'>('aging')
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const [query, setQuery] = useState('')
  const [results, setResults] = useState<CustomerSearchResult[]>([])
  const [searching, setSearching] = useState(false)
  const [selected, setSelected] = useState<CustomerSearchResult | null>(null)
  const [summary, setSummary] = useState<ArCustomerSummary | null>(null)
  const [levels, setLevels] = useState<PriceLevel[]>([])

  const [applyPaymentOpen, setApplyPaymentOpen] = useState(false)
  const [busy, setBusy] = useState(false)

  const [jobs, setJobs] = useState<CustomerJob[]>([])
  const [jobCode, setJobCode] = useState('')
  const [jobName, setJobName] = useState('')
  const [jobSite, setJobSite] = useState('')
  const [editingJobId, setEditingJobId] = useState<string | null>(null)

  const [statements, setStatements] = useState<StatementRow[]>([])
  const [stmtPeriod, setStmtPeriod] = useState(previousMonthPeriod())
  const [stmtPreview, setStmtPreview] = useState<Statement | null>(null)
  const [stmtRunning, setStmtRunning] = useState(false)

  const [fcAsOf, setFcAsOf] = useState(() => new Date().toISOString().slice(0, 10))
  const [fcPreview, setFcPreview] = useState<FinanceChargePreview[] | null>(null)
  const [fcRunning, setFcRunning] = useState(false)
  const [fcJournal, setFcJournal] = useState<FinanceChargeJournalEntry[]>([])
  const [fcRate, setFcRate] = useState('')
  const [fcGrace, setFcGrace] = useState('')
  const [fcMinBalance, setFcMinBalance] = useState('')
  const [fcMinAssessment, setFcMinAssessment] = useState('')
  const [fcDescription, setFcDescription] = useState('')

  const [formMode, setFormMode] = useState<'create' | 'edit' | null>(null)
  const [historyOpen, setHistoryOpen] = useState(false)
  const [invoice, setInvoice] = useState<{ data: InvoiceData; reprint: boolean } | null>(null)

  const loadAr = useCallback(async () => {
    if (!storeId) return
    setLoading(true)
    setError(null)
    try {
      const [a, c] = await Promise.all([getArAging(storeId), getArCollections(storeId)])
      setAging(a)
      setCollections(c)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [storeId])

  const loadCustomers = useCallback(async (q: string) => {
    setSearching(true)
    try {
      setResults(await searchCustomers(q.trim()))
    } catch {
      setResults([])
    } finally {
      setSearching(false)
    }
  }, [])

  const loadFinanceChargeSettings = useCallback(async () => {
    try {
      const s: FinanceChargeSettings = await getFinanceChargeSettings()
      setFcRate(s.default_rate_pct_monthly ?? '')
      setFcGrace(s.grace_days === null ? '' : String(s.grace_days))
      setFcMinBalance(s.min_balance ?? '')
      setFcMinAssessment(s.min_assessment ?? '')
      setFcDescription(s.description ?? '')
    } catch {
      // Settings are Admin-visible; a read failure leaves the form blank.
    }
  }, [])

  const loadFinanceChargeJournal = useCallback(async (period: string) => {
    try {
      setFcJournal(await financeChargeJournal(period))
    } catch {
      setFcJournal([])
    }
  }, [])

  useEffect(() => {
    void loadAr()
    void loadCustomers('')
    void loadFinanceChargeSettings()
    void loadFinanceChargeJournal(new Date().toISOString().slice(0, 7))
    void getPriceLevels().then(setLevels).catch(() => setLevels([]))
  }, [loadAr, loadCustomers, loadFinanceChargeSettings, loadFinanceChargeJournal])

  const loadSummary = useCallback(async (id: string) => {
    try {
      setSummary(await getCustomerSummary(id))
    } catch {
      setSummary(null)
    }
  }, [])

  const loadJobs = useCallback(async (id: string) => {
    try {
      setJobs(await listCustomerJobs(id))
    } catch {
      setJobs([])
    }
  }, [])

  const loadStatements = useCallback(async (id: string) => {
    try {
      setStatements(await listStatements(id))
    } catch {
      setStatements([])
    }
  }, [])

  const fail = (e: unknown) => setError(e instanceof Error ? e.message : String(e))

  async function doSearch(q: string) {
    setQuery(q)
    await loadCustomers(q)
  }

  function selectCustomer(c: CustomerSearchResult) {
    setSelected(c)
    setSummary(null)
    setJobs([])
    setStatements([])
    setStmtPreview(null)
    resetJobForm()
    void loadSummary(c.id)
    void loadJobs(c.id)
    void loadStatements(c.id)
  }

  async function selectById(id: string, name: string) {
    try {
      const full = await getCustomer(id)
      selectCustomer(full)
    } catch {
      setError(`Could not load ${name} — try searching for them below.`)
    }
  }

  async function doSetPriceLevel(levelId: string) {
    if (!selected) return
    setBusy(true)
    setError(null)
    try {
      const updated = await setCustomerPriceLevel(selected.id, levelId || null)
      setSelected(updated)
      onToast(`Price level set to ${levels.find((l) => l.id === levelId)?.name ?? 'Retail (default)'}.`)
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function handlePaymentPosted(posted: PostedArPayment) {
    if (!selected) return
    await loadSummary(selected.id)
    await loadAr()
    onToast(
      `Payment of ${fmtMoney(posted.amount)} (${posted.method}) recorded — invoice and customer balances both down by ${fmtMoney(posted.amount)}.`,
    )
  }

  function resetJobForm() {
    setEditingJobId(null)
    setJobCode('')
    setJobName('')
    setJobSite('')
  }

  function startEditJob(j: CustomerJob) {
    setEditingJobId(j.id)
    setJobCode(j.job_code)
    setJobName(j.job_name)
    setJobSite(jobSiteText(j) ?? '')
  }

  async function doSaveJob() {
    if (!selected) return
    if (!jobCode.trim() || !jobName.trim()) {
      setError('Job code and job name are both required.')
      return
    }
    const wasEditing = editingJobId
    setBusy(true)
    setError(null)
    try {
      const saved = wasEditing
        ? await updateCustomerJob(wasEditing, {
            job_code: jobCode.trim(),
            job_name: jobName.trim(),
            site_address_json: jobSite.trim() || null,
          })
        : await createCustomerJob(selected.id, {
            job_code: jobCode.trim(),
            job_name: jobName.trim(),
            site_address_json: jobSite.trim() || null,
          })
      resetJobForm()
      await loadJobs(selected.id)
      onToast(wasEditing ? `Job ${saved.job_code} updated.` : `Job ${saved.job_code} created.`)
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doToggleJob(j: CustomerJob) {
    if (!selected) return
    setBusy(true)
    setError(null)
    try {
      await updateCustomerJob(j.id, { is_active: !j.is_active })
      await loadJobs(selected.id)
      onToast(`Job ${j.job_code} ${j.is_active ? 'deactivated' : 'reactivated'}.`)
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doDeleteJob(j: CustomerJob) {
    if (!selected) return
    if (
      !window.confirm(
        `Delete job ${j.job_code} (${j.job_name})? A job with AR ledger entries cannot be deleted — deactivate it instead.`,
      )
    ) {
      return
    }
    setBusy(true)
    setError(null)
    try {
      await deleteCustomerJob(j.id)
      await loadJobs(selected.id)
      onToast(`Job ${j.job_code} deleted.`)
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doRunStatements() {
    if (!/^\d{4}-\d{2}$/.test(stmtPeriod)) {
      setError('Period must be YYYY-MM.')
      return
    }
    setStmtRunning(true)
    setError(null)
    try {
      const summary = await runStatements(stmtPeriod)
      if (selected) await loadStatements(selected.id)
      const failed = summary.statements.filter((s) => s.error)
      if (failed.length > 0) {
        setError(failed.map((s) => `${s.account_number}: ${s.error}`).join('; '))
      }
      onToast(
        `Statement batch ${summary.period}: ${summary.statements.length} statement${summary.statements.length === 1 ? '' : 's'}${failed.length > 0 ? `, ${failed.length} PDF render${failed.length === 1 ? '' : 's'} failed` : ', PDFs rendered'}.`,
      )
    } catch (e) {
      fail(e)
    } finally {
      setStmtRunning(false)
    }
  }

  async function doPreviewFinanceCharges() {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(fcAsOf)) {
      setError('As-of date must be YYYY-MM-DD.')
      return
    }
    setFcRunning(true)
    setError(null)
    try {
      setFcPreview(await previewFinanceCharges(fcAsOf))
      await loadFinanceChargeJournal(fcAsOf.slice(0, 7))
    } catch (e) {
      fail(e)
    } finally {
      setFcRunning(false)
    }
  }

  async function doRunFinanceCharges() {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(fcAsOf)) {
      setError('As-of date must be YYYY-MM-DD.')
      return
    }
    const wouldPost = (fcPreview ?? []).filter((p) => !p.skipped_reason).length
    if (
      !window.confirm(
        `Run finance charges as of ${fcAsOf}? This posts a ledger entry for every overdue charge account${wouldPost > 0 ? ` (${wouldPost} in the preview)` : ''} and cannot be undone. Re-running the same month posts nothing new.`,
      )
    ) {
      return
    }
    setFcRunning(true)
    setError(null)
    try {
      const summary = await runFinanceCharges(fcAsOf)
      const total = summary.posted.reduce((acc, p) => acc + Number(p.amount.amount), 0)
      setFcPreview(null)
      await loadFinanceChargeJournal(fcAsOf.slice(0, 7))
      await loadAr()
      if (selected) await loadStatements(selected.id)
      onToast(
        `Finance charges ${summary.period_start.slice(0, 7)}: ${summary.posted.length} charge${summary.posted.length === 1 ? '' : 's'} posted ($${total.toFixed(2)}), ${summary.skipped} skipped.`,
      )
    } catch (e) {
      fail(e)
    } finally {
      setFcRunning(false)
    }
  }

  async function doSaveFinanceChargeSettings() {
    if (fcGrace.trim() !== '' && !/^\d+$/.test(fcGrace.trim())) {
      setError('Grace days must be a whole number of days.')
      return
    }
    setBusy(true)
    setError(null)
    try {
      await updateFinanceChargeSettings({
        default_rate_pct_monthly: fcRate.trim() === '' ? null : fcRate.trim(),
        grace_days: fcGrace.trim() === '' ? null : Number(fcGrace.trim()),
        min_balance: fcMinBalance.trim() === '' ? null : fcMinBalance.trim(),
        min_assessment: fcMinAssessment.trim() === '' ? null : fcMinAssessment.trim(),
        description: fcDescription.trim() === '' ? null : fcDescription.trim(),
      })
      onToast('Finance-charge defaults saved — the next run and the monthly job use them.')
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doPreviewStatement(row: StatementRow) {
    if (!selected) return
    setBusy(true)
    setError(null)
    try {
      setStmtPreview(await previewStatement(selected.id, row.period_start.slice(0, 7)))
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doDownloadStatement(row: StatementRow) {
    if (!selected) return
    setBusy(true)
    setError(null)
    try {
      const period = row.period_start.slice(0, 7)
      await downloadStatementPdf(selected.id, period, `${selected.account_number}-${period}.pdf`)
      onToast(`Statement ${period} downloaded.`)
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  // Email a statement preview the same way invoices are emailed
  // (InvoiceView): a mailto: compose in the operator's own mail
  // client — there is no live SMTP send anywhere in the POS.
  // mailto: cannot attach a file, so the body says to attach the
  // downloaded statement PDF.
  function doEmailStatement() {
    if (!stmtPreview || !selected) return
    const email = selected.email
    if (!email) {
      onToast('No email address on file for this customer — type an address to email the statement.')
      return
    }
    const period = stmtPreview.period_start.slice(0, 7)
    const subject = `Statement ${period} — ${stmtPreview.account_number} — North Shore Decorating Centre`
    const bodyLines = [
      `Statement for ${selected.company_name ?? selected.account_number} (${stmtPreview.account_number}), ${period}.`,
      `Opening balance: ${fmtMoney(stmtPreview.opening_balance)}`,
      `Charges: ${fmtMoney(stmtPreview.charges_total)}`,
      `Payments: ${fmtMoney(stmtPreview.payments_total)}`,
      `Finance charges: ${fmtMoney(stmtPreview.finance_charge_total)}`,
      `Closing balance: ${fmtMoney(stmtPreview.closing_balance)}`,
      '',
      'The statement PDF is attached separately — download it from the Statements list and attach it to this email.',
      '',
      'Thank you for shopping at North Shore Decorating Centre.',
    ]
    window.location.href = `mailto:${encodeURIComponent(email)}?subject=${encodeURIComponent(subject)}&body=${encodeURIComponent(bodyLines.join('\n'))}`
  }

  if (!storeId) return <section className="screen"><p className="screen-empty">Loading store…</p></section>

  const balance = summary?.balance
  const levelName = levels.find((l) => l.id === selected?.price_level_id)?.name ?? 'Retail (default)'

  return (
    <section className="screen" aria-label="Customers">
      <div className="screen-head">
        <h2>Customers</h2>
        <div className="screen-actions">
          <button
            type="button"
            className="screen-btn screen-btn-primary"
            onClick={() => setFormMode('create')}
          >
            + New customer
          </button>
          <button
            type="button"
            className="screen-btn"
            disabled={loading}
            onClick={() => {
              void loadAr()
              void loadCustomers(query)
            }}
          >
            Refresh
          </button>
        </div>
      </div>

      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>✕</button>
        </div>
      )}

      <div className="screen-panel">
        <div className="screen-tabs" role="tablist" aria-label="Receivables">
          <button
            type="button"
            role="tab"
            aria-selected={arTab === 'aging'}
            className={arTab === 'aging' ? 'active' : ''}
            onClick={() => setArTab('aging')}
          >
            Aging {aging ? `— ${fmtMoney(cad(aging.totals.reduce((sum, m) => String(Number(sum) + Number(m.amount)), '0')))}` : ''}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={arTab === 'collections'}
            className={arTab === 'collections' ? 'active' : ''}
            onClick={() => setArTab('collections')}
          >
            Collections {collections ? `— ${collections.customers.length} account${collections.customers.length === 1 ? '' : 's'}` : ''}
          </button>
        </div>
        {loading && !aging ? (
          <p className="screen-empty">Loading…</p>
        ) : arTab === 'aging' ? (
          !aging || aging.customers.length === 0 ? (
            <p className="screen-empty">No open charge balances.</p>
          ) : (
            <table className="screen-table screen-table-clickable">
              <thead>
                <tr>
                  <th>Account</th>
                  <th className="num">Total</th>
                  <th className="num">Current</th>
                  <th className="num">31–60</th>
                  <th className="num">61–90</th>
                  <th className="num">91–120</th>
                  <th className="num">120+</th>
                </tr>
              </thead>
              <tbody>
                {aging.customers.map((c) => (
                  <tr key={c.customer_id} onClick={() => void selectById(c.customer_id, c.account_number)}>
                    <td className="mono">{c.account_number}</td>
                    <td className="num">{fmtMoney(c.balance)}</td>
                    <td className="num">{fmtMoney(c.buckets[0])}</td>
                    <td className="num">{fmtMoney(c.buckets[1])}</td>
                    <td className="num">{fmtMoney(c.buckets[2])}</td>
                    <td className="num">{fmtMoney(c.buckets[3])}</td>
                    <td className="num">{fmtMoney(c.buckets[4])}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )
        ) : !collections || collections.customers.length === 0 ? (
          <p className="screen-empty">Nothing in collections.</p>
        ) : (
          <table className="screen-table screen-table-clickable">
            <thead>
              <tr>
                <th>Customer</th>
                <th className="num">Balance</th>
                <th className="num">Overdue</th>
                <th>Oldest invoice</th>
              </tr>
            </thead>
            <tbody>
              {collections.customers.map((c) => (
                <tr key={c.customer_id} onClick={() => void selectById(c.customer_id, c.company_name ?? c.account_number)}>
                  <td>{c.company_name ?? c.account_number}</td>
                  <td className="num">{fmtMoney(c.balance)}</td>
                  <td className="num">{fmtMoney(c.overdue)}</td>
                  <td>{c.oldest_due_date ? new Date(c.oldest_due_date).toLocaleDateString() : '—'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <div className="screen-split">
        <div className="screen-panel">
          <h3>Find a customer</h3>
          <input
            type="search"
            className="screen-input"
            value={query}
            placeholder="Search by name, company, account #, email, phone…"
            aria-label="Search customers"
            onChange={(e) => void doSearch(e.target.value)}
          />
          {searching ? (
            <p className="screen-empty">Searching…</p>
          ) : results.length === 0 ? (
            <p className="screen-empty">
              {query.trim() ? `No customers match “${query.trim()}”.` : 'No customers yet. Click “+ New customer” to add one.'}
            </p>
          ) : (
            <ul className="screen-list">
              {results.map((c) => (
                <li key={c.id}>
                  <button
                    type="button"
                    className={selected?.id === c.id ? 'selected' : ''}
                    onClick={() => selectCustomer(c)}
                  >
                    <span>{displayName(c)}</span>
                    <span className="mono">{c.account_number}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>

        <div className="screen-panel">
          <h3>Account detail</h3>
          {!selected ? (
            <p className="screen-empty">Pick a customer from the list, or click “+ New customer”.</p>
          ) : (
            <>
              <p className="screen-meta">
                {displayName(selected)} · <span className="mono">{selected.account_number}</span>
                {selected.customer_type ? ` · ${selected.customer_type}` : ''}
                {selected.credit_hold ? ' · CREDIT HOLD' : ''}
                {!selected.charge_enabled ? ' · Charge disabled' : ''}
                {selected.portal_enabled ? ' · Portal enabled' : ''}
              </p>
              <dl className="screen-facts">
                <div>
                  <dt>Balance</dt>
                  <dd>{balance ? fmtMoney(balance) : '—'}</dd>
                </div>
                <div>
                  <dt>Credit limit</dt>
                  <dd>{fmtMoney(selected.credit_limit)}</dd>
                </div>
                <div>
                  <dt>Terms</dt>
                  <dd>
                    {selected.payment_terms ?? '—'}
                    {selected.terms_days != null ? ` (${selected.terms_days}d)` : ''}
                  </dd>
                </div>
                <div>
                  <dt>Price level</dt>
                  <dd>{levelName}</dd>
                </div>
                {selected.phone && (
                  <div>
                    <dt>Phone</dt>
                    <dd>{selected.phone}</dd>
                  </div>
                )}
                {selected.email && (
                  <div>
                    <dt>Email</dt>
                    <dd>{selected.email}</dd>
                  </div>
                )}
                {formatAddress(selected) && (
                  <div>
                    <dt>Address</dt>
                    <dd>{formatAddress(selected)}</dd>
                  </div>
                )}
                {selected.tax_exempt_cert && (
                  <div>
                    <dt>Tax-exempt cert</dt>
                    <dd>
                      {selected.tax_exempt_cert}
                      {selected.tax_exempt_expires ? ` (exp. ${selected.tax_exempt_expires})` : ''}
                    </dd>
                  </div>
                )}
                {(selected.require_po_number || selected.require_job_name) && (
                  <div>
                    <dt>Checkout rules</dt>
                    <dd>
                      {[
                        selected.require_po_number ? 'PO # required' : null,
                        selected.require_job_name ? 'Job name required' : null,
                      ]
                        .filter(Boolean)
                        .join(' · ')}
                    </dd>
                  </div>
                )}
                {summary?.oldest_due_date && (
                  <div>
                    <dt>Oldest due</dt>
                    <dd>{new Date(summary.oldest_due_date).toLocaleDateString()}</dd>
                  </div>
                )}
                {selected.notes && (
                  <div>
                    <dt>Notes</dt>
                    <dd>{selected.notes}</dd>
                  </div>
                )}
              </dl>

              <div className="screen-form-row">
                <label>
                  Price level
                  <select
                    className="screen-input"
                    value={selected.price_level_id ?? ''}
                    disabled={busy}
                    onChange={(e) => void doSetPriceLevel(e.target.value)}
                  >
                    <option value="">Retail (default)</option>
                    {levels.map((l) => (
                      <option key={l.id} value={l.id}>
                        {l.name}
                      </option>
                    ))}
                  </select>
                </label>
                <button
                  type="button"
                  className="screen-btn"
                  onClick={() => setFormMode('edit')}
                >
                  Edit customer
                </button>
                <button
                  type="button"
                  className="screen-btn"
                  onClick={() => setHistoryOpen(true)}
                >
                  Purchase history
                </button>
              </div>

              <div className="screen-sub">
                <h4>Apply payment</h4>
                <div className="screen-form-row">
                  <button
                    type="button"
                    className="screen-btn screen-btn-primary"
                    disabled={busy || !summary || cmpDecimal(summary.balance.amount, '0') <= 0}
                    onClick={() => setApplyPaymentOpen(true)}
                  >
                    Apply payment
                  </button>
                </div>
                <p className="screen-note">
                  Oldest open invoice or one you choose, with a proof step before posting. Recorded
                  against the account ledger — this is not a card authorization.
                </p>
              </div>

              <div className="screen-sub">
                <h4>Jobs (sub-ledger)</h4>
                {jobs.length === 0 ? (
                  <p className="screen-empty">No jobs yet — add one to split this account&apos;s charges per job.</p>
                ) : (
                  <table className="screen-table">
                    <thead>
                      <tr>
                        <th>Code</th>
                        <th>Job</th>
                        <th>Site</th>
                        <th>Status</th>
                        <th />
                      </tr>
                    </thead>
                    <tbody>
                      {jobs.map((j) => (
                        <tr key={j.id}>
                          <td className="mono">{j.job_code}</td>
                          <td>{j.job_name}</td>
                          <td>{jobSiteText(j) ?? '—'}</td>
                          <td>{j.is_active ? 'Active' : 'Inactive'}</td>
                          <td>
                            <button type="button" className="screen-btn" disabled={busy} onClick={() => startEditJob(j)}>
                              Edit
                            </button>{' '}
                            <button type="button" className="screen-btn" disabled={busy} onClick={() => void doToggleJob(j)}>
                              {j.is_active ? 'Deactivate' : 'Reactivate'}
                            </button>{' '}
                            <button type="button" className="screen-btn" disabled={busy} onClick={() => void doDeleteJob(j)}>
                              Delete
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
                <div className="screen-form-row">
                  <label>
                    Job code
                    <input
                      type="text"
                      className="screen-input"
                      value={jobCode}
                      placeholder="J-1"
                      disabled={busy}
                      aria-label="Job code"
                      onChange={(e) => setJobCode(e.target.value)}
                    />
                  </label>
                  <label>
                    Job name
                    <input
                      type="text"
                      className="screen-input"
                      value={jobName}
                      placeholder="Kitchen reno"
                      disabled={busy}
                      aria-label="Job name"
                      onChange={(e) => setJobName(e.target.value)}
                    />
                  </label>
                  <label>
                    Site address
                    <input
                      type="text"
                      className="screen-input"
                      value={jobSite}
                      placeholder="Optional"
                      disabled={busy}
                      aria-label="Site address"
                      onChange={(e) => setJobSite(e.target.value)}
                    />
                  </label>
                  <button
                    type="button"
                    className="screen-btn screen-btn-primary"
                    disabled={busy || !jobCode.trim() || !jobName.trim()}
                    onClick={() => void doSaveJob()}
                  >
                    {editingJobId ? 'Save job' : 'Add job'}
                  </button>
                  {editingJobId && (
                    <button type="button" className="screen-btn" disabled={busy} onClick={resetJobForm}>
                      Cancel
                    </button>
                  )}
                </div>
                <p className="screen-note">
                  Job codes are unique per customer. A job with AR ledger entries can&apos;t be
                  deleted — deactivate it instead. Pick a job on the till to attach a ticket to it.
                </p>
              </div>

              <div className="screen-sub">
                <h4>Statements</h4>
                <div className="screen-form-row">
                  <label>
                    Period
                    <input
                      type="text"
                      inputMode="numeric"
                      className="screen-input"
                      value={stmtPeriod}
                      placeholder="YYYY-MM"
                      disabled={stmtRunning}
                      aria-label="Statement period"
                      onChange={(e) => setStmtPeriod(e.target.value)}
                    />
                  </label>
                  {userRole === 'Manager' || userRole === 'Admin' ? (
                    <button
                      type="button"
                      className="screen-btn screen-btn-primary"
                      disabled={stmtRunning}
                      onClick={() => void doRunStatements()}
                    >
                      {stmtRunning ? 'Running batch…' : 'Run month-end batch'}
                    </button>
                  ) : (
                    <span className="screen-note">Statement batches need a Manager or Admin sign-in.</span>
                  )}
                </div>
                {statements.length === 0 ? (
                  <p className="screen-empty">No statements generated for this account yet.</p>
                ) : (
                  <table className="screen-table">
                    <thead>
                      <tr>
                        <th>Period</th>
                        <th className="num">Closing</th>
                        <th>PDF</th>
                        <th />
                      </tr>
                    </thead>
                    <tbody>
                      {statements.map((row) => (
                        <tr key={row.id}>
                          <td className="mono">{row.period_start.slice(0, 7)}</td>
                          <td className="num">{fmtMoney(cad(row.closing_balance))}</td>
                          <td>{row.pdf_sha256 ? 'Ready' : 'Not rendered'}</td>
                          <td>
                            <button type="button" className="screen-btn" disabled={busy} onClick={() => void doPreviewStatement(row)}>
                              Preview
                            </button>{' '}
                            <button type="button" className="screen-btn" disabled={busy} onClick={() => void doDownloadStatement(row)}>
                              Download PDF
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
                {stmtPreview && (
                  <div className="screen-panel">
                    <h4>
                      Statement {stmtPreview.period_start.slice(0, 7)} — {stmtPreview.account_number}
                    </h4>
                    <dl className="screen-facts">
                      <div>
                        <dt>Opening</dt>
                        <dd>{fmtMoney(stmtPreview.opening_balance)}</dd>
                      </div>
                      <div>
                        <dt>Charges</dt>
                        <dd>{fmtMoney(stmtPreview.charges_total)}</dd>
                      </div>
                      <div>
                        <dt>Payments</dt>
                        <dd>{fmtMoney(stmtPreview.payments_total)}</dd>
                      </div>
                      <div>
                        <dt>Finance charges</dt>
                        <dd>{fmtMoney(stmtPreview.finance_charge_total)}</dd>
                      </div>
                      <div>
                        <dt>Closing</dt>
                        <dd>{fmtMoney(stmtPreview.closing_balance)}</dd>
                      </div>
                      <div>
                        <dt>Aging (current / 31–60 / 61–90 / 91–120 / 120+)</dt>
                        <dd>
                          {[
                            stmtPreview.aging.current,
                            stmtPreview.aging.days_31_60,
                            stmtPreview.aging.days_61_90,
                            stmtPreview.aging.days_91_120,
                            stmtPreview.aging.over_120,
                          ]
                            .map((m) => fmtMoney(m))
                            .join(' / ')}
                        </dd>
                      </div>
                    </dl>
                    {stmtPreview.lines.length === 0 ? (
                      <p className="screen-empty">No ledger lines in this period.</p>
                    ) : (
                      <table className="screen-table">
                        <thead>
                          <tr>
                            <th>Date</th>
                            <th>Type</th>
                            <th className="num">Amount</th>
                            <th>Due</th>
                          </tr>
                        </thead>
                        <tbody>
                          {stmtPreview.lines.map((line) => (
                            <tr key={line.entry_id}>
                              <td>{line.entry_date}</td>
                              <td>{line.entry_type}</td>
                              <td className="num">{fmtMoney(line.amount)}</td>
                              <td>{line.due_date ?? '—'}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    )}
                    <div className="screen-actions">
                      <button type="button" className="screen-btn" onClick={() => void doEmailStatement()}>
                        Email statement
                      </button>
                      <button type="button" className="screen-btn" onClick={() => setStmtPreview(null)}>
                        Close preview
                      </button>
                    </div>
                    <p className="screen-note">
                      Email opens a compose window in your mail app with the statement totals — attach
                      the downloaded statement PDF yourself; mail links cannot attach files.
                    </p>
                  </div>
                )}
              </div>

              <div className="screen-sub">
                <h4>Finance charges</h4>
                <p className="screen-note">
                  Monthly late charge on overdue balances (31+ days past due, plus any grace
                  days). Preview first — the run posts one ledger entry per overdue account and
                  is idempotent per month, so re-running the same month posts nothing new.
                  Charges land on statements and in aging.
                </p>
                <div className="screen-form-row">
                  <label>
                    As of
                    <input
                      type="date"
                      className="screen-input"
                      value={fcAsOf}
                      disabled={fcRunning}
                      aria-label="Finance charge as-of date"
                      onChange={(e) => setFcAsOf(e.target.value)}
                    />
                  </label>
                  {userRole === 'Manager' || userRole === 'Admin' ? (
                    <>
                      <button
                        type="button"
                        className="screen-btn"
                        disabled={fcRunning || !fcAsOf}
                        onClick={() => void doPreviewFinanceCharges()}
                      >
                        {fcRunning ? 'Working…' : 'Preview'}
                      </button>
                      <button
                        type="button"
                        className="screen-btn screen-btn-primary"
                        disabled={fcRunning || !fcAsOf}
                        onClick={() => void doRunFinanceCharges()}
                      >
                        Run finance charges
                      </button>
                    </>
                  ) : (
                    <span className="screen-note">
                      Finance-charge runs need a Manager or Admin sign-in.
                    </span>
                  )}
                </div>
                {fcPreview && (
                  <div className="screen-panel">
                    <h4>Preview as of {fcAsOf}</h4>
                    {fcPreview.length === 0 ? (
                      <p className="screen-empty">No charge accounts.</p>
                    ) : (
                      <table className="screen-table">
                        <thead>
                          <tr>
                            <th>Account</th>
                            <th className="num">Overdue</th>
                            <th className="num">Rate %</th>
                            <th className="num">Charge</th>
                            <th>Result</th>
                          </tr>
                        </thead>
                        <tbody>
                          {fcPreview.map((p) => (
                            <tr key={p.customer_id}>
                              <td className="mono">{p.account_number}</td>
                              <td className="num">{fmtMoney(p.overdue_balance)}</td>
                              <td className="num">{p.rate_pct}</td>
                              <td className="num">{fmtMoney(p.amount)}</td>
                              <td>{p.skipped_reason ?? 'Would post'}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    )}
                    <p className="screen-note">Preview only — nothing is posted until you run it.</p>
                  </div>
                )}
                {fcJournal.length > 0 && (
                  <>
                    <h4>Journal — {fcAsOf.slice(0, 7)}</h4>
                    <table className="screen-table">
                      <thead>
                        <tr>
                          <th>Assessed</th>
                          <th>Account</th>
                          <th className="num">Charge</th>
                        </tr>
                      </thead>
                      <tbody>
                        {fcJournal.map((j) => (
                          <tr key={j.entry_id}>
                            <td>{j.assessed_on}</td>
                            <td className="mono">{j.account_number}</td>
                            <td className="num">{fmtMoney(j.amount)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </>
                )}
                <h4>Store defaults</h4>
                <div className="screen-form-row">
                  <label>
                    Default rate % / month
                    <input
                      type="text"
                      inputMode="decimal"
                      className="screen-input"
                      value={fcRate}
                      placeholder="1.5"
                      disabled={busy}
                      aria-label="Default finance-charge rate percent per month"
                      onChange={(e) => setFcRate(e.target.value)}
                    />
                  </label>
                  <label>
                    Grace days
                    <input
                      type="text"
                      inputMode="numeric"
                      className="screen-input"
                      value={fcGrace}
                      placeholder="0"
                      disabled={busy}
                      aria-label="Finance-charge grace days"
                      onChange={(e) => setFcGrace(e.target.value)}
                    />
                  </label>
                  <label>
                    Minimum balance
                    <input
                      type="text"
                      inputMode="decimal"
                      className="screen-input"
                      value={fcMinBalance}
                      placeholder="0.00"
                      disabled={busy}
                      aria-label="Minimum overdue balance for a finance charge"
                      onChange={(e) => setFcMinBalance(e.target.value)}
                    />
                  </label>
                  <label>
                    Minimum assessment
                    <input
                      type="text"
                      inputMode="decimal"
                      className="screen-input"
                      value={fcMinAssessment}
                      placeholder="0.00"
                      disabled={busy}
                      aria-label="Minimum finance charge to post"
                      onChange={(e) => setFcMinAssessment(e.target.value)}
                    />
                  </label>
                </div>
                <div className="screen-form-row">
                  <label>
                    Description
                    <input
                      type="text"
                      className="screen-input"
                      value={fcDescription}
                      placeholder="Finance charge on overdue balances"
                      disabled={busy}
                      aria-label="Finance-charge description"
                      onChange={(e) => setFcDescription(e.target.value)}
                    />
                  </label>
                  <button
                    type="button"
                    className="screen-btn screen-btn-primary"
                    disabled={busy}
                    onClick={() => void doSaveFinanceChargeSettings()}
                  >
                    Save defaults
                  </button>
                </div>
                <p className="screen-note">
                  Blank means the built-in default (1.5% / month, no grace days, no minimums).
                  An account&apos;s own rate wins over the store default; a rate of 0 exempts that
                  account. The monthly job on the 1st uses these defaults too. Saving needs an
                  Admin sign-in.
                </p>
              </div>
            </>
          )}
        </div>
      </div>

      {applyPaymentOpen && selected && (
        <ApplyPaymentModal
          customer={selected}
          onClose={() => setApplyPaymentOpen(false)}
          onPosted={(posted) => void handlePaymentPosted(posted)}
          onToast={onToast}
        />
      )}
      {formMode && (
        <CustomerFormModal
          customer={formMode === 'edit' ? selected : null}
          levels={levels}
          userRole={userRole}
          onSaved={(saved, created) => {
            setFormMode(null)
            selectCustomer(saved)
            void loadCustomers(query)
            void loadAr()
            onToast(
              created
                ? `Customer ${displayName(saved)} (${saved.account_number}) created.`
                : `Customer ${displayName(saved)} (${saved.account_number}) updated.`,
            )
          }}
          onClose={() => setFormMode(null)}
        />
      )}
      {historyOpen && selected && (
        <HistoryModal
          customer={selected}
          onReprint={(inv) => {
            setHistoryOpen(false)
            setInvoice({ data: inv, reprint: true })
          }}
          onClose={() => setHistoryOpen(false)}
          onToast={onToast}
        />
      )}
      {invoice && (
        <InvoiceView
          invoice={invoice.data}
          reprint={invoice.reprint}
          autoEmail={false}
          onClose={() => setInvoice(null)}
          onNewSale={() => setInvoice(null)}
          onToast={onToast}
        />
      )}
    </section>
  )
}
