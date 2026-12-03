import { useCallback, useEffect, useState } from 'react'
import {
  commissionReport,
  createSalesperson,
  createSpiffRule,
  listSalespeople,
  listSpiffAccruals,
  listSpiffRules,
  payCommission,
  updateSalesperson,
  updateSpiffRule,
} from '../api'
import type {
  CommissionReport as CommissionReportData,
  Salesperson,
  SalespersonCommission,
  SpiffAccrual,
  SpiffRuleView,
} from '../types'

function todayStr(): string {
  return new Date().toISOString().slice(0, 10)
}

function monthStartStr(): string {
  const d = new Date()
  return `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, '0')}-01`
}

export default function CommissionScreen({
  onToast,
}: {
  onToast: (msg: string) => void
}) {
  const [tab, setTab] = useState<'report' | 'salespeople' | 'spiffs' | 'inquiry'>('report')
  const [start, setStart] = useState(monthStartStr())
  const [end, setEnd] = useState(todayStr())
  const [report, setReport] = useState<CommissionReportData | null>(null)
  const [salespeople, setSalespeople] = useState<Salesperson[]>([])
  const [rules, setRules] = useState<SpiffRuleView[]>([])
  const [accruals, setAccruals] = useState<SpiffAccrual[]>([])
  const [accrualRep, setAccrualRep] = useState('')
  const [accrualStatus, setAccrualStatus] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  // Pay form: one amount input per rep, keyed by rep id.
  const [payAmounts, setPayAmounts] = useState<Record<string, string>>({})
  // Salesperson form.
  const [newName, setNewName] = useState('')
  const [newEmail, setNewEmail] = useState('')
  const [newRate, setNewRate] = useState('5')
  // Spiff form.
  const [spiffDesc, setSpiffDesc] = useState('')
  const [spiffType, setSpiffType] = useState('per_unit')
  const [spiffAmount, setSpiffAmount] = useState('2')
  const [spiffProduct, setSpiffProduct] = useState('')
  const [spiffStart, setSpiffStart] = useState(monthStartStr())
  const [spiffEnd, setSpiffEnd] = useState(todayStr())
  const [spiffParticipants, setSpiffParticipants] = useState<string[]>([])

  const fail = (e: unknown) => setError(e instanceof Error ? e.message : String(e))

  const loadReport = useCallback(async () => {
    try {
      setReport(await commissionReport(start, end))
    } catch (e) {
      fail(e)
    }
  }, [start, end])

  const loadDirectory = useCallback(async () => {
    try {
      setSalespeople(await listSalespeople(true))
      setRules(await listSpiffRules(true))
    } catch (e) {
      fail(e)
    }
  }, [])

  const loadAccruals = useCallback(async () => {
    try {
      setAccruals(await listSpiffAccruals(accrualRep || null, accrualStatus || null))
    } catch (e) {
      fail(e)
    }
  }, [accrualRep, accrualStatus])

  useEffect(() => {
    void loadDirectory()
  }, [loadDirectory])
  useEffect(() => {
    void loadReport()
  }, [loadReport])
  useEffect(() => {
    void loadAccruals()
  }, [loadAccruals])

  const repName = (id: string) => salespeople.find((r) => r.id === id)?.display_name ?? id
  const ruleDesc = (id: string) => rules.find((r) => r.id === id)?.description ?? id

  async function doPay(row: SalespersonCommission) {
    const raw = payAmounts[row.salesperson_id] ?? row.unpaid
    if (Number(raw) <= 0) {
      setError('Payment amount must be greater than zero.')
      return
    }
    setBusy(true)
    setError(null)
    try {
      const res = await payCommission({
        salesperson_id: row.salesperson_id,
        period_start: start,
        period_end: end,
        amount: raw,
      })
      onToast(`Paid $${res.payment.amount} to ${row.display_name} — unpaid now $${res.row.unpaid}.`)
      setPayAmounts((prev) => ({ ...prev, [row.salesperson_id]: '' }))
      await loadReport()
      await loadAccruals()
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doAddSalesperson() {
    if (!newName.trim()) {
      setError('A salesperson needs a name.')
      return
    }
    setBusy(true)
    setError(null)
    try {
      await createSalesperson({ display_name: newName, email: newEmail || null, commission_rate_pct: newRate })
      setNewName('')
      setNewEmail('')
      setNewRate('5')
      onToast('Salesperson added.')
      await loadDirectory()
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doToggleRep(rep: Salesperson) {
    setBusy(true)
    setError(null)
    try {
      await updateSalesperson(rep.id, { active: !rep.active })
      await loadDirectory()
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doAddSpiff() {
    if (!spiffDesc.trim()) {
      setError('A spiff rule needs a description.')
      return
    }
    setBusy(true)
    setError(null)
    try {
      await createSpiffRule({
        description: spiffDesc,
        spiff_type: spiffType,
        amount: spiffAmount,
        product_id: spiffProduct.trim() || null,
        start_date: spiffStart,
        end_date: spiffEnd,
        participant_ids: spiffParticipants,
      })
      setSpiffDesc('')
      setSpiffAmount('2')
      setSpiffProduct('')
      setSpiffParticipants([])
      onToast('Spiff rule added.')
      await loadDirectory()
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  async function doToggleRule(rule: SpiffRuleView) {
    setBusy(true)
    setError(null)
    try {
      await updateSpiffRule(rule.id, { active: !rule.active })
      await loadDirectory()
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="screen">
      <div className="screen-head">
        <h2>Spiffs &amp; commission</h2>
        <p className="screen-meta">
          Reps, per-item bonuses, and the commission report — the paint trade&apos;s spiff
          tables, from the old Decor Enterprise app.
        </p>
      </div>
      {error && <div className="screen-empty">{error}</div>}
      <div className="screen-tabs" role="tablist">
        {(
          [
            ['report', 'Commission report'],
            ['salespeople', 'Salespeople'],
            ['spiffs', 'Spiff rules'],
            ['inquiry', 'Spiff inquiry'],
          ] as const
        ).map(([key, label]) => (
          <button
            key={key}
            type="button"
            role="tab"
            aria-selected={tab === key}
            className={`screen-btn${tab === key ? ' screen-btn-primary' : ''}`}
            onClick={() => setTab(key)}
          >
            {label}
          </button>
        ))}
      </div>

      {tab === 'report' && (
        <div className="screen-panel">
          <div className="screen-form-row">
            <label>
              From
              <input className="screen-input" type="date" value={start} onChange={(e) => setStart(e.target.value)} />
            </label>
            <label>
              To
              <input className="screen-input" type="date" value={end} onChange={(e) => setEnd(e.target.value)} />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" onClick={() => void loadReport()} disabled={busy}>
              Run report
            </button>
          </div>
          {!report ? (
            <p className="screen-empty">No report yet.</p>
          ) : report.rows.length === 0 ? (
            <p className="screen-empty">No salespeople yet — add one under the Salespeople tab.</p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>Rep</th>
                  <th className="num">Net sales</th>
                  <th className="num">Rate</th>
                  <th className="num">Commission</th>
                  <th className="num">Spiffs</th>
                  <th className="num">Paid</th>
                  <th className="num">Unpaid</th>
                  <th>Pay</th>
                </tr>
              </thead>
              <tbody>
                {report.rows.map((row) => (
                  <tr key={row.salesperson_id}>
                    <td>
                      {row.display_name}
                      {row.by_customer.length > 0 && (
                        <div className="screen-meta">
                          {row.by_customer.slice(0, 3).map((c) => `${c.customer_name} $${c.net_sales}`).join(' · ')}
                          {row.by_customer.length > 3 && ` · +${row.by_customer.length - 3} more`}
                        </div>
                      )}
                    </td>
                    <td className="num mono">${row.net_sales}</td>
                    <td className="num mono">{row.commission_rate_pct}%</td>
                    <td className="num mono">${row.commission_due}</td>
                    <td className="num mono">
                      ${row.spiffs_accrued}
                      {Number(row.spiffs_paid) > 0 && <span className="screen-meta"> (${row.spiffs_paid} paid)</span>}
                    </td>
                    <td className="num mono">${row.paid_total}</td>
                    <td className="num mono">${row.unpaid}</td>
                    <td>
                      <div className="screen-form-row">
                        <input
                          className="screen-input screen-qty mono"
                          inputMode="decimal"
                          aria-label={`Payment amount for ${row.display_name}`}
                          value={payAmounts[row.salesperson_id] ?? row.unpaid}
                          onChange={(e) =>
                            setPayAmounts((prev) => ({ ...prev, [row.salesperson_id]: e.target.value }))
                          }
                        />
                        <button
                          type="button"
                          className="screen-btn screen-btn-primary"
                          disabled={busy || Number(row.unpaid) <= 0}
                          onClick={() => void doPay(row)}
                        >
                          Pay
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <p className="screen-meta">
            Net sales are completed sales less returns (line totals, tax and eco fees excluded).
            Commission is the rep&apos;s rate on net sales; spiffs are the per-item bonuses
            accrued on their sales. A payment never exceeds the unpaid balance, and it covers
            accrued spiffs first.
          </p>
        </div>
      )}

      {tab === 'salespeople' && (
        <div className="screen-panel">
          <div className="screen-form-row">
            <label>
              Name
              <input className="screen-input" value={newName} onChange={(e) => setNewName(e.target.value)} placeholder="Ada Lovelace" />
            </label>
            <label>
              Email
              <input className="screen-input" value={newEmail} onChange={(e) => setNewEmail(e.target.value)} placeholder="ada@example.invalid" />
            </label>
            <label>
              Commission %
              <input className="screen-input screen-qty mono" inputMode="decimal" value={newRate} onChange={(e) => setNewRate(e.target.value)} />
            </label>
            <button type="button" className="screen-btn screen-btn-primary" onClick={() => void doAddSalesperson()} disabled={busy}>
              Add salesperson
            </button>
          </div>
          {salespeople.length === 0 ? (
            <p className="screen-empty">No salespeople yet.</p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Email</th>
                  <th className="num">Commission %</th>
                  <th>Status</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {salespeople.map((rep) => (
                  <tr key={rep.id}>
                    <td>{rep.display_name}</td>
                    <td>{rep.email ?? '—'}</td>
                    <td className="num mono">{rep.commission_rate_pct}%</td>
                    <td>{rep.active ? 'Active' : 'Inactive'}</td>
                    <td>
                      <button type="button" className="screen-btn" onClick={() => void doToggleRep(rep)} disabled={busy}>
                        {rep.active ? 'Deactivate' : 'Reactivate'}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <p className="screen-meta">
            A rep is not a login account — link one to a user in a later pass if the till
            should default to it. An inactive rep cannot be picked on a new sale.
          </p>
        </div>
      )}

      {tab === 'spiffs' && (
        <div className="screen-panel">
          <div className="screen-form-row">
            <label>
              Description
              <input className="screen-input" value={spiffDesc} onChange={(e) => setSpiffDesc(e.target.value)} placeholder="Regal $2/gal" />
            </label>
            <label>
              Type
              <select className="screen-input" value={spiffType} onChange={(e) => setSpiffType(e.target.value)}>
                <option value="per_unit">$ per unit sold</option>
                <option value="pct_extension">% of line total</option>
                <option value="pct_margin">% of line margin</option>
              </select>
            </label>
            <label>
              {spiffType === 'per_unit' ? 'Amount ($)' : 'Rate (0.10 = 10%)'}
              <input className="screen-input screen-qty mono" inputMode="decimal" value={spiffAmount} onChange={(e) => setSpiffAmount(e.target.value)} />
            </label>
          </div>
          <div className="screen-form-row">
            <label>
              Product id (blank = every product)
              <input className="screen-input mono" value={spiffProduct} onChange={(e) => setSpiffProduct(e.target.value)} placeholder="UUID" />
            </label>
            <label>
              From
              <input className="screen-input" type="date" value={spiffStart} onChange={(e) => setSpiffStart(e.target.value)} />
            </label>
            <label>
              To
              <input className="screen-input" type="date" value={spiffEnd} onChange={(e) => setSpiffEnd(e.target.value)} />
            </label>
          </div>
          <div className="screen-form-row">
            <span>Participants:</span>
            {salespeople.filter((r) => r.active).length === 0 && <span className="screen-meta">No active reps yet.</span>}
            {salespeople
              .filter((r) => r.active)
              .map((rep) => (
                <label key={rep.id}>
                  <input
                    type="checkbox"
                    checked={spiffParticipants.includes(rep.id)}
                    onChange={(e) =>
                      setSpiffParticipants((prev) =>
                        e.target.checked ? [...prev, rep.id] : prev.filter((id) => id !== rep.id),
                      )
                    }
                  />{' '}
                  {rep.display_name}
                </label>
              ))}
            <button type="button" className="screen-btn screen-btn-primary" onClick={() => void doAddSpiff()} disabled={busy}>
              Add spiff rule
            </button>
          </div>
          {rules.length === 0 ? (
            <p className="screen-empty">No spiff rules yet.</p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>Description</th>
                  <th>Type</th>
                  <th className="num">Amount</th>
                  <th>Dates</th>
                  <th>Participants</th>
                  <th>Status</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {rules.map((view) => (
                  <tr key={view.id}>
                    <td>{view.description}</td>
                    <td>{view.spiff_type}</td>
                    <td className="num mono">{view.amount}</td>
                    <td className="mono">
                      {view.start_date} → {view.end_date}
                    </td>
                    <td>{view.participant_ids.map(repName).join(', ') || '—'}</td>
                    <td>{view.active ? 'Active' : 'Inactive'}</td>
                    <td>
                      <button type="button" className="screen-btn" onClick={() => void doToggleRule(view)} disabled={busy}>
                        {view.active ? 'Deactivate' : 'Reactivate'}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      )}

      {tab === 'inquiry' && (
        <div className="screen-panel">
          <div className="screen-form-row">
            <label>
              Rep
              <select className="screen-input" value={accrualRep} onChange={(e) => setAccrualRep(e.target.value)}>
                <option value="">All reps</option>
                {salespeople.map((rep) => (
                  <option key={rep.id} value={rep.id}>
                    {rep.display_name}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Status
              <select className="screen-input" value={accrualStatus} onChange={(e) => setAccrualStatus(e.target.value)}>
                <option value="">All</option>
                <option value="accrued">Accrued</option>
                <option value="paid">Paid</option>
                <option value="voided">Voided</option>
              </select>
            </label>
          </div>
          {accruals.length === 0 ? (
            <p className="screen-empty">No spiff accruals match.</p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>Rep</th>
                  <th>Spiff</th>
                  <th className="num">Amount</th>
                  <th>Status</th>
                  <th>Earned</th>
                </tr>
              </thead>
              <tbody>
                {accruals.map((a) => (
                  <tr key={a.id}>
                    <td>{repName(a.salesperson_id)}</td>
                    <td>{ruleDesc(a.spiff_id)}</td>
                    <td className="num mono">${a.amount}</td>
                    <td>{a.status}</td>
                    <td className="mono">{a.created_at.slice(0, 10)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      )}
    </div>
  )
}
