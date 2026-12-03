// Price-list matrix (decompile idea #17) + bulk cost/price updates
// (idea #11). Products × the four price levels, server-paged so
// the catalog stays usable at 2,771+ rows. Level prices come from
// the matrix engine; the Price Basis under each level name is
// derived from the winning rule ("List price" when no rule
// matches, "20% off list" for Gold, ...). Inline edits and bulk
// updates are guarded by the server's min-margin floor.

import { useCallback, useEffect, useState } from 'react'
import {
  applyBulkMatrixUpdate,
  getPriceMatrix,
  previewBulkMatrixUpdate,
  updateMatrixProduct,
} from '../backofficeApi'
import type {
  BulkMatrixChange,
  BulkMatrixPreview,
  BulkMatrixResult,
  PriceMatrixRow,
} from '../backofficeTypes'
import { cad, fmtMoney } from '../types'

const PAGE_SIZE = 25

function marginLabel(margin: string | null): string {
  if (margin === null) return '—'
  return `${Number(margin).toFixed(1)}%`
}

function priceLabel(price: string): string {
  return fmtMoney(cad(price))
}

interface RowDraft {
  list_price: string
  standard_cost: string
}

export default function PriceListMatrixScreen({
  onToast,
}: {
  onToast: (msg: string) => void
}) {
  const [q, setQ] = useState('')
  const [category, setCategory] = useState('')
  const [lineCode, setLineCode] = useState('')
  const [manufacturerCode, setManufacturerCode] = useState('')
  const [applied, setApplied] = useState({ q: '', category: '', lineCode: '', manufacturerCode: '' })
  const [page, setPage] = useState(1)
  const [rows, setRows] = useState<PriceMatrixRow[]>([])
  const [total, setTotal] = useState(0)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [drafts, setDrafts] = useState<Record<string, RowDraft>>({})
  const [savingId, setSavingId] = useState<string | null>(null)

  // Bulk update state.
  const [costOn, setCostOn] = useState(false)
  const [costKind, setCostKind] = useState<'percent' | 'amount'>('percent')
  const [costValue, setCostValue] = useState('')
  const [listOn, setListOn] = useState(false)
  const [listKind, setListKind] = useState<'percent' | 'amount'>('percent')
  const [listValue, setListValue] = useState('')
  const [preview, setPreview] = useState<BulkMatrixPreview | null>(null)
  const [bulkBusy, setBulkBusy] = useState(false)
  const [bulkResult, setBulkResult] = useState<BulkMatrixResult | null>(null)
  const [bulkError, setBulkError] = useState<string | null>(null)

  const load = useCallback(async () => {
    setLoading(true)
    setError(null)
    try {
      const res = await getPriceMatrix({
        q: applied.q || undefined,
        category: applied.category || undefined,
        line_code: applied.lineCode || undefined,
        manufacturer_code: applied.manufacturerCode || undefined,
        page,
        page_size: PAGE_SIZE,
      })
      setRows(res.rows)
      setTotal(res.total)
      const next: Record<string, RowDraft> = {}
      for (const r of res.rows) {
        next[r.product_id] = { list_price: r.list_price, standard_cost: r.standard_cost }
      }
      setDrafts(next)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [applied, page])

  useEffect(() => {
    void load()
  }, [load])

  const totalPages = Math.max(1, Math.ceil(total / PAGE_SIZE))
  const levels = rows[0]?.levels ?? []

  function applyFilters() {
    setApplied({ q: q.trim(), category: category.trim(), lineCode: lineCode.trim(), manufacturerCode: manufacturerCode.trim() })
    setPage(1)
    setPreview(null)
    setBulkResult(null)
  }

  function clearFilters() {
    setQ('')
    setCategory('')
    setLineCode('')
    setManufacturerCode('')
    setApplied({ q: '', category: '', lineCode: '', manufacturerCode: '' })
    setPage(1)
    setPreview(null)
    setBulkResult(null)
  }

  function bulkRequest() {
    const cost_change: BulkMatrixChange | null = costOn && costValue.trim() !== ''
      ? { kind: costKind, value: costValue.trim() }
      : null
    const list_change: BulkMatrixChange | null = listOn && listValue.trim() !== ''
      ? { kind: listKind, value: listValue.trim() }
      : null
    return {
      q: applied.q || null,
      category: applied.category || null,
      line_code: applied.lineCode || null,
      manufacturer_code: applied.manufacturerCode || null,
      cost_change,
      list_change,
    }
  }

  async function doPreview() {
    setBulkBusy(true)
    setBulkError(null)
    setBulkResult(null)
    try {
      setPreview(await previewBulkMatrixUpdate(bulkRequest()))
    } catch (e) {
      setBulkError(e instanceof Error ? e.message : String(e))
    } finally {
      setBulkBusy(false)
    }
  }

  async function doApply() {
    setBulkBusy(true)
    setBulkError(null)
    try {
      const res = await applyBulkMatrixUpdate(bulkRequest())
      setBulkResult(res)
      setPreview(null)
      onToast(`Bulk update applied to ${res.updated} product(s)${res.skipped.length > 0 ? `, ${res.skipped.length} skipped` : ''}.`)
      await load()
    } catch (e) {
      setBulkError(e instanceof Error ? e.message : String(e))
    } finally {
      setBulkBusy(false)
    }
  }

  async function saveRow(row: PriceMatrixRow) {
    const draft = drafts[row.product_id]
    if (!draft) return
    setSavingId(row.product_id)
    setError(null)
    try {
      const updated = await updateMatrixProduct(row.product_id, {
        list_price: draft.list_price.trim(),
        standard_cost: draft.standard_cost.trim(),
      })
      setRows((prev) => prev.map((r) => (r.product_id === row.product_id ? updated : r)))
      setDrafts((prev) => ({
        ...prev,
        [row.product_id]: { list_price: updated.list_price, standard_cost: updated.standard_cost },
      }))
      onToast(`Saved ${updated.sku}.`)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSavingId(null)
    }
  }

  return (
    <div className="screen-panel">
      <div className="screen-head">
        <h3>Price List Matrix</h3>
        <div className="screen-actions">
          <button type="button" className="screen-btn" disabled={loading} onClick={() => void load()}>
            {loading ? 'Loading…' : 'Refresh'}
          </button>
        </div>
      </div>

      <p className="screen-note">
        Every price level across the catalog in one grid. Level prices are computed by the matrix
        engine (the same prices the till charges); the basis under each level is the winning
        rule&apos;s — &ldquo;List price&rdquo; when no rule matches. Editing a cost or list price
        is guarded by the min-margin floor: an edit that would push a level&apos;s margin below
        its floor is rejected.
      </p>

      <div className="screen-form-row" style={{ flexWrap: 'wrap' }}>
        <label>
          Search (SKU, name, UPC)
          <input type="search" className="screen-input" value={q} onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter') applyFilters() }} />
        </label>
        <label>
          Category
          <input type="text" className="screen-input" value={category} onChange={(e) => setCategory(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter') applyFilters() }} />
        </label>
        <label>
          Line
          <input type="text" className="screen-input" value={lineCode} onChange={(e) => setLineCode(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter') applyFilters() }} />
        </label>
        <label>
          Brand
          <input type="text" className="screen-input" value={manufacturerCode} onChange={(e) => setManufacturerCode(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter') applyFilters() }} />
        </label>
        <button type="button" className="screen-btn screen-btn-primary" onClick={applyFilters}>Apply filters</button>
        <button type="button" className="screen-btn" onClick={clearFilters}>Clear</button>
      </div>

      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>✕</button>
        </div>
      )}

      {rows.length === 0 && !loading ? (
        <p className="screen-empty">No products match these filters.</p>
      ) : (
        <>
          <table className="screen-table">
            <thead>
              <tr>
                <th>SKU</th>
                <th>Product</th>
                <th className="num">Cost</th>
                <th className="num">List</th>
                {levels.map((l) => (
                  <th key={l.price_level_id} className="num">
                    {l.name}
                    <div style={{ fontWeight: 400, fontSize: '0.8em' }}>{l.price_basis}</div>
                  </th>
                ))}
                <th />
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => {
                const draft = drafts[row.product_id]
                const changed =
                  draft !== undefined &&
                  (draft.list_price.trim() !== row.list_price ||
                    draft.standard_cost.trim() !== row.standard_cost)
                return (
                  <tr key={row.product_id}>
                    <td className="mono">{row.sku}</td>
                    <td>
                      {row.name}
                      <div style={{ fontSize: '0.8em', opacity: 0.75 }}>
                        {[row.category, row.line_code, row.manufacturer_code].filter(Boolean).join(' · ') || '—'}
                      </div>
                    </td>
                    <td className="num">
                      <input
                        className="screen-input screen-qty"
                        inputMode="decimal"
                        aria-label={`Standard cost for ${row.sku}`}
                        value={draft?.standard_cost ?? row.standard_cost}
                        onChange={(e) =>
                          setDrafts((prev) => ({
                            ...prev,
                            [row.product_id]: {
                              list_price: prev[row.product_id]?.list_price ?? row.list_price,
                              standard_cost: e.target.value,
                            },
                          }))
                        }
                      />
                    </td>
                    <td className="num">
                      <input
                        className="screen-input screen-qty"
                        inputMode="decimal"
                        aria-label={`List price for ${row.sku}`}
                        value={draft?.list_price ?? row.list_price}
                        onChange={(e) =>
                          setDrafts((prev) => ({
                            ...prev,
                            [row.product_id]: {
                              list_price: e.target.value,
                              standard_cost: prev[row.product_id]?.standard_cost ?? row.standard_cost,
                            },
                          }))
                        }
                      />
                    </td>
                    {row.levels.map((l) => (
                      <td key={l.price_level_id} className="num">
                        {priceLabel(l.price)}
                        <div style={{ fontSize: '0.8em', opacity: 0.75 }}>
                          {marginLabel(l.margin_pct)} margin
                          {l.floor_applied ? ' · floor' : ''}
                        </div>
                      </td>
                    ))}
                    <td>
                      <button
                        type="button"
                        className="screen-btn"
                        disabled={!changed || savingId === row.product_id}
                        onClick={() => void saveRow(row)}
                      >
                        {savingId === row.product_id ? 'Saving…' : 'Save'}
                      </button>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>

          <div className="screen-actions" style={{ marginTop: 8, justifyContent: 'space-between' }}>
            <span className="screen-note">
              {total} product{total === 1 ? '' : 's'} — page {page} of {totalPages}
            </span>
            <span>
              <button type="button" className="screen-btn" disabled={page <= 1 || loading} onClick={() => setPage((p) => Math.max(1, p - 1))}>
                Previous
              </button>{' '}
              <button type="button" className="screen-btn" disabled={page >= totalPages || loading} onClick={() => setPage((p) => p + 1)}>
                Next
              </button>
            </span>
          </div>
        </>
      )}

      <h4 style={{ marginTop: '1.5rem' }}>Bulk cost / price update</h4>
      <p className="screen-note">
        Applies to the filtered set above (all {total} matching product{total === 1 ? '' : 's'}).
        Preview first: it shows the affected count and before/after samples without writing
        anything. Rows that would go negative or breach the min-margin floor are skipped on
        apply, with their reasons listed.
      </p>
      <div className="screen-form-row" style={{ flexWrap: 'wrap' }}>
        <label style={{ display: 'flex', gap: 4, alignItems: 'center' }}>
          <input type="checkbox" checked={costOn} onChange={(e) => setCostOn(e.target.checked)} />
          Cost
        </label>
        <select className="screen-input" value={costKind} disabled={!costOn} onChange={(e) => setCostKind(e.target.value as 'percent' | 'amount')}>
          <option value="percent">% change</option>
          <option value="amount">fixed amount</option>
        </select>
        <input
          className="screen-input screen-qty"
          inputMode="decimal"
          placeholder={costKind === 'percent' ? 'e.g. 5 for +5%' : 'e.g. 1.50'}
          disabled={!costOn}
          value={costValue}
          onChange={(e) => setCostValue(e.target.value)}
        />
        <label style={{ display: 'flex', gap: 4, alignItems: 'center' }}>
          <input type="checkbox" checked={listOn} onChange={(e) => setListOn(e.target.checked)} />
          List
        </label>
        <select className="screen-input" value={listKind} disabled={!listOn} onChange={(e) => setListKind(e.target.value as 'percent' | 'amount')}>
          <option value="percent">% change</option>
          <option value="amount">fixed amount</option>
        </select>
        <input
          className="screen-input screen-qty"
          inputMode="decimal"
          placeholder={listKind === 'percent' ? 'e.g. 5 for +5%' : 'e.g. 1.50'}
          disabled={!listOn}
          value={listValue}
          onChange={(e) => setListValue(e.target.value)}
        />
        <button
          type="button"
          className="screen-btn"
          disabled={bulkBusy || (!costOn && !listOn)}
          onClick={() => void doPreview()}
        >
          {bulkBusy ? 'Working…' : 'Preview'}
        </button>
        <button
          type="button"
          className="screen-btn screen-btn-primary"
          disabled={bulkBusy || preview === null}
          onClick={() => void doApply()}
        >
          Apply bulk update
        </button>
      </div>

      {bulkError && (
        <div className="error" role="alert">
          <span>{bulkError}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setBulkError(null)}>✕</button>
        </div>
      )}

      {preview && (
        <div style={{ marginTop: 8 }}>
          <p className="screen-note">
            Preview: {preview.affected_count} product{preview.affected_count === 1 ? '' : 's'} would be affected.
          </p>
          <table className="screen-table">
            <thead>
              <tr>
                <th>SKU</th>
                <th className="num">Cost before → after</th>
                <th className="num">List before → after</th>
                <th>Would skip?</th>
              </tr>
            </thead>
            <tbody>
              {preview.samples.map((s) => (
                <tr key={s.product_id}>
                  <td className="mono">{s.sku}</td>
                  <td className="num">{priceLabel(s.old_cost)} → {priceLabel(s.new_cost)}</td>
                  <td className="num">{priceLabel(s.old_list)} → {priceLabel(s.new_list)}</td>
                  <td>{s.skip_reason ?? '—'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {bulkResult && (
        <div style={{ marginTop: 8 }}>
          <p className="screen-note">
            Applied to {bulkResult.updated} product{bulkResult.updated === 1 ? '' : 's'}
            {bulkResult.skipped.length > 0 ? `, ${bulkResult.skipped.length} skipped:` : '.'}
          </p>
          {bulkResult.skipped.length > 0 && (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>SKU</th>
                  <th>Reason</th>
                </tr>
              </thead>
              <tbody>
                {bulkResult.skipped.map((s) => (
                  <tr key={s.product_id}>
                    <td className="mono">{s.sku}</td>
                    <td>{s.reason}</td>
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
