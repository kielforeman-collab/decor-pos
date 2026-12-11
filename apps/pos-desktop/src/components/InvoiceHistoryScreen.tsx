// Invoice history — search past invoices across the store and
// attach internal technical notes to one (Wave 4 #7). Search is
// server-side (`GET /pos/transactions/search`): free-form text
// over doc number / job / PO / customer / line / product, plus
// date and amount ranges. Defaults are completed sales + returns;
// the doc-type/status selects can lift that (`any`) to reach
// quotes, orders and voids. Notes are staff context only — they
// show here and in the reprint payload's print-hidden section,
// never on the printed customer copy, and never change totals.

import { useCallback, useEffect, useState } from 'react'
import {
  addInvoiceNote,
  getInvoice,
  listInvoiceNotes,
  searchInvoices,
  type InvoiceSearchParams,
} from '../api'
import { fmtMoney, type InvoiceData, type InvoiceNote, type InvoiceSearchRow } from '../types'
import InvoiceView from './InvoiceView'

const PAGE_SIZE = 25

const DOC_TYPES: [string, string][] = [
  ['', 'Sales + returns'],
  ['sale', 'Sales'],
  ['return', 'Returns'],
  ['quote', 'Quotes'],
  ['order', 'Orders'],
  ['layaway', 'Layaways'],
  ['any', 'All doc types'],
]

const STATUSES: [string, string][] = [
  ['', 'Completed'],
  ['any', 'All statuses'],
  ['open', 'Open'],
  ['held', 'Held'],
  ['voided', 'Voided'],
]

interface Filters {
  q: string
  date_from: string
  date_to: string
  amount_min: string
  amount_max: string
  doc_type: string
  status: string
}

const EMPTY_FILTERS: Filters = {
  q: '',
  date_from: '',
  date_to: '',
  amount_min: '',
  amount_max: '',
  doc_type: '',
  status: '',
}

function toParams(filters: Filters, page: number): InvoiceSearchParams {
  return {
    q: filters.q.trim() || undefined,
    date_from: filters.date_from || undefined,
    date_to: filters.date_to || undefined,
    amount_min: filters.amount_min.trim() || undefined,
    amount_max: filters.amount_max.trim() || undefined,
    doc_type: filters.doc_type || undefined,
    status: filters.status || undefined,
    page,
    page_size: PAGE_SIZE,
  }
}

export default function InvoiceHistoryScreen({ onToast }: { onToast: (msg: string) => void }) {
  const [draft, setDraft] = useState<Filters>(EMPTY_FILTERS)
  const [applied, setApplied] = useState<Filters>(EMPTY_FILTERS)
  const [rows, setRows] = useState<InvoiceSearchRow[]>([])
  const [total, setTotal] = useState(0)
  const [page, setPage] = useState(1)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const [reprint, setReprint] = useState<InvoiceData | null>(null)
  const [reprintingId, setReprintingId] = useState<string | null>(null)

  const [notesFor, setNotesFor] = useState<InvoiceSearchRow | null>(null)
  const [notes, setNotes] = useState<InvoiceNote[]>([])
  const [notesLoading, setNotesLoading] = useState(false)
  const [noteDraft, setNoteDraft] = useState('')
  const [noteSaving, setNoteSaving] = useState(false)

  const load = useCallback(async (filters: Filters, nextPage: number) => {
    setLoading(true)
    setError(null)
    try {
      const result = await searchInvoices(toParams(filters, nextPage))
      setRows(result.rows)
      setTotal(result.total)
      setPage(result.page)
      setApplied(filters)
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Invoice search failed')
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void load(EMPTY_FILTERS, 1)
  }, [load])

  const pageCount = Math.max(1, Math.ceil(total / PAGE_SIZE))

  function setFilter<K extends keyof Filters>(key: K, value: Filters[K]) {
    setDraft((prev) => ({ ...prev, [key]: value }))
  }

  async function doReprint(row: InvoiceSearchRow) {
    setReprintingId(row.id)
    try {
      const invoice = await getInvoice(row.id)
      if (invoice) {
        setReprint(invoice)
      } else {
        onToast(`Invoice ${row.doc_number} could not be loaded for reprint.`)
      }
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e))
    } finally {
      setReprintingId(null)
    }
  }

  async function openNotes(row: InvoiceSearchRow) {
    setNotesFor(row)
    setNotes([])
    setNoteDraft('')
    setNotesLoading(true)
    try {
      setNotes(await listInvoiceNotes(row.id))
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e))
    } finally {
      setNotesLoading(false)
    }
  }

  async function saveNote() {
    if (!notesFor || !noteDraft.trim() || noteSaving) return
    setNoteSaving(true)
    try {
      await addInvoiceNote(notesFor.id, noteDraft.trim())
      setNoteDraft('')
      setNotes(await listInvoiceNotes(notesFor.id))
      // Refresh the results so the row's note count is current.
      void load(applied, page)
      onToast(`Note added to ${notesFor.doc_number}.`)
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e))
    } finally {
      setNoteSaving(false)
    }
  }

  return (
    <section className="screen" aria-label="Invoice history">
      <div className="screen-head">
        <h2>Invoice history</h2>
        <span className="screen-note-inline">
          {total} invoice{total === 1 ? '' : 's'} · page {page} of {pageCount}
        </span>
      </div>

      <form
        className="invoice-history-filters print-hidden"
        onSubmit={(e) => {
          e.preventDefault()
          void load(draft, 1)
        }}
      >
        <label className="invoice-history-q">
          Search
          <input
            className="screen-input"
            value={draft.q}
            onChange={(e) => setFilter('q', e.target.value)}
            placeholder="Invoice #, customer, job, PO, SKU, product…"
            aria-label="Search invoices"
          />
        </label>
        <label>
          From
          <input
            className="screen-input"
            type="date"
            value={draft.date_from}
            onChange={(e) => setFilter('date_from', e.target.value)}
            aria-label="Date from"
          />
        </label>
        <label>
          To
          <input
            className="screen-input"
            type="date"
            value={draft.date_to}
            onChange={(e) => setFilter('date_to', e.target.value)}
            aria-label="Date to"
          />
        </label>
        <label>
          Min $
          <input
            className="screen-input invoice-history-amount"
            inputMode="decimal"
            value={draft.amount_min}
            onChange={(e) => setFilter('amount_min', e.target.value)}
            placeholder="0.00"
            aria-label="Minimum total"
          />
        </label>
        <label>
          Max $
          <input
            className="screen-input invoice-history-amount"
            inputMode="decimal"
            value={draft.amount_max}
            onChange={(e) => setFilter('amount_max', e.target.value)}
            placeholder="Any"
            aria-label="Maximum total"
          />
        </label>
        <label>
          Type
          <select
            className="screen-input"
            value={draft.doc_type}
            onChange={(e) => setFilter('doc_type', e.target.value)}
            aria-label="Document type"
          >
            {DOC_TYPES.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label>
          Status
          <select
            className="screen-input"
            value={draft.status}
            onChange={(e) => setFilter('status', e.target.value)}
            aria-label="Status"
          >
            {STATUSES.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <button type="submit" className="screen-btn screen-btn-primary" disabled={loading}>
          Search
        </button>
        <button
          type="button"
          className="screen-btn screen-btn-ghost"
          disabled={loading}
          onClick={() => {
            setDraft(EMPTY_FILTERS)
            void load(EMPTY_FILTERS, 1)
          }}
        >
          Clear
        </button>
      </form>

      {error ? <p className="screen-error">{error}</p> : null}
      {loading ? <p className="screen-empty">Searching…</p> : null}
      {!loading && rows.length === 0 && !error ? (
        <p className="screen-empty">No invoices match.</p>
      ) : null}

      {rows.length > 0 ? (
        <table className="screen-table">
          <thead>
            <tr>
              <th>Doc #</th>
              <th>Date</th>
              <th>Customer</th>
              <th className="num">Lines</th>
              <th className="num">Total</th>
              <th className="num">Notes</th>
              <th aria-label="Actions" />
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => (
              <tr key={row.id}>
                <td className="mono">
                  {row.doc_number}
                  <div className="screen-note-inline">
                    {row.doc_type} · {row.status}
                  </div>
                </td>
                <td>{new Date(row.created_at).toLocaleString('en-CA')}</td>
                <td>
                  {row.customer_name ?? 'Walk-in'}
                  {row.customer_account_number ? (
                    <div className="screen-note-inline">{row.customer_account_number}</div>
                  ) : null}
                </td>
                <td className="num">{row.line_count}</td>
                <td className="num">{fmtMoney(row.grand_total)}</td>
                <td className="num">{row.note_count}</td>
                <td>
                  <div className="invoice-history-actions print-hidden">
                    <button
                      type="button"
                      className="screen-btn"
                      disabled={reprintingId === row.id}
                      onClick={() => void doReprint(row)}
                    >
                      Reprint
                    </button>
                    <button
                      type="button"
                      className="screen-btn"
                      onClick={() => void openNotes(row)}
                    >
                      Notes{row.note_count > 0 ? ` (${row.note_count})` : ''}
                    </button>
                  </div>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : null}

      <div className="invoice-history-pager print-hidden">
        <button
          type="button"
          className="screen-btn"
          disabled={loading || page <= 1}
          onClick={() => void load(applied, page - 1)}
        >
          ← Previous
        </button>
        <span className="screen-note-inline">
          Page {page} of {pageCount} · {total} total
        </span>
        <button
          type="button"
          className="screen-btn"
          disabled={loading || page >= pageCount}
          onClick={() => void load(applied, page + 1)}
        >
          Next →
        </button>
      </div>

      {notesFor ? (
        <div
          className="modal-overlay print-hidden"
          role="dialog"
          aria-modal="true"
          aria-label={`Technical notes for ${notesFor.doc_number}`}
        >
          <div className="modal history-modal">
            <div className="modal-head">
              <h2>Technical notes — {notesFor.doc_number}</h2>
              <button
                type="button"
                className="modal-x"
                onClick={() => setNotesFor(null)}
                aria-label="Close notes"
              >
                ✕
              </button>
            </div>
            <p className="screen-note">
              Internal staff notes. They never print on the customer copy and never change the
              invoice total.
            </p>
            {notesLoading ? <p className="hint">Loading notes…</p> : null}
            {!notesLoading && notes.length === 0 ? (
              <p className="hint">No notes on this invoice yet.</p>
            ) : null}
            <div className="invoice-notes-list">
              {notes.map((note) => (
                <article key={note.id} className="invoice-note">
                  <div className="invoice-note-meta">
                    <strong>{note.author_name ?? 'Staff'}</strong>
                    <span>{new Date(note.created_at).toLocaleString('en-CA')}</span>
                  </div>
                  <p>{note.body}</p>
                </article>
              ))}
            </div>
            <label className="invoice-note-add">
              Add a note
              <textarea
                className="screen-input"
                value={noteDraft}
                onChange={(e) => setNoteDraft(e.target.value)}
                placeholder="e.g. Tint matched to the 2024 batch; customer warned the sheen will flash."
                rows={3}
                maxLength={2000}
                aria-label="New technical note"
              />
            </label>
            <div className="modal-foot">
              <button type="button" onClick={() => setNotesFor(null)}>
                Close
              </button>
              <button
                type="button"
                className="screen-btn screen-btn-primary"
                disabled={!noteDraft.trim() || noteSaving}
                onClick={() => void saveNote()}
              >
                {noteSaving ? 'Saving…' : 'Save note'}
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {reprint ? (
        <InvoiceView
          invoice={reprint}
          reprint
          autoEmail={false}
          onClose={() => setReprint(null)}
          onNewSale={() => setReprint(null)}
          onToast={onToast}
        />
      ) : null}
    </section>
  )
}
