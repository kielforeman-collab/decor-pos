// Order deposits — take a deposit on a special order, track it
// against the order, and reconcile deposits vs orders (decompile
// feature idea #3, FrmReportingOrderDeposit /
// FrmReportingOrderDepositReconciliation). A special order is a
// `doc_type = 'order'` transaction (BOPIS / portal orders); the
// screen lists open ones with their deposit position. A deposit is
// money taken now: cash, card (Visa/Mastercard/Amex/Debit —
// authorized through the edge provider), e-Transfer, or gift card.
// Charge-to-account is not offered — the server rejects it, since
// a deposit is not a charge on the customer's tab.

import { useCallback, useEffect, useState } from 'react'
import {
  applyOrderDeposit,
  getOrderDepositReconciliation,
  listOpenOrdersWithDeposits,
  listOrderDeposits,
  refundOrderDeposit,
  takeOrderDeposit,
  type DepositReconciliation,
  type OrderDepositLedger,
  type OrderDepositSummary,
} from '../api'
import { cad, fmtMoney } from '../types'

type DepositTab = 'orders' | 'reconciliation'

/** (label, server tender string) — charge-to-account deliberately absent. */
const DEPOSIT_TENDERS: [string, string][] = [
  ['Cash', 'cash'],
  ['Visa', 'visa'],
  ['Mastercard', 'mastercard'],
  ['American Express', 'amex'],
  ['Debit', 'debit'],
  ['Interac e-Transfer', 'etransfer'],
  ['Gift card', 'gift_card'],
]

const DEPOSIT_STATUS_LABELS: Record<string, string> = {
  held: 'Held',
  applied: 'Applied',
  refunded: 'Refunded',
}

function depositStatus(status: string): string {
  return DEPOSIT_STATUS_LABELS[status] ?? status
}

export default function OrderDepositsScreen({
  storeId,
  onToast,
}: {
  storeId: string | null
  onToast: (msg: string) => void
}) {
  const [tab, setTab] = useState<DepositTab>('orders')
  const [orders, setOrders] = useState<OrderDepositSummary[]>([])
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [ledger, setLedger] = useState<OrderDepositLedger | null>(null)
  const [recon, setRecon] = useState<DepositReconciliation | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const [amount, setAmount] = useState('')
  const [tender, setTender] = useState('cash')
  const [reference, setReference] = useState('')
  const [note, setNote] = useState('')

  const loadOrders = useCallback(async () => {
    if (!storeId) return
    setLoading(true)
    setError(null)
    try {
      const [list, rec] = await Promise.all([
        listOpenOrdersWithDeposits(storeId),
        getOrderDepositReconciliation(storeId),
      ])
      setOrders(list)
      setRecon(rec)
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to load orders')
    } finally {
      setLoading(false)
    }
  }, [storeId])

  const loadLedger = useCallback(async (orderId: string) => {
    setError(null)
    try {
      setLedger(await listOrderDeposits(orderId))
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to load deposits')
    }
  }, [])

  useEffect(() => {
    void loadOrders()
  }, [loadOrders])

  useEffect(() => {
    if (selectedId) void loadLedger(selectedId)
    else setLedger(null)
  }, [selectedId, loadLedger])

  const refreshAfterChange = useCallback(async () => {
    await loadOrders()
    if (selectedId) await loadLedger(selectedId)
  }, [loadOrders, loadLedger, selectedId])

  const doTakeDeposit = useCallback(async () => {
    if (!selectedId || !amount) return
    setBusy(true)
    setError(null)
    try {
      const deposit = await takeOrderDeposit(selectedId, amount, tender, reference, note)
      onToast(`Deposit ${fmtMoney(cad(deposit.amount))} taken on ${ledger?.order.doc_number ?? 'order'}.`)
      setAmount('')
      setReference('')
      setNote('')
      await refreshAfterChange()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to take deposit')
    } finally {
      setBusy(false)
    }
  }, [selectedId, amount, tender, reference, note, ledger, onToast, refreshAfterChange])

  const doRefund = useCallback(
    async (depositId: string) => {
      if (!selectedId) return
      setBusy(true)
      setError(null)
      try {
        await refundOrderDeposit(selectedId, depositId)
        onToast('Deposit refunded.')
        await refreshAfterChange()
      } catch (e) {
        setError(e instanceof Error ? e.message : 'Failed to refund deposit')
      } finally {
        setBusy(false)
      }
    },
    [selectedId, onToast, refreshAfterChange],
  )

  const doApply = useCallback(
    async (depositId: string) => {
      if (!selectedId) return
      setBusy(true)
      setError(null)
      try {
        await applyOrderDeposit(selectedId, depositId)
        onToast('Deposit applied to the order.')
        await refreshAfterChange()
      } catch (e) {
        setError(e instanceof Error ? e.message : 'Failed to apply deposit')
      } finally {
        setBusy(false)
      }
    },
    [selectedId, onToast, refreshAfterChange],
  )

  if (!storeId) {
    return (
      <section className="screen">
        <p className="screen-empty">Loading store…</p>
      </section>
    )
  }

  return (
    <section className="screen" aria-label="Order deposits">
      <div className="screen-head">
        <h2>Order deposits</h2>
        <div className="screen-tabs" role="tablist">
          {(
            [
              ['orders', 'Special orders'],
              ['reconciliation', 'Reconciliation'],
            ] as [DepositTab, string][]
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
      {error ? <p className="screen-error">{error}</p> : null}
      {loading ? <p className="screen-empty">Loading…</p> : null}

      {tab === 'orders' ? (
        <>
          {orders.length === 0 && !loading ? (
            <p className="screen-empty">No open special orders.</p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>Order</th>
                  <th>Total</th>
                  <th>Deposited</th>
                  <th>Balance due</th>
                  <th>Held</th>
                  <th>Status</th>
                </tr>
              </thead>
              <tbody>
                {orders.map((o) => (
                  <tr
                    key={o.order_id}
                    onClick={() => setSelectedId(o.order_id)}
                    className={selectedId === o.order_id ? 'selected' : ''}
                  >
                    <td>{o.doc_number}</td>
                    <td>{fmtMoney(o.order_total)}</td>
                    <td>{fmtMoney(o.deposited)}</td>
                    <td>{fmtMoney(o.balance_due)}</td>
                    <td>{fmtMoney(o.held)}</td>
                    <td>{o.fully_deposited ? 'Fully deposited' : 'Open'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          {ledger ? (
            <div className="screen-detail">
              <h3>
                {ledger.order.doc_number} — balance due {fmtMoney(ledger.balance_due)}
              </h3>
              {ledger.deposits.length === 0 ? (
                <p className="screen-empty">No deposits yet on this order.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>Taken</th>
                      <th>Amount</th>
                      <th>Tender</th>
                      <th>Reference</th>
                      <th>Note</th>
                      <th>Status</th>
                      <th></th>
                    </tr>
                  </thead>
                  <tbody>
                    {ledger.deposits.map((d) => (
                      <tr key={d.id}>
                        <td>{new Date(d.created_at).toLocaleString()}</td>
                        <td>{fmtMoney(cad(d.amount))}</td>
                        <td>{d.tender}</td>
                        <td>{d.reference ?? ''}</td>
                        <td>{d.note ?? ''}</td>
                        <td>{depositStatus(d.status)}</td>
                        <td>
                          {d.status === 'held' ? (
                            <>
                              <button
                                type="button"
                                className="screen-btn"
                                disabled={busy}
                                onClick={() => void doRefund(d.id)}
                              >
                                Refund
                              </button>{' '}
                              <button
                                type="button"
                                className="screen-btn"
                                disabled={busy}
                                onClick={() => void doApply(d.id)}
                              >
                                Apply
                              </button>
                            </>
                          ) : null}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              {!ledger.fully_deposited ? (
                <div className="screen-form">
                  <h4>Take a deposit</h4>
                  <label>
                    Amount
                    <input
                      value={amount}
                      onChange={(e) => setAmount(e.target.value)}
                      placeholder="0.00"
                      inputMode="decimal"
                    />
                  </label>
                  <label>
                    Tender
                    <select value={tender} onChange={(e) => setTender(e.target.value)}>
                      {DEPOSIT_TENDERS.map(([label, value]) => (
                        <option key={value} value={value}>
                          {label}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label>
                    Reference
                    <input
                      value={reference}
                      onChange={(e) => setReference(e.target.value)}
                      placeholder="Terminal / e-Transfer reference"
                    />
                  </label>
                  <label>
                    Note
                    <input
                      value={note}
                      onChange={(e) => setNote(e.target.value)}
                      placeholder="Optional note"
                    />
                  </label>
                  <button
                    type="button"
                    className="screen-btn screen-btn-primary"
                    disabled={busy || !amount}
                    onClick={() => void doTakeDeposit()}
                  >
                    Take deposit
                  </button>
                  <p className="screen-note">
                    Card deposits authorize through the terminal provider; the
                    deposit is capped at the balance due (
                    {fmtMoney(ledger.balance_due)}).
                  </p>
                </div>
              ) : (
                <p className="screen-note">Fully deposited — no balance due.</p>
              )}
            </div>
          ) : null}
        </>
      ) : (
        <>
          {recon ? (
            <>
              <p className="screen-note">
                {recon.order_count} orders · {recon.orders_with_deposits} with deposits ·{' '}
                {recon.orders_without_deposits} still waiting on money ·{' '}
                {recon.fully_deposited_orders} fully deposited
              </p>
              <table className="screen-table">
                <thead>
                  <tr>
                    <th>Orders value</th>
                    <th>Held (liability)</th>
                    <th>Applied</th>
                    <th>Refunded</th>
                    <th>Deposited</th>
                    <th>Balance due</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td>{fmtMoney(cad(recon.total_order_value))}</td>
                    <td>{fmtMoney(cad(recon.total_held))}</td>
                    <td>{fmtMoney(cad(recon.total_applied))}</td>
                    <td>{fmtMoney(cad(recon.total_refunded))}</td>
                    <td>{fmtMoney(cad(recon.total_deposited))}</td>
                    <td>{fmtMoney(cad(recon.total_balance_due))}</td>
                  </tr>
                </tbody>
              </table>
              {recon.rows.length === 0 ? (
                <p className="screen-empty">No special orders to reconcile.</p>
              ) : (
                <table className="screen-table">
                  <thead>
                    <tr>
                      <th>Order</th>
                      <th>Status</th>
                      <th>Total</th>
                      <th>Held</th>
                      <th>Applied</th>
                      <th>Refunded</th>
                      <th>Balance due</th>
                    </tr>
                  </thead>
                  <tbody>
                    {recon.rows.map((r) => (
                      <tr key={r.order_id}>
                        <td>{r.doc_number}</td>
                        <td>{r.order_status}</td>
                        <td>{fmtMoney(cad(r.order_total))}</td>
                        <td>{fmtMoney(cad(r.held))}</td>
                        <td>{fmtMoney(cad(r.applied))}</td>
                        <td>{fmtMoney(cad(r.refunded))}</td>
                        <td>{fmtMoney(cad(r.balance_due))}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </>
          ) : null}
        </>
      )}
    </section>
  )
}
