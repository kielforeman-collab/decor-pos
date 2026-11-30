// Tests for the browser-side product import parser (src/productImport.ts).
//
// Run with: npm test   (node --test; no extra dependencies)
// The parser is bundled with esbuild and exercised against in-memory
// workbooks built with the xlsx package, plus the two real Enterprise
// master files when they are present on this machine (those two tests
// skip elsewhere, so the suite stays green on any checkout).
//
// The parser itself runs in the browser; these tests drive the same
// code path (parseImportFile on a File) through Node.

import { test } from 'node:test'
import assert from 'node:assert/strict'
import { existsSync, mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createRequire } from 'node:module'
import * as esbuild from 'esbuild'
import * as XLSX from 'xlsx'

const require = createRequire(import.meta.url)

let parser = null
async function loadParser() {
  if (parser) return parser
  const dir = mkdtempSync(join(tmpdir(), 'product-import-test-'))
  const out = join(dir, 'productImport.cjs')
  await esbuild.build({
    entryPoints: ['./src/productImport.ts'],
    bundle: true,
    platform: 'node',
    format: 'cjs',
    outfile: out,
  })
  parser = require(out)
  return parser
}

function workbookBuffer(sheets) {
  const wb = XLSX.utils.book_new()
  for (const [name, aoa] of Object.entries(sheets)) {
    XLSX.utils.book_append_sheet(wb, XLSX.utils.aoa_to_sheet(aoa), name)
  }
  return XLSX.write(wb, { type: 'buffer', bookType: 'xlsx' })
}

async function parse(buffer, name = 'test.xlsx') {
  const { parseImportFile } = await loadParser()
  return parseImportFile(new File([buffer], name))
}

const MASTER_HEADERS = [
  'Item Number', 'Description', 'Department', 'Class', 'Fine Line',
  'Item Type', 'U/M', 'UPC', 'Standard Cost', 'List Price', 'Tint Cost',
]

test('master-style file picks the Inventory sheet over Instructions', async () => {
  const buf = workbookBuffer({
    Instructions: [['How to use this template'], ['Fill in the Inventory sheet']],
    Inventory: [
      MASTER_HEADERS,
      ['K1000-001', 'Regal Select Eggshell', 'Paint', 'Interior', '', 'Regular', 'GAL', '027426123456', '25.00', '39.99', ''],
      ['K1000-002', 'Regal Select Semi-Gloss', 'Paint', 'Interior', '', 'Regular', 'GAL', '027426123457', '26.00', '41.99', ''],
    ],
    Customer: [['Name'], ['Nobody']],
  })
  const res = await parse(buf)
  assert.equal(res.error, null)
  assert.equal(res.rows.length, 2)
  assert.equal(res.rows[0].data.sku, 'K1000-001')
  assert.equal(res.rows[0].data.name, 'Regal Select Eggshell')
  assert.equal(res.rows[0].data.net_price, '25.00')
  assert.equal(res.rows[0].data.list_price, '39.99')
  assert.equal(res.rows[0].problem, null)
  assert.equal(res.rows[1].data.sku, 'K1000-002')
})

test('"Item Number" / "Standard Cost" map to sku / net_price; canonical headers win when both present', async () => {
  const buf = workbookBuffer({
    Inventory: [
      ['SKU', 'Item Number', 'Product Name', 'Description', 'NET Price', 'Standard Cost', 'List Price'],
      ['CANON-1', 'ALIAS-1', 'Canonical Name', 'Alias Name', '10.00', '99.00', '20.00'],
    ],
  })
  const res = await parse(buf)
  assert.equal(res.error, null)
  assert.equal(res.rows.length, 1)
  // Canonical columns win over aliases when a file carries both.
  assert.equal(res.rows[0].data.sku, 'CANON-1')
  assert.equal(res.rows[0].data.name, 'Canonical Name')
  assert.equal(res.rows[0].data.net_price, '10.00')
})

test('"Department" / "Class" map to category / line; blank Class is fine; "Fine Line" stays in source_metadata only', async () => {
  const buf = workbookBuffer({
    Inventory: [
      ['Item Number', 'Description', 'Department', 'Class', 'Fine Line', 'Standard Cost', 'List Price'],
      ['K1000-001', 'Regal Select Eggshell', 'ULTRA SPEC INTERIOR', '0HR46', 'Eggshell', '25.00', '39.99'],
      ['K1000-002', 'Plain Roller', 'Paint Rollers', '', '', '5.00', '12.00'],
    ],
  })
  const res = await parse(buf)
  assert.equal(res.error, null)
  assert.equal(res.rows.length, 2)
  assert.equal(res.rows[0].data.category, 'ULTRA SPEC INTERIOR')
  assert.equal(res.rows[0].data.line, '0HR46')
  // "Fine Line" has no field to map to: it is preserved verbatim in
  // source_metadata and never drives a product field.
  assert.equal(res.rows[0].data.source_metadata['Fine Line'], 'Eggshell')
  // Blank Class → empty line, not an error.
  assert.equal(res.rows[1].data.category, 'Paint Rollers')
  assert.equal(res.rows[1].data.line, '')
  assert.equal(res.rows[1].problem, null)
})

test('"Category" / "Line" win over "Department" / "Class" when a file carries both', async () => {
  const buf = workbookBuffer({
    Inventory: [
      ['SKU', 'Item Number', 'Category', 'Department', 'Line', 'Class', 'Product Name', 'NET Price', 'List Price'],
      ['CANON-1', 'ALIAS-1', 'Canon Cat', 'Alias Dept', 'Canon Line', 'Alias Class', 'Name', '10.00', '20.00'],
    ],
  })
  const res = await parse(buf)
  assert.equal(res.error, null)
  assert.equal(res.rows.length, 1)
  assert.equal(res.rows[0].data.category, 'Canon Cat')
  assert.equal(res.rows[0].data.line, 'Canon Line')
})

test('BM file still reads its EXCEL sheet, not a decoy first sheet', async () => {
  const buf = workbookBuffer({
    Decoy: [
      ['SKU', 'Product Name', 'NET Price', 'List Price'],
      ['DECOY-1', 'Not the BM list', '1.00', '2.00'],
    ],
    EXCEL: [
      ['SKU', 'Product Name', 'NET Price', 'List Price'],
      ['BM-1', 'Ben Moore Paint', '25.00', '39.99'],
    ],
  })
  const res = await parse(buf)
  assert.equal(res.error, null)
  assert.equal(res.rows.length, 1)
  assert.equal(res.rows[0].data.sku, 'BM-1')
})

test('Bennett catalog still parses with derived list prices', async () => {
  const buf = workbookBuffer({
    'MASTER CATALOG': [
      ['SKU', 'Category', 'Line', 'Description', 'Size / Type', 'Surface Type', 'Length', 'Pile Height', 'UPC Code', 'Dealer Cost ($)'],
      ['PN 9999 38', 'Paint Brushes', 'Chinex Professional', '3" Brush', '3"', '', '', '', '077278311876', '5.00'],
      ['RL 123', 'Rollers', 'Pro', '', '9"', 'Smooth', '9"', '3/8"', '077278311877', '7.50'],
    ],
  })
  const res = await parse(buf)
  assert.equal(res.error, null)
  assert.equal(res.derivedListPrice, true)
  assert.equal(res.rows.length, 2)
  assert.equal(res.rows[0].data.name, '3" Brush')
  assert.equal(res.rows[0].data.list_price, '12.00') // 5.00 × 2.4
  // Roller row with no Description gets a composed name.
  assert.equal(res.rows[1].data.name, 'Pro Roller, Smooth, 9", 3/8" pile')
  assert.equal(res.rows[1].data.list_price, '18.00') // 7.50 × 2.4
})

test('no qualifying sheet falls back to the first sheet and reports the header error', async () => {
  const buf = workbookBuffer({
    Instructions: [['How to use this template'], ['Fill in the Inventory sheet']],
    Notes: [['Just some notes']],
  })
  const res = await parse(buf)
  assert.equal(res.rows.length, 0)
  assert.match(res.error, /header is missing required column "sku"/)
})

const REAL_MASTERS = [
  {
    path: '/home/hatch/workspace/user/files/Enterprise_Import_Master_FILLED.xlsx',
    rows: 1423,
    label: 'uploaded master (BM + Bennett)',
  },
  {
    path: '/home/hatch/workspace/your_files/enterprise-import-master/Enterprise_Import_Master_FILLED.xlsx',
    rows: 2771,
    label: 'current master (BM + Bennett + Pintar)',
  },
]

for (const { path, rows, label } of REAL_MASTERS) {
  test(`real file parses cleanly: ${label}`, { skip: !existsSync(path) }, async () => {
    const { parseImportFile } = await loadParser()
    const { readFileSync } = await import('node:fs')
    const res = await parseImportFile(new File([readFileSync(path)], 'Enterprise_Import_Master_FILLED.xlsx'))
    assert.equal(res.error, null)
    assert.equal(res.rows.length, rows)
    const problems = res.rows.filter((r) => r.problem)
    assert.equal(problems.length, 0, `rows with problems: ${JSON.stringify(problems.slice(0, 5))}`)
  })
}

// Department → category and Class → line on real rows, in both
// master copies; blank Class → empty line, not an error.
test('real files carry Department as category and Class as line', { skip: !existsSync(REAL_MASTERS[0].path) }, async () => {
  const { parseImportFile } = await loadParser()
  const { readFileSync } = await import('node:fs')
  for (const { path, label } of REAL_MASTERS) {
    if (!existsSync(path)) continue
    const res = await parseImportFile(new File([readFileSync(path)], 'Enterprise_Import_Master_FILLED.xlsx'))
    const bySku = (sku) => res.rows.find((r) => r.data.sku === sku)
    const bm = bySku('0229B1-004')
    assert.equal(bm.data.category, 'COLORANT BM PREM', `${label}: BM colorant category`)
    assert.equal(bm.data.line, '00229', `${label}: BM colorant line`)
    const blankClass = bySku('YBST HD5 240')
    assert.equal(blankClass.data.category, 'Cages & Handles', `${label}: Bennett category`)
    assert.equal(blankClass.data.line, '', `${label}: blank Class → empty line`)
    assert.equal(blankClass.problem, null, `${label}: blank Class is not a problem`)
    if (label.includes('Pintar')) {
      const pintar = bySku('RF9537')
      assert.equal(pintar.data.category, 'Pintar Brushes', 'Pintar category')
      assert.equal(pintar.data.line, 'RED FROST™', 'Pintar line')
      assert.equal(pintar.data.source_metadata['Fine Line'], 'Angular Sash', 'Fine Line stays in source_metadata')
    }
  }
})
