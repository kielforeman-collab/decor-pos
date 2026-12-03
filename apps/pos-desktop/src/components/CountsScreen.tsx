// Physical Counts — start scoped counts with a frozen on-hand
// snapshot, enter counted quantities by picker or barcode scan,
// review the variance against the snapshot, and reconcile
// variances to the inventory ledger.
//
// A count starts with a scope (optional name + category / line /
// vendor filters; empty = whole store). The snapshot is taken at
// start: variance is reported against it even if sales land
// while the count is open (sales are not frozen). A barcode scan
// adds to the running counted quantity for that product
// (`increment`); the picker records an absolute quantity. Each
// scan can carry a per-line reason, which is posted with the
// adjustment. Only scanned lines post `count_adj` entries;
// uncounted snapshot lines stay outstanding.

import { useCallback, useEffect, useState } from 'react'
import { listVendors, scanBarcode, searchProducts, type Vendor } from '../api'
import {
  getCountVariance,
  listCounts,
  reconcileCount,
  scanCount,
  startCount,
} from '../backofficeApi'
import type { CountSnapshotLine, PhysicalCount } from '../backofficeTypes'
import { parseScannerInput } from '../scan'
import { fmtQty, type ProductSearchResult } from '../types'
import { ProductPicker } from './ScreenBits'

function sheetResult(line: CountSnapshotLine): ProductSearchResult {
  return {
    product_id: line.product_id,
    sku: line.sku,
    name: line.name,
    base_uom: 'ea',
    list_price: '0',
    standard_cost: line.unit_cost,
    msrp: null,
    map: null,
    manufacturer_code: null,
    container_volume_ml: null,
    upc: null,
    category: null,
    line_code: null,
    color_name: null,
    size_code: null,
    source_metadata: null,
    on_hand: line.snapshot_qty,
  }
}

export default function CountsScreen({
  storeId,
  onToast,
}: {
  storeId: string | null
  onToast: (msg: string) => void
}) {
  const [counts, setCounts] = useState<PhysicalCount[]>([])
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [picked, setPicked] = useState<ProductSearchResult | null>(null)
  const [countedQty, setCountedQty] = useState('')
  const [scanReason, setScanReason] = useState('')
  const [scanText, setScanText] = useState('')
  const [showStart, setShowStart] = useState(false)
  const [startName, setStartName] = useState('')
  const [startCategory, setStartCategory] = useState('')
  const [startLine, setStartLine] = useState('')
  const [startVendorId, setStartVendorId] = useState('')
  const [vendors, setVendors] = useState<Vendor[]>([])
  const [loading, setLoading] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const selected = counts.find((c) => c.id === selectedId) ?? null

  const load = useCallback(async () => {
    if (!storeId) return
    setLoading(true)
    setError(null)
    try {
      const list = await listCounts(storeId)
      setCounts(list)
      setSelectedId((prev) => (prev && list.some((c) => c.id === prev) ? prev : list[0]?.id ?? null))
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [storeId])

  useEffect(() => {
    void load()
  }, [load])

  useEffect(() => {
    listVendors().then(setVendors).catch(() => setVendors([]))
  }, [])

  async function doStart() {
    if (!storeId) return
    setBusy(true)
    setError(null)
    try {
      const created = await startCount(storeId, {
        name: startName.trim() || undefined,
        category: startCategory.trim() || undefined,
        line_code: startLine.trim() || undefined,
        vendor_id: startVendorId || undefined,
      })
      onToast(
        `Physical count ${created.id.slice(0, 8)} started — ${created.snapshot_lines.length} product(s) snapshotted.`,
      )
      setShowStart(false)
      setStartName('')
      setStartCategory('')
      setStartLine('')
      setStartVendorId('')
      await load()
      setSelectedId(created.id)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doScan() {
    if (!selected || !picked) {
      setError('Pick a product to scan.')
      return
    }
    if (!countedQty.trim() || Number.isNaN(Number(countedQty))) {
      setError('Enter a valid counted quantity.')
      return
    }
    setBusy(true)
    setError(null)
    try {
      const updated = await scanCount(selected.id, picked.product_id, countedQty.trim(), {
        reason: scanReason.trim() || undefined,
      })
      setCounts((prev) => prev.map((c) => (c.id === updated.id ? updated : c)))
      setPicked(null)
      setCountedQty('')
      setScanReason('')
      onToast(`Recorded ${picked.sku} = ${countedQty.trim()}.`)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  // Barcode scan: the same hooks the counter uses — the real
  // `scan_barcode` parser (Tauri) or its TS mirror on the dev
  // path, then the UPC lookup with a SKU fallback. Each scan
  // adds to the running counted quantity for that product.
  async function doBarcodeScan() {
    if (!selected) return
    const parsed = parseScannerInput(scanText)
    if (!parsed) {
      setError('Enter or scan a barcode.')
      return
    }
    setBusy(true)
    setError(null)
    try {
      const result = await scanBarcode(scanText)
      const code = result.barcode
      let found = await searchProducts({ barcode: code, limit: 1 })
      if (found.length === 0) found = await searchProducts({ sku: code, limit: 1 })
      if (found.length === 0) throw new Error(`Unknown barcode / SKU: ${code}`)
      const product = found[0]
      const updated = await scanCount(selected.id, product.product_id, String(parsed.qty), {
        increment: true,
      })
      setCounts((prev) => prev.map((c) => (c.id === updated.id ? updated : c)))
      const line = updated.snapshot_lines.find((l) => l.product_id === product.product_id)
      onToast(
        `Scanned ${product.sku} +${parsed.qty} (running counted: ${line?.counted_qty ?? parsed.qty}).`,
      )
      setScanText('')
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doReconcile() {
    if (!selected) return
    setBusy(true)
    setError(null)
    try {
      const res = await reconcileCount(selected.id)
      onToast(`Count reconciled (${res.adjustments.length} ledger adjustment(s)).`)
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doRefreshVariance() {
    if (!selected) return
    setBusy(true)
    setError(null)
    try {
      const report = await getCountVariance(selected.id)
      onToast(
        `Variance: ${report.summary.counted_lines} counted, ${report.summary.uncounted_lines} uncounted, ` +
          `over ${fmtQty(report.summary.over_qty)} / under ${fmtQty(report.summary.under_qty)} (net ${fmtQty(report.summary.net_value)} at cost).`,
      )
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  if (!storeId) {
    return (
      <section className="screen">
        <p className="screen-empty">Loading store…</p>
      </section>
    )
  }

  return (
    <section className="screen" aria-label="Physical counts">
      <div className="screen-head">
        <h2>Physical counts</h2>
        <div className="screen-actions">
          <button type="button" className="screen-btn" disabled={loading} onClick={() => void load()}>
            {loading ? 'Loading…' : 'Refresh'}
          </button>
          <button
            type="button"
            className="screen-btn screen-btn-primary"
            disabled={busy}
            onClick={() => setShowStart((prev) => !prev)}
          >
            {showStart ? 'Cancel' : '+ Start count'}
          </button>
        </div>
      </div>

      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>✕</button>
        </div>
      )}

      {showStart && (
        <div className="screen-panel">
          <h3>Start a count</h3>
          <p className="screen-empty">
            On-hand is snapshotted for every product in scope when the count starts; variance is
            reported against that snapshot. Leave all filters blank for a whole-store count.
          </p>
          <div className="screen-form-row">
            <label>
              Name (optional)
              <input
                className="screen-input"
                value={startName}
                onChange={(e) => setStartName(e.target.value)}
                placeholder="Year-end 2026"
                maxLength={200}
              />
            </label>
            <label>
              Category
              <input
                className="screen-input"
                value={startCategory}
                onChange={(e) => setStartCategory(e.target.value)}
                placeholder="INTERIOR"
              />
            </label>
            <label>
              Line code
              <input
                className="screen-input"
                value={startLine}
                onChange={(e) => setStartLine(e.target.value)}
                placeholder="00229"
              />
            </label>
            <label>
              Vendor (brand)
              <select
                className="screen-input"
                value={startVendorId}
                onChange={(e) => setStartVendorId(e.target.value)}
              >
                <option value="">All vendors</option>
                {vendors.map((v) => (
                  <option key={v.id} value={v.id}>
                    {v.display_name ?? v.name}
                  </option>
                ))}
              </select>
            </label>
            <button type="button" className="screen-btn screen-btn-primary" disabled={busy} onClick={() => void doStart()}>
              Start count &amp; snapshot
            </button>
          </div>
        </div>
      )}

      <div className="screen-split">
        <div className="screen-panel">
          <h3>Counts ({counts.length})</h3>
          {counts.length === 0 ? (
            <p className="screen-empty">No physical counts yet — start one above.</p>
          ) : (
            <table className="screen-table screen-table-clickable">
              <thead>
                <tr>
                  <th>Count</th>
                  <th>Status</th>
                  <th className="num">Sheet</th>
                  <th className="num">Counted</th>
                  <th>Created</th>
                </tr>
              </thead>
              <tbody>
                {counts.map((c) => (
                  <tr
                    key={c.id}
                    className={selected?.id === c.id ? 'selected' : ''}
                    onClick={() => setSelectedId(c.id)}
                  >
                    <td className="mono">{c.name ?? c.id.slice(0, 8)}</td>
                    <td>{c.status}</td>
                    <td className="num">{c.snapshot_lines.length}</td>
                    <td className="num">{c.variance.counted_lines}</td>
                    <td className="mono">{c.created_at.slice(0, 10)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>

        <div className="screen-panel">
          <h3>Count detail</h3>
          {!selected ? (
            <p className="screen-empty">Pick a count on the left.</p>
          ) : (
            <>
              <dl className="screen-facts">
                <div><dt>ID</dt><dd className="mono">{selected.id.slice(0, 8)}…</dd></div>
                {selected.name && (<div><dt>Name</dt><dd>{selected.name}</dd></div>)}
                <div><dt>Status</dt><dd>{selected.status}</dd></div>
                <div><dt>Scope</dt><dd>
                  {[selected.filter_category, selected.filter_line].filter(Boolean).join(' / ') || 'Whole store'}
                  {selected.filter_vendor_id ? ` · vendor ${selected.filter_vendor_id.slice(0, 8)}` : ''}
                </dd></div>
                <div><dt>Sheet lines</dt><dd className="mono">{selected.snapshot_lines.length}</dd></div>
                <div><dt>Counted</dt><dd className="mono">{selected.variance.counted_lines} · {selected.variance.uncounted_lines} uncounted</dd></div>
                <div><dt>Variance</dt><dd className="mono">
                  {selected.variance.lines_with_variance} line(s) · over {fmtQty(selected.variance.over_qty)} ({fmtQty(selected.variance.over_value)} at cost) · under {fmtQty(selected.variance.under_qty)} ({fmtQty(selected.variance.under_value)} at cost)
                </dd></div>
                <div><dt>Reconciled at</dt><dd className="mono">{selected.counted_at ? selected.counted_at.slice(0, 19).replace('T', ' ') : '—'}</dd></div>
              </dl>

              {selected.status === 'open' && (
                <div className="screen-sub">
                  <h4>Scan / record counted quantity</h4>
                  <div className="screen-form-row">
                    <label>
                      Barcode scan (each scan adds to the running count)
                      <input
                        className="screen-input mono"
                        value={scanText}
                        onChange={(e) => setScanText(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') {
                            e.preventDefault()
                            void doBarcodeScan()
                          }
                        }}
                        placeholder="Scan a barcode…"
                      />
                    </label>
                    <button type="button" className="screen-btn" disabled={busy || !scanText.trim()} onClick={() => void doBarcodeScan()}>
                      Record scan
                    </button>
                  </div>
                  <ProductPicker
                    onAdd={(p) => {
                      setPicked(p)
                      setCountedQty(p.on_hand ?? '0')
                    }}
                    placeholder="Or search product by SKU or name to count…"
                  />
                  {picked && (
                    <div className="screen-form-row">
                      <label>
                        Product
                        <input className="screen-input mono" value={`${picked.sku} — ${picked.name}`} disabled />
                      </label>
                      <label>
                        Counted qty
                        <input
                          className="screen-input screen-qty"
                          inputMode="decimal"
                          value={countedQty}
                          onChange={(e) => setCountedQty(e.target.value)}
                        />
                      </label>
                      <label>
                        Reason (optional)
                        <input
                          className="screen-input"
                          value={scanReason}
                          onChange={(e) => setScanReason(e.target.value)}
                          placeholder="damaged, found in back…"
                          maxLength={200}
                        />
                      </label>
                      <button type="button" className="screen-btn screen-btn-primary" disabled={busy} onClick={() => void doScan()}>
                        Record count
                      </button>
                    </div>
                  )}
                  <div className="screen-actions">
                    <button
                      type="button"
                      className="screen-btn"
                      disabled={busy}
                      onClick={() => void doRefreshVariance()}
                    >
                      Variance report
                    </button>
                    <button
                      type="button"
                      className="screen-btn screen-btn-primary"
                      disabled={busy || selected.lines.length === 0}
                      onClick={() => void doReconcile()}
                    >
                      Reconcile count &amp; post adjustments
                    </button>
                  </div>
                </div>
              )}

              <div className="screen-sub">
                <h4>Count sheet — click a row to count it</h4>
                {selected.snapshot_lines.length === 0 ? (
                  <p className="screen-empty">No lines snapshotted yet.</p>
                ) : (
                  <table className="screen-table screen-table-clickable">
                    <thead>
                      <tr>
                        <th>SKU</th>
                        <th>Product</th>
                        <th className="num">Snapshot</th>
                        <th className="num">Counted</th>
                        <th className="num">Variance</th>
                        <th>Reason</th>
                      </tr>
                    </thead>
                    <tbody>
                      {selected.snapshot_lines.map((l) => (
                        <tr
                          key={l.product_id}
                          onClick={() => {
                            if (selected.status !== 'open') return
                            setPicked(sheetResult(l))
                            setCountedQty(l.counted_qty ?? l.snapshot_qty)
                            setScanReason(l.reason ?? '')
                          }}
                        >
                          <td className="mono">{l.sku}</td>
                          <td>{l.name}</td>
                          <td className="num">{fmtQty(l.snapshot_qty)}</td>
                          <td className="num">{l.counted_qty === null ? '—' : fmtQty(l.counted_qty)}</td>
                          <td className="num">{l.variance_qty === null ? 'not counted' : fmtQty(l.variance_qty)}</td>
                          <td>{l.reason ?? ''}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
              </div>

              {selected.adjustments.length > 0 && (
                <div className="screen-sub">
                  <h4>Posted adjustments</h4>
                  <table className="screen-table">
                    <thead>
                      <tr>
                        <th>Product ID</th>
                        <th className="num">Snapshot</th>
                        <th className="num">Before</th>
                        <th className="num">Counted</th>
                        <th className="num">Adjustment</th>
                        <th>Reason</th>
                      </tr>
                    </thead>
                    <tbody>
                      {selected.adjustments.map((a) => (
                        <tr key={a.product_id}>
                          <td className="mono">{a.product_id.slice(0, 8)}…</td>
                          <td className="num">{fmtQty(a.snapshot_qty)}</td>
                          <td className="num">{fmtQty(a.on_hand_before)}</td>
                          <td className="num">{fmtQty(a.counted_qty)}</td>
                          <td className="num">{fmtQty(a.adjustment)}</td>
                          <td>{a.reason ?? ''}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </section>
  )
}
