// Barcode labels — shelf and bin labels with SKU, price, and barcode
// (decompile idea #10, `FrmInventoryBarCodeLabels`).
//
// Pick products from the searchable catalog, set copies per product,
// then either preview/print an Avery 5160 sheet (3 columns x 10 rows,
// 30 labels per sheet) on any printer, or send the run to the
// configured ZPL label printer. Label content is the shelf-tag
// content: SKU, name, list price, barcode = UPC when stored, else
// the SKU (Code 128 on ZPL, Code 39 on the sheet — see code39.ts).
// The sheet's first-label position (row/column) skips cells on a
// partly-used sheet, like the old app's spinners.

import { useEffect, useRef, useState } from 'react'
import { searchProducts } from '../api'
import {
  previewBarcodeLabels,
  printBarcodeLabels,
} from '../backofficeApi'
import type { BarcodeLabelsResponse } from '../backofficeTypes'
import { code39Width, encodeCode39 } from '../code39'
import { cad, fmtMoney, type ProductSearchResult } from '../types'

const AVERY_COLUMNS = 3
const AVERY_ROWS = 10
const LABELS_PER_SHEET = AVERY_COLUMNS * AVERY_ROWS

interface RunItem {
  product: ProductSearchResult
  copies: number
}

function BarcodeSvg({ value }: { value: string }) {
  const elements = encodeCode39(value)
  const width = code39Width(elements)
  let cursor = 0
  const bars = elements.map((el, i) => {
    const at = cursor
    cursor += el.wide ? 3 : 1
    if (!el.bar) return null
    return <rect key={i} x={at} y={0} width={el.wide ? 3 : 1} height={40} fill="#000" />
  })
  return (
    <svg
      className="label-barcode"
      viewBox={`0 0 ${width} 40`}
      preserveAspectRatio="none"
      role="img"
      aria-label={`Barcode ${value}`}
    >
      {bars}
    </svg>
  )
}

export default function LabelsScreen({
  onToast,
}: {
  onToast: (msg: string) => void
}) {
  const [q, setQ] = useState('')
  const [results, setResults] = useState<ProductSearchResult[]>([])
  const [items, setItems] = useState<RunItem[]>([])
  const [startRow, setStartRow] = useState(1)
  const [startColumn, setStartColumn] = useState(1)
  const [preview, setPreview] = useState<BarcodeLabelsResponse | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [printResult, setPrintResult] = useState<string | null>(null)
  const searchTimer = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    if (!q.trim()) {
      setResults([])
      return
    }
    if (searchTimer.current) clearTimeout(searchTimer.current)
    searchTimer.current = setTimeout(() => {
      searchProducts({ q: q.trim(), limit: 50 })
        .then(setResults)
        .catch(() => setResults([]))
    }, 200)
    return () => {
      if (searchTimer.current) clearTimeout(searchTimer.current)
    }
  }, [q])

  function addProduct(product: ProductSearchResult, copies = 1) {
    setItems((prev) => {
      const found = prev.find((i) => i.product.product_id === product.product_id)
      if (found) {
        return prev.map((i) =>
          i.product.product_id === product.product_id
            ? { ...i, copies: Math.min(99, i.copies + copies) }
            : i,
        )
      }
      return [...prev, { product, copies }]
    })
    setPreview(null)
  }

  function addAllResults() {
    for (const r of results) addProduct(r, 1)
  }

  function setCopies(productId: string, copies: number) {
    const clamped = Math.max(1, Math.min(99, Math.floor(copies) || 1))
    setItems((prev) =>
      prev.map((i) =>
        i.product.product_id === productId ? { ...i, copies: clamped } : i,
      ),
    )
    setPreview(null)
  }

  function removeItem(productId: string) {
    setItems((prev) => prev.filter((i) => i.product.product_id !== productId))
    setPreview(null)
  }

  function requestBody() {
    return {
      items: items.map((i) => ({
        product_id: i.product.product_id,
        copies: i.copies,
      })),
      start_row: startRow,
      start_column: startColumn,
    }
  }

  async function doPreview() {
    if (items.length === 0) {
      setError('Add at least one product to the run first.')
      return
    }
    setBusy(true)
    setError(null)
    setPrintResult(null)
    try {
      const res = await previewBarcodeLabels(requestBody())
      setPreview(res)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function doPrintZpl() {
    if (items.length === 0) {
      setError('Add at least one product to the run first.')
      return
    }
    setBusy(true)
    setError(null)
    setPrintResult(null)
    try {
      const res = await printBarcodeLabels(requestBody())
      setPrintResult(
        `${res.labels_printed} label${res.labels_printed === 1 ? '' : 's'} sent to ${res.printer}.`,
      )
      onToast(`${res.labels_printed} barcode labels sent to the label printer.`)
    } catch (e) {
      // The backend 503s with a plain message when no ZPL label
      // printer is configured — show it, don't pretend it printed.
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  const totalCopies = items.reduce((sum, i) => sum + i.copies, 0)

  // Sheet pages: start-offset blanks, then one cell per label,
  // 30 cells per page.
  const pages: (BarcodeLabelsResponse['labels'][number] | null)[][] = []
  if (preview) {
    const cells: (BarcodeLabelsResponse['labels'][number] | null)[] = [
      ...Array<null>(preview.start_offset).fill(null),
      ...preview.labels,
    ]
    for (let i = 0; i < cells.length; i += LABELS_PER_SHEET) {
      const page = cells.slice(i, i + LABELS_PER_SHEET)
      while (page.length < LABELS_PER_SHEET) page.push(null)
      pages.push(page)
    }
  }

  return (
    <section className="screen" aria-label="Barcode labels">
      <div className="screen-head">
        <h2>Barcode labels</h2>
        <div className="screen-actions">
          <button
            type="button"
            className="screen-btn screen-btn-primary"
            disabled={busy || items.length === 0}
            onClick={() => void doPreview()}
          >
            {busy ? 'Working…' : 'Preview sheet'}
          </button>
          <button
            type="button"
            className="screen-btn"
            disabled={busy || items.length === 0}
            onClick={() => void doPrintZpl()}
          >
            Print to ZPL printer
          </button>
          <button
            type="button"
            className="screen-btn"
            disabled={!preview}
            onClick={() => window.print()}
          >
            Print sheet
          </button>
        </div>
      </div>
      <p className="screen-note">
        Shelf and bin labels — SKU, name, list price, barcode (UPC when stored, else the
        SKU). The sheet is Avery 5160 (3 × 10, 30 per sheet); the ZPL print goes to the
        label printer set in Admin → Store hardware.
      </p>
      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>✕</button>
        </div>
      )}
      {printResult && <p className="screen-note">{printResult}</p>}

      <div className="screen-split">
        <div className="screen-panel">
          <h3>Pick products</h3>
          <input
            className="screen-input"
            type="search"
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder="Search products by SKU, name, or UPC…"
            aria-label="Search products"
          />
          {results.length > 0 && (
            <>
              <button
                type="button"
                className="screen-btn"
                onClick={addAllResults}
              >
                Add all {results.length} result{results.length === 1 ? '' : 's'}
              </button>
              <table className="screen-table">
                <thead>
                  <tr>
                    <th>SKU</th>
                    <th>Name</th>
                    <th className="num">List</th>
                    <th>UPC</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {results.map((r) => (
                    <tr key={r.product_id}>
                      <td className="mono">{r.sku}</td>
                      <td>{r.name}</td>
                      <td className="num">
                        {fmtMoney(cad(r.list_price))}
                      </td>
                      <td className="mono">{r.upc ?? '—'}</td>
                      <td>
                        <button
                          type="button"
                          className="screen-btn"
                          onClick={() => addProduct(r, 1)}
                        >
                          Add
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </>
          )}
          {q.trim() && results.length === 0 && (
            <p className="screen-empty">No products match “{q.trim()}”.</p>
          )}
        </div>

        <div className="screen-panel">
          <h3>
            Label run ({items.length} product{items.length === 1 ? '' : 's'}, {totalCopies}{' '}
            label{totalCopies === 1 ? '' : 's'})
          </h3>
          {items.length === 0 ? (
            <p className="screen-empty">
              Nothing in the run yet — search and add products, or add all results.
            </p>
          ) : (
            <table className="screen-table">
              <thead>
                <tr>
                  <th>SKU</th>
                  <th>Name</th>
                  <th className="num">Copies</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {items.map((item) => (
                  <tr key={item.product.product_id}>
                    <td className="mono">{item.product.sku}</td>
                    <td>{item.product.name}</td>
                    <td className="num">
                      <input
                        className="screen-input screen-qty"
                        type="number"
                        min={1}
                        max={99}
                        value={item.copies}
                        onChange={(e) =>
                          setCopies(item.product.product_id, Number(e.target.value))
                        }
                        aria-label={`Copies for ${item.product.sku}`}
                      />
                    </td>
                    <td>
                      <button
                        type="button"
                        className="screen-btn"
                        onClick={() => removeItem(item.product.product_id)}
                      >
                        Remove
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <div className="screen-sub">
            <label>
              First label row (1–{AVERY_ROWS}){' '}
              <input
                className="screen-input screen-qty"
                type="number"
                min={1}
                max={AVERY_ROWS}
                value={startRow}
                onChange={(e) =>
                  setStartRow(Math.max(1, Math.min(AVERY_ROWS, Number(e.target.value) || 1)))
                }
              />
            </label>
            <label>
              First label column (1–{AVERY_COLUMNS}){' '}
              <input
                className="screen-input screen-qty"
                type="number"
                min={1}
                max={AVERY_COLUMNS}
                value={startColumn}
                onChange={(e) =>
                  setStartColumn(
                    Math.max(1, Math.min(AVERY_COLUMNS, Number(e.target.value) || 1)),
                  )
                }
              />
            </label>
            <span className="screen-note-inline">
              Skips cells on a partly-used sheet. ZPL roll printing ignores the start
              position.
            </span>
          </div>
        </div>
      </div>

      {preview && (
        <>
          <p className="screen-note">
            {preview.total_labels} label{preview.total_labels === 1 ? '' : 's'} —{' '}
            {pages.length} sheet{pages.length === 1 ? '' : 's'} of 30.
            {preview.start_offset > 0 &&
              ` First ${preview.start_offset} cell${preview.start_offset === 1 ? '' : 's'} left blank.`}
          </p>
          <div id="label-sheet">
            {pages.map((page, pi) => (
              <div className="label-page" key={pi}>
                {page.map((label, ci) => (
                  <div className="label-cell" key={ci}>
                    {label && (
                      <>
                        <div className="label-name">{label.name}</div>
                        <div className="label-sku">{label.sku}</div>
                        <div className="label-price">{fmtMoney(label.price)}</div>
                        <BarcodeSvg value={label.barcode} />
                        <div className="label-barcode-text">{label.barcode}</div>
                      </>
                    )}
                  </div>
                ))}
              </div>
            ))}
          </div>
          <details>
            <summary>ZPL for the first label (what the ZPL printer receives)</summary>
            <pre className="screen-pre">{preview.labels[0]?.zpl ?? ''}</pre>
          </details>
        </>
      )}
    </section>
  )
}
