// Till close-out — the real end-of-day flow (idea #4):
// float count by denomination, payouts from the till, petty
// cash, close-out with retained float, and the bank deposit
// report, plus close-out history and payout-code management.
//
// The demo-only cash-count mockup totalled denominations and
// closed nothing; this screen wires the real edge API: every
// payout and petty-cash entry nets into the expected cash, and
// closing writes a closeout row the deposit report reads back.

import { useCallback, useEffect, useState } from 'react'
import {
  closeTill,
  createPayoutCode,
  getCashOnHand,
  getCurrentTill,
  getDepositReport,
  listCloseouts,
  listPayoutCodes,
  listPayouts,
  listPettyCash,
  recordPayout,
  recordPettyCash,
  setPayoutCodeActive,
} from '../api'
import type {
  BankDepositReport,
  DenominationCount,
  PayoutCode,
  PettyCashEntry,
  TillCloseoutView,
  TillPayoutView,
  TillSession,
} from '../types'
import { cad, fmtMoney } from '../types'

/** Canadian till denominations: [value, label, cents]. */
const DENOMINATIONS: [string, string, number][] = [
  ['100', '$100 bill', 10000],
  ['50', '$50 bill', 5000],
  ['20', '$20 bill', 2000],
  ['10', '$10 bill', 1000],
  ['5', '$5 bill', 500],
  ['2', '$2 coin', 200],
  ['1', '$1 coin', 100],
  ['0.25', '$0.25 coin', 25],
  ['0.10', '$0.10 coin', 10],
  ['0.05', '$0.05 coin', 5],
]

function fmtDate(iso: string | null): string {
  if (!iso) return '—'
  return new Date(iso).toLocaleString()
}

function moneyStr(amount: string): string {
  return fmtMoney(cad(amount))
}

function countedTotal(counts: Record<string, string>): { cents: number; lines: DenominationCount[] } {
  let cents = 0
  const lines: DenominationCount[] = []
  for (const [value, , valueCents] of DENOMINATIONS) {
    const n = parseInt(counts[value] || '0', 10)
    if (Number.isFinite(n) && n > 0) {
      cents += n * valueCents
      lines.push({ denomination: value, count: n })
    }
  }
  return { cents, lines }
}

export default function TillCloseoutScreen({ onToast }: { onToast: (msg: string) => void }) {
  const [till, setTill] = useState<TillSession | null>(null)
  const [cashOnHand, setCashOnHand] = useState<string | null>(null)
  const [codes, setCodes] = useState<PayoutCode[]>([])
  const [payouts, setPayouts] = useState<TillPayoutView[]>([])
  const [petty, setPetty] = useState<PettyCashEntry[]>([])
  const [history, setHistory] = useState<TillCloseoutView[]>([])
  const [selected, setSelected] = useState<TillCloseoutView | null>(null)
  const [deposit, setDeposit] = useState<BankDepositReport | null>(null)
  const [counts, setCounts] = useState<Record<string, string>>({})
  const [retained, setRetained] = useState('')
  const [notes, setNotes] = useState('')
  const [payoutCodeId, setPayoutCodeId] = useState('')
  const [payoutAmount, setPayoutAmount] = useState('')
  const [payoutPayee, setPayoutPayee] = useState('')
  const [payoutNote, setPayoutNote] = useState('')
  const [pettyKind, setPettyKind] = useState<'in' | 'out'>('out')
  const [pettyAmount, setPettyAmount] = useState('')
  const [pettyDesc, setPettyDesc] = useState('')
  const [newCode, setNewCode] = useState('')
  const [newCodeDesc, setNewCodeDesc] = useState('')
  const [loading, setLoading] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(async () => {
    setLoading(true)
    setError(null)
    try {
      const [current, codeList, closeouts] = await Promise.all([
        getCurrentTill(),
        listPayoutCodes(true),
        listCloseouts(20),
      ])
      setTill(current.till)
      setCodes(codeList)
      setHistory(closeouts)
      setSelected((prev) =>
        prev ? closeouts.find((c) => c.id === prev.id) ?? null : null,
      )
      const openTill = current.till
      if (openTill) {
        const [payoutList, pettyList, onHand] = await Promise.all([
          listPayouts(openTill.id),
          listPettyCash(openTill.id),
          getCashOnHand(openTill.id),
        ])
        setPayouts(payoutList)
        setPetty(pettyList)
        setCashOnHand(onHand.cash_on_hand.amount)
        setRetained((prev) => prev || openTill.opening_float)
        setPayoutCodeId((prev) => {
          const active = codeList.filter((c) => c.is_active)
          if (prev && active.some((c) => c.id === prev)) return prev
          return active[0]?.id ?? ''
        })
      } else {
        setPayouts([])
        setPetty([])
        setCashOnHand(null)
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void load()
  }, [load])

  const { cents: countedCents, lines: denomLines } = countedTotal(counts)
  const countedStr = (countedCents / 100).toFixed(4)
  const retainedCents = Math.round(Number(retained || '0') * 100)
  const depositStr = Number.isFinite(retainedCents)
    ? moneyStr(((countedCents - retainedCents) / 100).toFixed(4))
    : moneyStr(countedStr)

  async function doPayout() {
    if (!till || !payoutCodeId || !payoutAmount || !payoutPayee.trim()) return
    setBusy(true)
    setError(null)
    try {
      await recordPayout(till.id, payoutCodeId, cad(payoutAmount), payoutPayee, payoutNote || undefined)
      setPayoutAmount('')
      setPayoutPayee('')
      setPayoutNote('')
      onToast('Payout recorded.')
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doPetty() {
    if (!till || !pettyAmount || !pettyDesc.trim()) return
    setBusy(true)
    setError(null)
    try {
      await recordPettyCash(till.id, pettyKind, cad(pettyAmount), pettyDesc)
      setPettyAmount('')
      setPettyDesc('')
      onToast(`Petty cash ${pettyKind === 'in' ? 'in' : 'out'} recorded.`)
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doClose() {
    if (!till) return
    setBusy(true)
    setError(null)
    try {
      const view = await closeTill(till.id, cad(countedStr), {
        denominations: denomLines,
        retained_float: retained ? cad(retained) : undefined,
        notes: notes.trim() || undefined,
      })
      setSelected(view)
      setDeposit(null)
      setCounts({})
      setNotes('')
      onToast(
        `Till closed — counted ${fmtMoney(view.counted_cash)}, over/short ${fmtMoney(view.over_short)}, deposit ${fmtMoney(view.bank_deposit)}.`,
      )
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doShowDeposit(view: TillCloseoutView) {
    setSelected(view)
    setError(null)
    try {
      setDeposit(await getDepositReport(view.till_id))
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  async function doCreateCode() {
    if (!newCode.trim() || !newCodeDesc.trim()) return
    setBusy(true)
    setError(null)
    try {
      await createPayoutCode(newCode, newCodeDesc)
      setNewCode('')
      setNewCodeDesc('')
      onToast('Payout code added.')
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doToggleCode(code: PayoutCode) {
    setBusy(true)
    setError(null)
    try {
      await setPayoutCodeActive(code.id, !code.is_active)
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  const activeCodes = codes.filter((c) => c.is_active)
  const payoutTotal = payouts.reduce((sum, p) => sum + Number(p.amount), 0)
  const pettyIn = petty.filter((e) => e.kind === 'in').reduce((sum, e) => sum + Number(e.amount), 0)
  const pettyOut = petty.filter((e) => e.kind === 'out').reduce((sum, e) => sum + Number(e.amount), 0)

  return (
    <section className="screen" aria-label="Till close-out">
      <div className="screen-head">
        <h2>Till close-out</h2>
        <button type="button" className="screen-btn" disabled={loading} onClick={() => void load()}>
          Refresh
        </button>
      </div>
      {error && (
        <div className="error" role="alert">
          {error}
        </div>
      )}
      {loading && <p>Loading…</p>}

      {!till ? (
        <div className="screen-panel">
          <h3>No till open</h3>
          <p>
            Open a till at the counter first — float count, payouts, and petty cash all attach to
            the open till. Closed tills are listed in the history below.
          </p>
        </div>
      ) : (
        <>
          <div className="screen-panel">
            <h3>
              Open till — float {moneyStr(till.opening_float)} · opened {fmtDate(till.opened_at)}
            </h3>
            <p>
              Cash on hand{' '}
              <strong>{cashOnHand === null ? '…' : moneyStr(cashOnHand)}</strong>
              {payouts.length > 0 && <> · payouts {moneyStr(payoutTotal.toFixed(4))}</>}
              {(pettyIn > 0 || pettyOut > 0) && (
                <>
                  {' '}· petty in {moneyStr(pettyIn.toFixed(4))} / out{' '}
                  {moneyStr(pettyOut.toFixed(4))}
                </>
              )}
            </p>
          </div>

          <div className="screen-split">
            <div className="screen-panel">
              <h3>Float count</h3>
              <p>Count the drawer by denomination — the total below is the counted cash.</p>
              <div className="screen-form-row">
                {DENOMINATIONS.map(([value, label]) => (
                  <label key={value}>
                    {label}
                    <input
                      type="number"
                      min="0"
                      step="1"
                      className="screen-input"
                      value={counts[value] || ''}
                      placeholder="0"
                      onChange={(e) => setCounts((prev) => ({ ...prev, [value]: e.target.value }))}
                    />
                  </label>
                ))}
              </div>
              <p>
                Counted cash: <strong>{moneyStr(countedStr)}</strong>
              </p>
              <div className="screen-form-row">
                <label>
                  Retained float (tomorrow&apos;s float, kept in the drawer)
                  <input
                    type="text"
                    inputMode="decimal"
                    className="screen-input"
                    value={retained}
                    onChange={(e) => setRetained(e.target.value)}
                  />
                </label>
                <label>
                  Notes
                  <input
                    type="text"
                    className="screen-input"
                    value={notes}
                    placeholder="End of day"
                    onChange={(e) => setNotes(e.target.value)}
                  />
                </label>
              </div>
              <button
                type="button"
                className="screen-btn screen-btn-primary"
                disabled={busy || countedCents <= 0}
                onClick={() => void doClose()}
              >
                Close till — deposit {depositStr}
              </button>
            </div>

            <div className="screen-panel">
              <h3>Payouts from the till</h3>
              {payouts.length === 0 ? (
                <p>No payouts recorded on this till.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>Code</th>
                      <th>Payee</th>
                      <th>Amount</th>
                    </tr>
                  </thead>
                  <tbody>
                    {payouts.map((p) => (
                      <tr key={p.id}>
                        <td>
                          {p.code} — {p.code_description}
                          {p.note ? <div>{p.note}</div> : null}
                        </td>
                        <td>{p.payee}</td>
                        <td>{moneyStr(p.amount)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <div className="screen-form-row">
                <label>
                  Code
                  <select
                    className="screen-input"
                    value={payoutCodeId}
                    onChange={(e) => setPayoutCodeId(e.target.value)}
                  >
                    {activeCodes.map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.code} — {c.description}
                      </option>
                    ))}
                  </select>
                </label>
                <label>
                  Amount
                  <input
                    type="text"
                    inputMode="decimal"
                    className="screen-input"
                    value={payoutAmount}
                    onChange={(e) => setPayoutAmount(e.target.value)}
                  />
                </label>
                <label>
                  Payee
                  <input
                    type="text"
                    className="screen-input"
                    value={payoutPayee}
                    onChange={(e) => setPayoutPayee(e.target.value)}
                  />
                </label>
                <label>
                  Note
                  <input
                    type="text"
                    className="screen-input"
                    value={payoutNote}
                    onChange={(e) => setPayoutNote(e.target.value)}
                  />
                </label>
              </div>
              <button
                type="button"
                className="screen-btn"
                disabled={busy || !payoutCodeId || !payoutAmount || !payoutPayee.trim()}
                onClick={() => void doPayout()}
              >
                Record payout
              </button>

              <h4>Petty cash</h4>
              {petty.length === 0 ? (
                <p>No petty-cash entries on this till.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>Kind</th>
                      <th>Description</th>
                      <th>Amount</th>
                    </tr>
                  </thead>
                  <tbody>
                    {petty.map((e) => (
                      <tr key={e.id}>
                        <td>{e.kind === 'in' ? 'In (top-up)' : 'Out (spend)'}</td>
                        <td>{e.description}</td>
                        <td>{moneyStr(e.amount)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <div className="screen-form-row">
                <label>
                  Kind
                  <select
                    className="screen-input"
                    value={pettyKind}
                    onChange={(e) => setPettyKind(e.target.value as 'in' | 'out')}
                  >
                    <option value="out">Out (spend)</option>
                    <option value="in">In (top-up from safe)</option>
                  </select>
                </label>
                <label>
                  Amount
                  <input
                    type="text"
                    inputMode="decimal"
                    className="screen-input"
                    value={pettyAmount}
                    onChange={(e) => setPettyAmount(e.target.value)}
                  />
                </label>
                <label>
                  Description
                  <input
                    type="text"
                    className="screen-input"
                    value={pettyDesc}
                    onChange={(e) => setPettyDesc(e.target.value)}
                  />
                </label>
              </div>
              <button
                type="button"
                className="screen-btn"
                disabled={busy || !pettyAmount || !pettyDesc.trim()}
                onClick={() => void doPetty()}
              >
                Record petty cash
              </button>
            </div>
          </div>
        </>
      )}

      {selected && (
        <div className="screen-panel">
          <h3>
            Close-out — {fmtDate(selected.closed_at)}
            {deposit ? ' · bank deposit report' : ''}
          </h3>
          <table className="screen-table">
            <tbody>
              <tr>
                <td>Gross sales</td>
                <td>{fmtMoney(selected.gross_sales)}</td>
                <td>Cash sales</td>
                <td>{fmtMoney(selected.cash_sales)}</td>
              </tr>
              <tr>
                <td>Card sales</td>
                <td>{fmtMoney(selected.card_sales)}</td>
                <td>Charge sales</td>
                <td>{fmtMoney(selected.charge_sales)}</td>
              </tr>
              <tr>
                <td>Cash returns</td>
                <td>{fmtMoney(selected.cash_returns)}</td>
                <td>Payouts</td>
                <td>{fmtMoney(selected.total_payouts)}</td>
              </tr>
              <tr>
                <td>Petty cash in / out</td>
                <td>
                  {fmtMoney(selected.total_petty_cash_in)} /{' '}
                  {fmtMoney(selected.total_petty_cash_out)}
                </td>
                <td>Expected cash</td>
                <td>{fmtMoney(selected.expected_cash)}</td>
              </tr>
              <tr>
                <td>Counted cash</td>
                <td>{fmtMoney(selected.counted_cash)}</td>
                <td>Over / short</td>
                <td>{fmtMoney(selected.over_short)}</td>
              </tr>
              <tr>
                <td>Retained float</td>
                <td>{fmtMoney(selected.retained_float)}</td>
                <td>
                  <strong>Bank deposit</strong>
                </td>
                <td>
                  <strong>{fmtMoney(selected.bank_deposit)}</strong>
                </td>
              </tr>
            </tbody>
          </table>
          {selected.notes && <p>Notes: {selected.notes}</p>}
          {selected.denominations.length > 0 && (
            <p>
              Counted as:{' '}
              {selected.denominations
                .map((d) => `${d.count} × $${d.denomination}`)
                .join(', ')}
            </p>
          )}
          {deposit && deposit.payouts_by_code.length > 0 && (
            <p>
              Payouts by code:{' '}
              {deposit.payouts_by_code
                .map((p) => `${p.code} ${p.count}× ${fmtMoney(p.total)}`)
                .join('; ')}
            </p>
          )}
          <button
            type="button"
            className="screen-btn"
            onClick={() => {
              setSelected(null)
              setDeposit(null)
            }}
          >
            Dismiss
          </button>
        </div>
      )}

      <div className="screen-panel">
        <h3>Close-out history</h3>
        {history.length === 0 ? (
          <p>No tills closed yet.</p>
        ) : (
          <table className="screen-table">
            <thead>
              <tr>
                <th>Closed</th>
                <th>Expected</th>
                <th>Counted</th>
                <th>Over / short</th>
                <th>Deposit</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              {history.map((c) => (
                <tr key={c.id}>
                  <td>{fmtDate(c.closed_at)}</td>
                  <td>{fmtMoney(c.expected_cash)}</td>
                  <td>{fmtMoney(c.counted_cash)}</td>
                  <td>{fmtMoney(c.over_short)}</td>
                  <td>{fmtMoney(c.bank_deposit)}</td>
                  <td>
                    <button
                      type="button"
                      className="screen-btn"
                      onClick={() => void doShowDeposit(c)}
                    >
                      Deposit report
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <div className="screen-panel">
        <h3>Payout codes</h3>
        <table className="screen-table">
          <thead>
            <tr>
              <th>Code</th>
              <th>Description</th>
              <th>Active</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {codes.map((c) => (
              <tr key={c.id}>
                <td>{c.code}</td>
                <td>{c.description}</td>
                <td>{c.is_active ? 'Yes' : 'No'}</td>
                <td>
                  <button
                    type="button"
                    className="screen-btn"
                    disabled={busy}
                    onClick={() => void doToggleCode(c)}
                  >
                    {c.is_active ? 'Deactivate' : 'Activate'}
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <div className="screen-form-row">
          <label>
            New code
            <input
              type="text"
              className="screen-input"
              value={newCode}
              placeholder="COURIER"
              onChange={(e) => setNewCode(e.target.value)}
            />
          </label>
          <label>
            Description
            <input
              type="text"
              className="screen-input"
              value={newCodeDesc}
              placeholder="Same-day courier"
              onChange={(e) => setNewCodeDesc(e.target.value)}
            />
          </label>
        </div>
        <button
          type="button"
          className="screen-btn"
          disabled={busy || !newCode.trim() || !newCodeDesc.trim()}
          onClick={() => void doCreateCode()}
        >
          Add payout code
        </button>
      </div>
    </section>
  )
}
