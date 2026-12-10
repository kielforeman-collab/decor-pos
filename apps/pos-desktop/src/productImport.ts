// Browser-side parsing for the GUI product import (Products screen).
//
// The spreadsheet is read here, in the browser — the file itself is
// never uploaded. Only the parsed rows (as JSON) are POSTed to
// `POST /pos/inventory/import`, where the backend validates them
// again and upserts by SKU. The checks here mirror the backend's
// (`rp_db::product_import::validate_import_row`) so the preview
// shows what will actually be skipped; the backend stays
// authoritative and its result is shown after confirm.
//
// Expected layout: a Benjamin Moore price list. Sheet "EXCEL" when
// present, else the first sheet whose header row carries the
// required import columns (see `parseImportFile`). First row is
// the header:
// SKU | Product Name | French Description | Category | French
// Category Name | Line | Color | Size | Product UPC | MSRP | MAP |
// NET Price | List Price | Brand Code | Brand Discount Y/N |
// Brand Discount | Attention: Net Price Change |
// Attention: New Catalog SKU. Prices arrive as strings like
// "$39.34" — the "$" and commas are stripped before parsing.
//
// A Bennett sundries catalog (MASTER CATALOG sheet) is also
// accepted: its Description maps to Product Name, its Dealer Cost
// maps to NET Price, and it carries no List Price — so the list
// price is derived as dealer cost × SUNDRY_LIST_MARKUP (below)
// and shown in the preview before anything is sent. Rows with no
// Description (the roller rows) get a name composed from Line,
// Surface Type, Length, and Pile Height.

import type { WorkSheet } from 'xlsx'
import type { ProductImportRow } from './types'

export interface PreviewRow {
  data: ProductImportRow
  /** Why this row will be skipped, or null when it is ready. */
  problem: string | null
}

export interface ImportPreview {
  /** Rows that will be sent (problem-free) + rows that will be skipped. */
  rows: PreviewRow[]
  /** Whole-file problem (missing sheet / missing required columns). */
  error: string | null
  /** True when the file had no List Price column, so list prices
   * were derived from dealer cost at the chosen markup. */
  derivedListPrice: boolean
}

type MappedImportField = keyof Omit<ProductImportRow, 'row' | 'source_metadata'>

const EMPTY_ROW: Omit<ProductImportRow, 'row' | 'source_metadata'> = {
  sku: '',
  name: '',
  category: '',
  line: '',
  color: '',
  size: '',
  upc: '',
  msrp: '',
  map: '',
  net_price: '',
  list_price: '',
  brand_code: '',
}

/** Header names we map, normalized (trim + lowercase) → field. */
const HEADER_MAP: Record<string, MappedImportField> = {
  sku: 'sku',
  'product name': 'name',
  category: 'category',
  line: 'line',
  color: 'color',
  size: 'size',
  'product upc': 'upc',
  upc: 'upc',
  barcode: 'upc',
  msrp: 'msrp',
  map: 'map',
  'net price': 'net_price',
  'list price': 'list_price',
  'brand code': 'brand_code',
  // Bennett catalog aliases, after the canonical columns so a file
  // carrying both keeps the canonical mapping.
  description: 'name',
  'dealer cost ($)': 'net_price',
  'upc code': 'upc',
  'size / type': 'size',
  // Enterprise Import Master aliases (the legacy Decor Enterprise
  // template's Inventory sheet): "Item Number" is the SKU and
  // "Standard Cost" is the dealer/net cost; "Department" carries the
  // same kind of value as the BM "Category" header, and "Class" the
  // same kind as "Line". "Fine Line" is deliberately NOT mapped —
  // there is no column for it; it stays in source_metadata verbatim.
  // Department is NOT mapped to department_id — the backend mints a
  // fresh random UUIDv7 for that on every import and there is no
  // departments table.
  'item number': 'sku',
  'standard cost': 'net_price',
  department: 'category',
  class: 'line',
}

/**
 * Default retail markup for a vendor file that supplies a dealer
 * cost but no list price (the Bennett sundries catalog). Kiel's
 * pick, Nov 28, 2026: sell Bennett sundries at 2.4× dealer cost.
 * The import screen lets the user change it per file (see
 * `parseImportFile`); the derived list price is computed here so
 * the preview shows it before anything is sent. The backend never
 * derives a list price — it rejects a row with no List Price — so
 * this markup lives only in the browser parse. Files that carry
 * their own List Price (the BM price list) never touch it.
 */
export const DEFAULT_SUNDRY_LIST_MARKUP = 2.4

/** A markup must be a finite positive multiplier (0 < markup ≤ 100). */
export function markupError(markup: number): string | null {
  if (!Number.isFinite(markup)) return 'markup must be a number'
  if (markup <= 0) return 'markup must be greater than 0'
  if (markup > 100) return 'markup must be 100 or less'
  return null
}

/**
 * Parse a money cell: "$39.34" / "1,234.56" / "39.34" → the amount.
 * Blank → null (no value). Anything else, or a negative, → an
 * error string. This is what catches the malformed shifted row in
 * the real price list, whose price cells hold a SKU ("K7931X-001").
 */
export function moneyCell(value: string): { amount: number | null; error: string | null } {
  const cleaned = value.replace(/[$,]/g, '').trim()
  if (cleaned === '') return { amount: null, error: null }
  const amount = Number(cleaned)
  if (!Number.isFinite(amount)) return { amount: null, error: `price ${JSON.stringify(value)} is not a valid price` }
  if (amount < 0) return { amount: null, error: `price ${JSON.stringify(value)} must not be negative` }
  return { amount, error: null }
}

/** Client-side mirror of the backend row validation. */
export function validatePreviewRow(data: ProductImportRow): string | null {
  if (!data.sku.trim()) return 'SKU is empty'
  if (!data.name.trim()) return `${data.sku.trim()}: Product Name is empty`
  const list = moneyCell(data.list_price)
  if (list.error) return `${data.sku.trim()}: List Price ${list.error}`
  if (list.amount === null) return `${data.sku.trim()}: List Price is missing`
  const net = moneyCell(data.net_price)
  if (net.error) return `${data.sku.trim()}: NET Price ${net.error}`
  if (net.amount === null) return `${data.sku.trim()}: NET Price is missing`
  const msrp = moneyCell(data.msrp)
  if (msrp.error) return `${data.sku.trim()}: MSRP ${msrp.error}`
  const map = moneyCell(data.map)
  if (map.error) return `${data.sku.trim()}: MAP ${map.error}`
  return null
}

const SCIENTIFIC_RE = /^[+-]?\d+(?:\.\d+)?[eE][+-]?\d+$/

/**
 * Convert one spreadsheet cell to trimmed text. Prefers the formatted
 * string (keeps leading zeros on text/custom-formatted UPCs and `$`
 * price labels), but falls back to the exact integer string when Excel
 * General format rendered a long integer (like a 12-digit UPC) in
 * scientific notation (`1.23457E+11`).
 */
function cellText(formatted: unknown, raw: unknown): string {
  const text = String(formatted ?? '').trim()
  if (typeof raw === 'number' && Number.isSafeInteger(raw) && SCIENTIFIC_RE.test(text)) {
    return String(raw)
  }
  return text
}

function sheetToRows(
  XLSX: typeof import('xlsx'),
  sheet: WorkSheet,
  markup: number,
): { rows: ProductImportRow[]; derivedListPrice: boolean } {
  const grid = XLSX.utils.sheet_to_json<unknown[]>(sheet, { header: 1, defval: '', raw: false })
  const rawGrid = XLSX.utils.sheet_to_json<unknown[]>(sheet, { header: 1, defval: '', raw: true })
  if (grid.length === 0) return { rows: [], derivedListPrice: false }
  const rawHeader = (grid[0] as unknown[]).map((cell) => String(cell ?? '').trim())
  const header = rawHeader.map((h) => h.toLowerCase())
  const colIndex = new Map<MappedImportField, number>()
  for (const [name, field] of Object.entries(HEADER_MAP)) {
    if (colIndex.has(field)) continue
    const idx = header.indexOf(name)
    if (idx >= 0) colIndex.set(field, idx)
  }
  for (const required of ['sku', 'name', 'net_price'] as const) {
    if (!colIndex.has(required)) {
      throw new Error(`header is missing required column ${JSON.stringify(required)}`)
    }
  }
  // A file with a net (dealer) cost but no list price gets its list
  // price derived (SUNDRY_LIST_MARKUP); a file with a list price
  // but no net cost still fails row validation, so only the net
  // column is header-required.
  const deriveListPrice = !colIndex.has('list_price')
  // Columns used to compose a name when the row has none (Bennett
  // roller rows carry their identity here, not in Description).
  const surfaceIdx = header.indexOf('surface type')
  const lengthIdx = header.indexOf('length')
  const pileIdx = header.indexOf('pile height')
  const rows: ProductImportRow[] = []
  for (let i = 1; i < grid.length; i++) {
    const cells = grid[i] as unknown[]
    const rawCells = (rawGrid[i] as unknown[] | undefined) ?? []
    const data: ProductImportRow = { row: i + 1, ...EMPTY_ROW }
    for (const [field, idx] of colIndex) {
      data[field] = cellText(cells[idx], rawCells[idx])
    }
    // A UPC that is 11 digits long lost its leading zero (Bennett
    // row 184: 77278311876); UPCs are 12 digits, so pad it. The
    // preview shows the padded value before anything is sent.
    if (/^\d{11}$/.test(data.upc)) {
      data.upc = `0${data.upc}`
    }
    // Rows with no name (Bennett rollers) get one composed from the
    // columns that do identify them.
    if (!data.name.trim()) {
      const parts: string[] = []
      if (data.line.trim()) parts.push(`${data.line.trim()} Roller`)
      if (surfaceIdx >= 0) {
        const surface = cellText(cells[surfaceIdx], rawCells[surfaceIdx])
        if (surface) parts.push(surface)
      }
      if (lengthIdx >= 0) {
        const length = cellText(cells[lengthIdx], rawCells[lengthIdx])
        if (length) parts.push(length)
      }
      if (pileIdx >= 0) {
        const pile = cellText(cells[pileIdx], rawCells[pileIdx])
        if (pile) parts.push(`${pile} pile`)
      }
      data.name = parts.join(', ')
    }
    // No list-price column: derive it from the net (dealer) cost
    // at the chosen markup. An unparseable net is left for
    // validation to report rather than masked by a computed list
    // price. Integer-cents math: net → whole cents, × markup
    // (as hundredths, so 2.4 → 240), round to the cent —
    // binary-float error never reaches the rounding.
    if (deriveListPrice) {
      const net = moneyCell(data.net_price)
      if (!net.error && net.amount !== null) {
        const netCents = Math.round(net.amount * 100)
        const markupHundredths = Math.round(markup * 100)
        data.list_price = (Math.round((netCents * markupHundredths) / 100) / 100).toFixed(2)
      }
    }
    // Preserve every non-empty column from the source spreadsheet row
    // keyed by its original header name so no vendor data is ever lost.
    const meta: Record<string, string> = {}
    for (let c = 0; c < rawHeader.length; c++) {
      const colName = rawHeader[c]
      if (!colName) continue
      const val = cellText(cells[c], rawCells[c])
      if (val !== '') {
        meta[colName] = val
      }
    }
    if (Object.keys(meta).length > 0) {
      data.source_metadata = meta
    }
    // Skip fully blank lines (trailing empty rows in the sheet).
    const { row: _rowNo, source_metadata: _meta, ...fields } = data
    if (Object.values(fields).every((v) => v === '') && Object.keys(meta).length === 0) continue
    rows.push(data)
  }
  return { rows, derivedListPrice: deriveListPrice }
}

/**
 * Does this sheet's first row map to all required import columns
 * (SKU, Product Name, NET Price, after alias mapping)? Used to pick
 * the right sheet out of a multi-sheet workbook.
 */
function sheetHasRequiredColumns(XLSX: typeof import('xlsx'), sheet: WorkSheet): boolean {
  const grid = XLSX.utils.sheet_to_json<unknown[]>(sheet, { header: 1, defval: '', raw: false })
  if (grid.length === 0) return false
  const header = (grid[0] as unknown[]).map((cell) => String(cell ?? '').trim().toLowerCase())
  const fields = new Set<MappedImportField>()
  for (const [name, field] of Object.entries(HEADER_MAP)) {
    if (header.includes(name)) fields.add(field)
  }
  return fields.has('sku') && fields.has('name') && fields.has('net_price')
}

/**
 * Read a .xls, .xlsx, or .csv file picked in the browser and return
 * the preview rows with per-row problems. Sheet choice: "EXCEL"
 * wins when present (the BM price list); otherwise the first sheet
 * whose header row carries the required import columns — that is
 * the Inventory sheet in a multi-sheet Enterprise master, whose
 * first sheet is Instructions. Falls back to the first sheet only
 * when no sheet qualifies, so a file with unusual headers still
 * gets the old behaviour and its header error. `markup` is the
 * list-price multiplier applied only when the file has no List
 * Price column (default {@link DEFAULT_SUNDRY_LIST_MARKUP}); an
 * invalid markup is reported as a whole-file error, not silently
 * corrected.
 */
export async function parseImportFile(
  file: File,
  markup: number = DEFAULT_SUNDRY_LIST_MARKUP,
): Promise<ImportPreview> {
  const badMarkup = markupError(markup)
  if (badMarkup) return { rows: [], error: badMarkup, derivedListPrice: false }
  const XLSX = await import('xlsx')
  const isCsv = file.name.toLowerCase().endsWith('.csv')
  const workbook = isCsv
    ? XLSX.read(await file.text(), { type: 'string' })
    : XLSX.read(await file.arrayBuffer(), { type: 'array' })
  const sheetName = workbook.SheetNames.includes('EXCEL')
    ? 'EXCEL'
    : (workbook.SheetNames.find((name) => sheetHasRequiredColumns(XLSX, workbook.Sheets[name])) ??
      workbook.SheetNames[0])
  if (!sheetName) return { rows: [], error: 'file has no sheets', derivedListPrice: false }
  let parsed: { rows: ProductImportRow[]; derivedListPrice: boolean }
  try {
    parsed = sheetToRows(XLSX, workbook.Sheets[sheetName], markup)
  } catch (e) {
    return { rows: [], error: e instanceof Error ? e.message : String(e), derivedListPrice: false }
  }
  if (parsed.rows.length === 0) return { rows: [], error: 'no data rows found (is the first row the header?)', derivedListPrice: false }
  const seen = new Map<string, number>()
  const rows: PreviewRow[] = parsed.rows.map((data) => {
    let problem = validatePreviewRow(data)
    const sku = data.sku.trim()
    if (!problem && sku) {
      const firstRow = seen.get(sku)
      if (firstRow !== undefined) {
        problem = `duplicate SKU in this file (first seen at row ${firstRow})`
      } else {
        seen.set(sku, data.row)
      }
    }
    return { data, problem }
  })
  return { rows, error: null, derivedListPrice: parsed.derivedListPrice }
}
