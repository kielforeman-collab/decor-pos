// Reports — operational & BI reports: daily usage, low stock,
// PaintCare / Eco remittance (with CSV download), ad-hoc transaction
// inquiry, credit-hold list, scheduled email outbox, and accounting journal exports
// (QuickBooks / Xero CSV + IIF) with queued-mail sending.

import { useCallback, useEffect, useState } from 'react'
import {
  getAccountingExport,
  getCreditHoldCsv,
  getCreditHoldReport,
  getDailyUsageReport,
  getEcoRemittance,
  getEcoRemittanceCsv,
  getLowStockReport,
  getSlowStockCsv,
  getSlowStockReport,
  listEmailOutbox,
  runInquiry,
  sendQueuedMail,
} from '../backofficeApi'
import type {
  AccountingExportFormat,
  AccountingJournal,
} from '../backofficeApi'
import type {
  CreditHoldReport,
  DailyUsageReport,
  EcoRemittanceReport,
  EmailDelivery,
  InquiryRow,
  LowStockReport,
  SlowStockReport,
} from '../backofficeTypes'
import { fmtMoney, fmtQty } from '../types'

type ReportTab = 'daily' | 'eco' | 'inquiry' | 'outbox' | 'accounting' | 'slow-stock' | 'credit-hold'

const ACCOUNTING_JOURNALS: [AccountingJournal, string][] = [
  ['daily-sales', 'Daily sales'],
  ['tax', 'Tax collected'],
  ['ar-payments', 'AR payments'],
  ['cogs', 'COGS'],
]

function today(): string {
  return new Date().toISOString().slice(0, 10)
}

function monthStart(): string {
  return `${today().slice(0, 7)}-01`
}

export default function ReportsScreen({
  storeId,
  onToast,
}: {
  storeId: string | null
  onToast: (msg: string) => void
}) {
  const [tab, setTab] = useState<ReportTab>('daily')
  const [date, setDate] = useState(today())
  const [start, setStart] = useState(monthStart())
  const [end, setEnd] = useState(today())
  const [docType, setDocType] = useState('')
  const [customerId, setCustomerId] = useState('')
  const [productId, setProductId] = useState('')
  const [journal, setJournal] = useState<AccountingJournal>('daily-sales')
  const [exportFormat, setExportFormat] = useState<AccountingExportFormat>('csv')
  const [asOf, setAsOf] = useState(today())
  const [slowMonths, setSlowMonths] = useState(6)
  const [deadMonths, setDeadMonths] = useState(12)

  const [daily, setDaily] = useState<DailyUsageReport | null>(null)
  const [lowStock, setLowStock] = useState<LowStockReport | null>(null)
  const [eco, setEco] = useState<EcoRemittanceReport | null>(null)
  const [inquiryRows, setInquiryRows] = useState<InquiryRow[]>([])
  const [outbox, setOutbox] = useState<EmailDelivery[]>([])
  const [slowStock, setSlowStock] = useState<SlowStockReport | null>(null)
  const [creditHold, setCreditHold] = useState<CreditHoldReport | null>(null)

  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const loadDaily = useCallback(async () => {
    setLoading(true)
    setError(null)
    try {
      const [d, l] = await Promise.all([getDailyUsageReport(date), getLowStockReport(date)])
      setDaily(d)
      setLowStock(l)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [date])

  const loadEco = useCallback(async () => {
    setLoading(true)
    setError(null)
    try {
      setEco(await getEcoRemittance(start, end))
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [start, end])

  const loadInquiry = useCallback(async () => {
    if (!storeId) return
    setLoading(true)
    setError(null)
    try {
      setInquiryRows(
        await runInquiry({
          storeId,
          start,
          end,
          docType: docType || undefined,
          customerId: customerId.trim() || undefined,
          productId: productId.trim() || undefined,
        }),
      )
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [storeId, start, end, docType, customerId, productId])

  const loadOutbox = useCallback(async () => {
    setLoading(true)
    setError(null)
    try {
      setOutbox(await listEmailOutbox())
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [])

  const loadSlowStock = useCallback(async () => {
    if (!storeId) return
    setLoading(true)
    setError(null)
    try {
      setSlowStock(
        await getSlowStockReport({
          storeId,
          asOf,
          slowMonths,
          deadMonths,
        }),
      )
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [storeId, asOf, slowMonths, deadMonths])

  const loadCreditHold = useCallback(async () => {
    setLoading(true)
    setError(null)
    try {
      setCreditHold(await getCreditHoldReport({ asOf }))
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [asOf])

  useEffect(() => {
    if (tab === 'daily') void loadDaily()
    else if (tab === 'eco') void loadEco()
    else if (tab === 'inquiry') void loadInquiry()
    else if (tab === 'slow-stock') void loadSlowStock()
    else if (tab === 'credit-hold') void loadCreditHold()
    else void loadOutbox()
  }, [tab, loadDaily, loadEco, loadInquiry, loadSlowStock, loadCreditHold, loadOutbox])

  async function downloadSlowStockCsv() {
    if (!storeId) return
    setError(null)
    try {
      const csv = await getSlowStockCsv({ storeId, asOf, slowMonths, deadMonths })
      const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `slow-stock-${asOf}.csv`
      a.click()
      URL.revokeObjectURL(url)
      onToast('Slow-moving stock CSV downloaded.')
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  async function downloadCreditHoldCsv() {
    setError(null)
    try {
      const csv = await getCreditHoldCsv({ asOf })
      const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `credit-hold-${asOf}.csv`
      a.click()
      URL.revokeObjectURL(url)
      onToast('Credit-hold CSV downloaded.')
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  async function downloadEcoCsv() {
    setError(null)
    try {
      const csv = await getEcoRemittanceCsv(start, end)
      const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `eco-remittance-${start}-to-${end}.csv`
      a.click()
      URL.revokeObjectURL(url)
      onToast('Eco remittance CSV downloaded.')
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  async function downloadAccountingExport() {
    setError(null)
    try {
      const body = await getAccountingExport({
        journal,
        format: exportFormat,
        storeId: storeId ?? undefined,
        start,
        end,
      })
      const blob = new Blob([body], {
        type: exportFormat === 'csv' ? 'text/csv;charset=utf-8' : 'text/plain;charset=utf-8',
      })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `${journal}-${start}-to-${end}.${exportFormat}`
      a.click()
      URL.revokeObjectURL(url)
      onToast(`Accounting export (${journal}, ${exportFormat.toUpperCase()}) downloaded.`)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  async function handleSendQueuedMail() {
    setError(null)
    setLoading(true)
    try {
      const summary = await sendQueuedMail()
      if (!summary.smtp_configured) {
        onToast(`SMTP not configured — ${summary.total - summary.skipped} deliverable(s) left queued.`)
      } else if (summary.failed.length > 0) {
        setError(
          `${summary.failed.length} of ${summary.total} deliveries failed: ${summary.failed.map((f) => `${f.file_name} (${f.reason})`).join('; ')}`,
        )
      } else {
        onToast(`Sent ${summary.sent} queued email(s).`)
      }
      await loadOutbox()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }

  return (
    <section className="screen" aria-label="Reports">
      <div className="screen-head">
        <h2>Reports</h2>
        <div className="screen-tabs" role="tablist">
          {(
            [
              ['daily', 'Daily & low stock'],
              ['eco', 'PaintCare / Eco'],
              ['slow-stock', 'Slow-moving stock'],
              ['credit-hold', 'Credit hold'],
              ['inquiry', 'Ad-hoc inquiry'],
              ['outbox', 'Email outbox'],
              ['accounting', 'Accounting export'],
            ] as [ReportTab, string][]
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={tab === id}
              className={tab === id ? 'active' : ''}
              onClick={() => setTab(id)}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>✕</button>
        </div>
      )}

      {tab === 'daily' && (
        <>
          <div className="screen-form-row">
            <label>
              Report date
              <input type="date" className="screen-input" value={date} onChange={(e) => setDate(e.target.value)} />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" disabled={loading} onClick={() => void loadDaily()}>
              {loading ? 'Loading…' : 'Load'}
            </button>
          </div>
          <div className="screen-split">
            <div className="screen-panel">
              <h3>Daily usage</h3>
              {daily ? (
                <pre className="screen-pre">{JSON.stringify(daily, null, 2)}</pre>
              ) : (
                <p className="screen-empty">No daily usage loaded.</p>
              )}
            </div>
            <div className="screen-panel">
              <h3>Low stock</h3>
              {lowStock ? (
                <pre className="screen-pre">{JSON.stringify(lowStock, null, 2)}</pre>
              ) : (
                <p className="screen-empty">No low-stock report loaded.</p>
              )}
            </div>
          </div>
        </>
      )}

      {tab === 'eco' && (
        <div className="screen-panel">
          <h3>PaintCare / Eco remittance</h3>
          <div className="screen-form-row">
            <label>
              Start
              <input type="date" className="screen-input" value={start} onChange={(e) => setStart(e.target.value)} />
            </label>
            <label>
              End
              <input type="date" className="screen-input" value={end} onChange={(e) => setEnd(e.target.value)} />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" disabled={loading} onClick={() => void loadEco()}>
              Load
            </button>
            <button type="button" className="screen-btn" onClick={() => void downloadEcoCsv()}>
              Download CSV
            </button>
          </div>
          {!eco || eco.rows.length === 0 ? (
            <p className="screen-empty">No eco-fee transactions in this range.</p>
          ) : (
            <>
              <p className="screen-meta">Total eco fees: <strong>{fmtMoney(eco.total)}</strong></p>
              <table className="screen-table">
                <thead>
                  <tr>
                    <th>Jurisdiction</th>
                    <th>Store</th>
                    <th>Category</th>
                    <th className="num">Txns</th>
                    <th className="num">Units</th>
                    <th className="num">Total</th>
                  </tr>
                </thead>
                <tbody>
                  {eco.rows.map((r, idx) => (
                    <tr key={`${r.store_id}-${r.eco_fee_category ?? 'none'}-${idx}`}>
                      <td>{r.country_code}-{r.region_code}</td>
                      <td className="mono">{r.store_code}</td>
                      <td>{r.eco_fee_category ?? '—'}</td>
                      <td className="num">{r.transaction_count}</td>
                      <td className="num">{fmtQty(r.units)}</td>
                      <td className="num">{fmtMoney(r.eco_fee_total)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </>
          )}
        </div>
      )}

      {tab === 'slow-stock' && (
        <div className="screen-panel">
          <h3>Slow-moving stock &amp; inventory turns</h3>
          <div className="screen-form-row">
            <label>
              As of
              <input type="date" className="screen-input" value={asOf} onChange={(e) => setAsOf(e.target.value)} />
            </label>
            <label>
              Slow after (months)
              <input
                type="number"
                min={1}
                max={119}
                className="screen-input"
                value={slowMonths}
                onChange={(e) => setSlowMonths(Number(e.target.value))}
              />
            </label>
            <label>
              Dead after (months)
              <input
                type="number"
                min={2}
                max={120}
                className="screen-input"
                value={deadMonths}
                onChange={(e) => setDeadMonths(Number(e.target.value))}
              />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" disabled={loading || !storeId} onClick={() => void loadSlowStock()}>
              {loading ? 'Loading…' : 'Load'}
            </button>
            <button type="button" className="screen-btn" disabled={!slowStock} onClick={() => void downloadSlowStockCsv()}>
              Download CSV
            </button>
          </div>
          {!storeId ? (
            <p className="screen-empty">Select a store to run this report.</p>
          ) : !slowStock ? (
            <p className="screen-empty">No slow-moving stock report loaded.</p>
          ) : (
            <>
              <p className="screen-meta">
                {slowStock.summary.dead_count} dead ({fmtMoney(slowStock.summary.dead_value)} tied up)
                {' · '}
                {slowStock.summary.slow_count} slow ({fmtMoney(slowStock.summary.slow_value)})
                {' · '}
                {fmtMoney(slowStock.summary.total_on_hand_value)} on hand
                {' · '}
                overall turns {slowStock.summary.overall_turns_12m === null ? '—' : `${Number(slowStock.summary.overall_turns_12m).toFixed(2)}x`} (trailing 12 months)
              </p>
              <h3>Dead &amp; slow stock</h3>
              {slowStock.slow_stock.length === 0 ? (
                <p className="screen-empty">Nothing has sat unsold past the slow threshold.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>SKU</th>
                      <th>Name</th>
                      <th>Status</th>
                      <th>Last sale</th>
                      <th className="num">Days unsold</th>
                      <th className="num">On hand</th>
                      <th className="num">Value</th>
                      <th className="num">Turns (12m)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {slowStock.slow_stock.map((r) => (
                      <tr key={r.product_id}>
                        <td className="mono">{r.sku}</td>
                        <td>{r.name}</td>
                        <td>{r.status === 'dead' ? 'Dead' : 'Slow'}</td>
                        <td className="mono">{r.last_sale_date ?? 'never'}</td>
                        <td className="num">{r.days_since_last_sale ?? '—'}</td>
                        <td className="num">{fmtQty(r.on_hand)}</td>
                        <td className="num">{fmtMoney(r.on_hand_value)}</td>
                        <td className="num">{r.turns_12m === null ? '—' : `${Number(r.turns_12m).toFixed(2)}x`}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <h3>Inventory turns — all stocked lines (slowest first)</h3>
              {slowStock.turns.length === 0 ? (
                <p className="screen-empty">No stock on hand.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>SKU</th>
                      <th>Name</th>
                      <th className="num">On hand</th>
                      <th className="num">Value</th>
                      <th className="num">Sold (12m)</th>
                      <th className="num">Revenue (12m)</th>
                      <th className="num">COGS (12m)</th>
                      <th className="num">Turns (12m)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {slowStock.turns.map((r) => (
                      <tr key={r.product_id}>
                        <td className="mono">{r.sku}</td>
                        <td>{r.name}</td>
                        <td className="num">{fmtQty(r.on_hand)}</td>
                        <td className="num">{fmtMoney(r.on_hand_value)}</td>
                        <td className="num">{fmtQty(r.qty_sold_12m)}</td>
                        <td className="num">{fmtMoney(r.revenue_12m)}</td>
                        <td className="num">{fmtMoney(r.cogs_12m)}</td>
                        <td className="num">{r.turns_12m === null ? '—' : `${Number(r.turns_12m).toFixed(2)}x`}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </>
          )}
        </div>
      )}

      {tab === 'credit-hold' && (
        <div className="screen-panel">
          <h3>Customers on credit hold</h3>
          <div className="screen-form-row">
            <label>
              As of
              <input type="date" className="screen-input" value={asOf} onChange={(e) => setAsOf(e.target.value)} />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" disabled={loading} onClick={() => void loadCreditHold()}>
              {loading ? 'Loading…' : 'Load'}
            </button>
            <button type="button" className="screen-btn" disabled={!creditHold} onClick={() => void downloadCreditHoldCsv()}>
              Download CSV
            </button>
          </div>
          {!creditHold ? (
            <p className="screen-empty">No credit-hold report loaded.</p>
          ) : (
            <>
              <p className="screen-meta">
                {creditHold.summary.count} on hold
                {' · '}
                total balance {fmtMoney(creditHold.summary.total_balance)}
                {' · '}
                total overdue {fmtMoney(creditHold.summary.total_overdue)}
              </p>
              {creditHold.customers.length === 0 ? (
                <p className="screen-empty">No customers are on credit hold.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>Account</th>
                      <th>Customer</th>
                      <th className="num">Balance</th>
                      <th className="num">Overdue</th>
                      <th>Oldest due</th>
                      <th className="num">Limit</th>
                      <th className="num">Available</th>
                      <th>Contact</th>
                    </tr>
                  </thead>
                  <tbody>
                    {creditHold.customers.map((r) => (
                      <tr key={r.customer_id}>
                        <td className="mono">{r.account_number}</td>
                        <td>
                          {r.company_name ??
                            ([r.first_name, r.last_name].filter(Boolean).join(' ') || '—')}
                        </td>
                        <td className="num">{fmtMoney(r.balance)}</td>
                        <td className="num">{fmtMoney(r.overdue)}</td>
                        <td className="mono">{r.oldest_due_date ?? '—'}</td>
                        <td className="num">{fmtMoney(r.credit_limit)}</td>
                        <td className="num">{fmtMoney(r.available_credit)}</td>
                        <td>{[r.email, r.phone].filter(Boolean).join(' · ') || '—'}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <p className="screen-meta">
                Balance is the ledger sum (a credit balance is negative); overdue is allocation-aware, so
                unallocated payments can leave overdue above the balance. Available credit is informational
                while the hold stands — charging is blocked.
              </p>
            </>
          )}
        </div>
      )}

      {tab === 'inquiry' && (
        <div className="screen-panel">
          <h3>Ad-hoc transaction inquiry</h3>
          <div className="screen-form-row">
            <label>
              Start
              <input type="date" className="screen-input" value={start} onChange={(e) => setStart(e.target.value)} />
            </label>
            <label>
              End
              <input type="date" className="screen-input" value={end} onChange={(e) => setEnd(e.target.value)} />
            </label>
            <label>
              Doc type
              <select className="screen-input" value={docType} onChange={(e) => setDocType(e.target.value)}>
                <option value="">All</option>
                <option value="sale">Sale</option>
                <option value="return">Return</option>
                <option value="quote">Quote</option>
                <option value="layaway">Layaway</option>
              </select>
            </label>
            <label>
              Customer UUID (optional)
              <input className="screen-input mono" value={customerId} onChange={(e) => setCustomerId(e.target.value)} placeholder="UUID" />
            </label>
            <label>
              Product UUID (optional)
              <input className="screen-input mono" value={productId} onChange={(e) => setProductId(e.target.value)} placeholder="UUID" />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" disabled={loading} onClick={() => void loadInquiry()}>
              Run inquiry
            </button>
          </div>
          {inquiryRows.length === 0 ? (
            <p className="screen-empty">No matching transactions.</p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>Doc #</th>
                  <th>Type</th>
                  <th>Status</th>
                  <th>Date</th>
                  <th className="num">Lines</th>
                  <th className="num">Grand total</th>
                </tr>
              </thead>
              <tbody>
                {inquiryRows.map((r) => (
                  <tr key={r.transaction_id}>
                    <td className="mono">{r.doc_number}</td>
                    <td>{r.doc_type}</td>
                    <td>{r.status}</td>
                    <td className="mono">{r.created_at.slice(0, 19).replace('T', ' ')}</td>
                    <td className="num">{r.line_count}</td>
                    <td className="num">{fmtMoney(r.grand_total)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      )}

      {tab === 'outbox' && (
        <div className="screen-panel">
          <h3>Scheduled email outbox ({outbox.length})</h3>
          <div className="screen-form-row">
            <button
              type="button"
              className="screen-btn screen-btn-primary"
              disabled={loading}
              onClick={() => void handleSendQueuedMail()}
            >
              {loading ? 'Sending…' : 'Send queued mail'}
            </button>
            <span className="screen-meta">
              Sends queued entries over SMTP when configured (RP_SMTP_*); otherwise reports them left queued.
            </span>
          </div>
          {outbox.length === 0 ? (
            <p className="screen-empty">No scheduled email deliveries recorded.</p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>Report</th>
                  <th>Recipient</th>
                  <th>Subject</th>
                  <th>File</th>
                  <th>Status</th>
                  <th>Sent</th>
                  <th>Error</th>
                  <th>Created</th>
                </tr>
              </thead>
              <tbody>
                {outbox.map((m) => (
                  <tr key={m.id}>
                    <td>{m.report_kind}</td>
                    <td>{m.recipient}</td>
                    <td>{m.subject}</td>
                    <td className="mono">{m.file_name}</td>
                    <td>{m.status}</td>
                    <td className="mono">{m.sent_at ? m.sent_at.slice(0, 19).replace('T', ' ') : '—'}</td>
                    <td>{m.error ?? '—'}</td>
                    <td className="mono">{m.created_at.slice(0, 19).replace('T', ' ')}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      )}

      {tab === 'accounting' && (
        <div className="screen-panel">
          <h3>Accounting export (QuickBooks / Xero)</h3>
          <div className="screen-form-row">
            <label>
              Journal
              <select
                className="screen-input"
                value={journal}
                onChange={(e) => setJournal(e.target.value as AccountingJournal)}
              >
                {ACCOUNTING_JOURNALS.map(([id, label]) => (
                  <option key={id} value={id}>
                    {label}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Format
              <select
                className="screen-input"
                value={exportFormat}
                onChange={(e) => setExportFormat(e.target.value as AccountingExportFormat)}
              >
                <option value="csv">CSV</option>
                <option value="iif">QuickBooks IIF</option>
              </select>
            </label>
            <label>
              Start
              <input type="date" className="screen-input" value={start} onChange={(e) => setStart(e.target.value)} />
            </label>
            <label>
              End
              <input type="date" className="screen-input" value={end} onChange={(e) => setEnd(e.target.value)} />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" disabled={loading} onClick={() => void downloadAccountingExport()}>
              Download
            </button>
          </div>
          <p className="screen-meta">
            Daily sales and tax are balanced per-day journals (debits = credits); AR payments export the AR ledger&apos;s
            payment entries; COGS values sale / return stock moves at unit cost. The tax journal is the tax-collected slice of
            the daily-sales journal — post one or the other, never both.
          </p>
        </div>
      )}
    </section>
  )
}
