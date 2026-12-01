// Apply Payment — modelled on the Decor Enterprise Payment Entry
// form (frmPaymentEntry): an invoice list with an oldest-or-specific
// choice, a proof amount shown before posting, and posting blocked
// until the payment is fully distributed (proof remainder zero).
//
// One invoice at a time: the payment applies to the OLDEST open
// invoice, or to the specific invoice the operator picks. A partial
// payment is fine; a payment larger than the chosen invoice's open
// balance is rejected — the Enterprise grid never lets a Payment
// cell exceed Remaining. The posted payment reduces that invoice's
// balance and the customer balance by the same amount; the confirmed
// after-balances come back in the POST /ar/payments response.

import { useEffect, useMemo, useState } from 'react'
import {
  getCustomerTransactions,
  getOpenCharges,
  postArPayment,
  type OpenInvoiceCharge,
  type PostedArPayment,
} from '../api'
import { addDecimals, cad, cmpDecimal, fmtMoney, type CustomerSearchResult } from '../types'

const PAYMENT_METHODS = ['Cash', 'Card', 'E-Transfer', 'Cheque']

function displayName(c: CustomerSearchResult): string {
  return c.company_name ?? ([c.first_name, c.last_name].filter(Boolean).join(' ') || c.account_number)
}

function shortId(id: string): string {
  return `#${id.slice(0, 8)}`
}

export default function ApplyPaymentModal({
  customer,
  onClose,
  onPosted,
  onToast,
}: {
  customer: CustomerSearchResult
  onClose: () => void
  onPosted: (posted: PostedArPayment) => void
  onToast: (msg: string) => void
}) {
  const [charges, setCharges] = useState<OpenInvoiceCharge[] | null>(null)
  const [docNumbers, setDocNumbers] = useState<Record<string, string>>({})
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [mode, setMode] = useState<'oldest' | 'specific'>('oldest')
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [amount, setAmount] = useState('')
  const [method, setMethod] = useState('Cash')
  const [posting, setPosting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [posted, setPosted] = useState<PostedArPayment | null>(null)

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setLoadError(null)
    Promise.all([
      getOpenCharges(customer.id),
      getCustomerTransactions(customer.id, 50),
    ])
      .then(([open, txns]) => {
        if (cancelled) return
        setCharges(open)
        const docs: Record<string, string> = {}
        for (const t of txns) docs[t.id] = t.doc_number
        setDocNumbers(docs)
        if (open.length > 0) {
          setSelectedId(open[0].charge_entry_id)
          setAmount(open[0].open_amount.amount)
        }
      })
      .catch((e) => {
        if (!cancelled) setLoadError(e instanceof Error ? e.message : String(e))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [customer.id])

  const selected = useMemo(() => {
    if (!charges || charges.length === 0) return null
    if (mode === 'oldest') return charges[0]
    return charges.find((c) => c.charge_entry_id === selectedId) ?? charges[0]
  }, [charges, mode, selectedId])

  // Customer balance before posting, from the same open-invoice
  // list the proof is built on — one source, so the proof and the
  // invoice rows can never disagree.
  const customerBefore = useMemo(() => {
    if (!charges) return '0.0000'
    return charges.reduce((acc, c) => addDecimals(acc, c.open_amount.amount), '0.0000')
  }, [charges])

  const amountTrimmed = amount.trim()
  const amountValid =
    amountTrimmed !== '' &&
    /^\d+(\.\d{1,4})?$/.test(amountTrimmed) &&
    cmpDecimal(amountTrimmed, '0') > 0
  const exceedsBalance =
    !!selected && amountValid && cmpDecimal(amountTrimmed, selected.open_amount.amount) > 0
  const canPost = !!selected && amountValid && !exceedsBalance && !posting

  // Proof: the payment is fully distributed exactly when the
  // amount does not exceed the chosen invoice's balance, so the
  // undistributed remainder is zero for every postable amount.
  const proof = useMemo(() => {
    if (!selected || !amountValid) return null
    const applied = exceedsBalance ? selected.open_amount.amount : amountTrimmed
    const invoiceAfter = addDecimals(selected.open_amount.amount, `-${applied}`)
    const customerAfter = addDecimals(customerBefore, `-${applied}`)
    const undistributed = exceedsBalance
      ? addDecimals(amountTrimmed, `-${applied}`)
      : '0.0000'
    return { applied, invoiceAfter, customerAfter, undistributed }
  }, [selected, amountValid, amountTrimmed, exceedsBalance, customerBefore])

  function pickCharge(c: OpenInvoiceCharge) {
    setMode('specific')
    setSelectedId(c.charge_entry_id)
    setAmount(c.open_amount.amount)
    setError(null)
  }

  function pickOldest() {
    setMode('oldest')
    if (charges && charges.length > 0) {
      setSelectedId(charges[0].charge_entry_id)
      setAmount(charges[0].open_amount.amount)
    }
    setError(null)
  }

  async function doPost() {
    if (!selected || !canPost) return
    setPosting(true)
    setError(null)
    try {
      const result = await postArPayment(customer.id, cad(amountTrimmed), method, selected.charge_entry_id)
      setPosted(result)
      onPosted(result)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setPosting(false)
    }
  }

  function invoiceLabel(c: OpenInvoiceCharge): string {
    const doc = c.transaction_id ? docNumbers[c.transaction_id] : undefined
    return doc ?? shortId(c.charge_entry_id)
  }

  return (
    <div className="modal-overlay" role="dialog" aria-modal="true" aria-label="Apply payment">
      <div className="modal">
        <div className="modal-head">
          <h2>Apply payment</h2>
          <span className="total-chip">{displayName(customer)}</span>
          <button type="button" className="modal-x" onClick={onClose} aria-label="Close apply payment">
            ✕
          </button>
        </div>

        {posted ? (
          <>
            <div className="pay-summary">
              <div>
                <span>Payment posted</span>
                <strong>{fmtMoney(posted.amount)}</strong>
              </div>
              <div>
                <span>Method</span>
                <strong>{posted.method}</strong>
              </div>
              <div>
                <span>Invoice balance after</span>
                <strong>
                  {posted.charge_open_balance ? fmtMoney(posted.charge_open_balance) : '—'}
                </strong>
              </div>
              <div className="covered">
                <span>Customer balance after</span>
                <strong>{fmtMoney(posted.customer_open_balance)}</strong>
              </div>
            </div>
            <p className="screen-note">
              Applied to one invoice — the invoice balance and the customer balance both fell by{' '}
              {fmtMoney(posted.amount)}.
            </p>
            <div className="modal-foot">
              <button type="button" className="screen-btn screen-btn-primary" onClick={onClose}>
                Done
              </button>
            </div>
          </>
        ) : loading ? (
          <p className="screen-empty">Loading open invoices…</p>
        ) : loadError ? (
          <>
            <p className="screen-empty">Could not load open invoices: {loadError}</p>
            <div className="modal-foot">
              <button type="button" className="screen-btn" onClick={onClose}>
                Close
              </button>
            </div>
          </>
        ) : !charges || charges.length === 0 ? (
          <>
            <p className="screen-empty">No open invoices for this customer — nothing to apply a payment to.</p>
            <div className="modal-foot">
              <button type="button" className="screen-btn" onClick={onClose}>
                Close
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="screen-form-row" role="group" aria-label="Apply to">
              <label>
                <input
                  type="radio"
                  name="apply-mode"
                  checked={mode === 'oldest'}
                  onChange={pickOldest}
                />{' '}
                Oldest open invoice
              </label>
              <label>
                <input
                  type="radio"
                  name="apply-mode"
                  checked={mode === 'specific'}
                  onChange={() => {
                    setMode('specific')
                    if (selected) setAmount(selected.open_amount.amount)
                  }}
                />{' '}
                Choose an invoice
              </label>
            </div>

            <table className="screen-table">
              <thead>
                <tr>
                  <th />
                  <th>Invoice</th>
                  <th>Due</th>
                  <th className="num">Balance</th>
                </tr>
              </thead>
              <tbody>
                {charges.map((c, i) => {
                  const isSelected = selected?.charge_entry_id === c.charge_entry_id
                  return (
                    <tr key={c.charge_entry_id} className={isSelected ? 'selected' : undefined}>
                      <td>
                        <input
                          type="radio"
                          name="apply-invoice"
                          checked={isSelected}
                          onChange={() => pickCharge(c)}
                          aria-label={`Apply to invoice ${invoiceLabel(c)}`}
                        />
                      </td>
                      <td className="mono">
                        {invoiceLabel(c)}
                        {i === 0 && ' (oldest)'}
                      </td>
                      <td>{c.due_date.slice(0, 10)}</td>
                      <td className="num">{fmtMoney(c.open_amount)}</td>
                    </tr>
                  )
                })}
              </tbody>
            </table>

            <div className="screen-form-row">
              <label>
                Amount
                <input
                  type="text"
                  inputMode="decimal"
                  className="screen-input screen-qty"
                  value={amount}
                  placeholder="0.00"
                  disabled={posting}
                  aria-label="Payment amount"
                  onChange={(e) => setAmount(e.target.value)}
                />
              </label>
              <label>
                Method
                <select
                  className="screen-input"
                  value={method}
                  disabled={posting}
                  onChange={(e) => setMethod(e.target.value)}
                >
                  {PAYMENT_METHODS.map((m) => (
                    <option key={m} value={m}>
                      {m}
                    </option>
                  ))}
                </select>
              </label>
              {selected && (
                <button
                  type="button"
                  className="screen-btn"
                  disabled={posting}
                  onClick={() => setAmount(selected.open_amount.amount)}
                >
                  Pay in full ({fmtMoney(selected.open_amount)})
                </button>
              )}
            </div>

            {selected && proof && (
              <div className="pay-summary" aria-label="Proof before posting">
                <div>
                  <span>Amount to be applied</span>
                  <strong>{fmtMoney(cad(proof.applied))}</strong>
                </div>
                <div>
                  <span>Invoice {invoiceLabel(selected)} balance</span>
                  <strong>
                    {fmtMoney(selected.open_amount)} → {fmtMoney(cad(proof.invoiceAfter))}
                  </strong>
                </div>
                <div>
                  <span>Customer balance</span>
                  <strong>
                    {fmtMoney(cad(customerBefore))} → {fmtMoney(cad(proof.customerAfter))}
                  </strong>
                </div>
                <div className={cmpDecimal(proof.undistributed, '0') === 0 ? 'covered' : ''}>
                  <span>Proof amount (undistributed)</span>
                  <strong>{fmtMoney(cad(proof.undistributed))}</strong>
                </div>
              </div>
            )}

            {exceedsBalance && selected && (
              <p className="screen-note" role="alert">
                Payment exceeds this invoice&apos;s open balance of {fmtMoney(selected.open_amount)} — enter
                that amount or less. A payment applies to one invoice at a time and never spills onto
                another.
              </p>
            )}
            {error && (
              <p className="screen-note" role="alert">
                {error}
              </p>
            )}
            <p className="screen-note">
              Nothing posts until you confirm below — the proof above must show an undistributed amount
              of $0.00.
            </p>

            <div className="modal-foot">
              <button type="button" className="screen-btn" disabled={posting} onClick={onClose}>
                Cancel
              </button>
              <button
                type="button"
                className="screen-btn screen-btn-primary"
                disabled={!canPost}
                onClick={() => void doPost()}
              >
                {posting ? 'Posting…' : 'Post payment'}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  )
}
