// Tests for the batched product-import upload (src/importBatches.ts).
//
// Run with: npm test   (node --test; no extra dependencies)
// The helper is bundled with esbuild and exercised with a fake
// import fn, so no backend is needed. The helper itself is pure
// TypeScript with only type imports, so the bundle is trivial.

import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createRequire } from 'node:module'
import * as esbuild from 'esbuild'

const require = createRequire(import.meta.url)

let batches = null
async function loadBatches() {
  if (batches) return batches
  const dir = mkdtempSync(join(tmpdir(), 'import-batches-test-'))
  const out = join(dir, 'importBatches.cjs')
  await esbuild.build({
    entryPoints: ['./src/importBatches.ts'],
    bundle: true,
    platform: 'node',
    format: 'cjs',
    outfile: out,
  })
  batches = require(out)
  return batches
}

function makeRows(n) {
  return Array.from({ length: n }, (_, i) => ({
    row: i + 2,
    sku: `SKU-${i}`,
    name: `Product ${i}`,
    category: '',
    line: '',
    color: '',
    size: '',
    upc: '',
    msrp: '',
    map: '',
    net_price: '1.00',
    list_price: '2.00',
    brand_code: '',
  }))
}

test('600 rows upload in 3 batches of 250/250/100 and accumulate totals', async () => {
  const { importRowsInBatches, IMPORT_BATCH_SIZE } = await loadBatches()
  assert.equal(IMPORT_BATCH_SIZE, 250)
  const calls = []
  const seenFlags = []
  const fake = async (rows, refreshTypeUom) => {
    calls.push(rows.length)
    seenFlags.push(refreshTypeUom)
    return { created: rows.length - 1, updated: 1, failed: 0, failures: [] }
  }
  const progress = []
  const res = await importRowsInBatches(makeRows(600), true, fake, (p) => progress.push({ ...p }))
  assert.deepEqual(calls, [250, 250, 100])
  assert.deepEqual(seenFlags, [true, true, true])
  assert.equal(res.created, 597)
  assert.equal(res.updated, 3)
  assert.equal(res.failed, 0)
  assert.deepEqual(res.failures, [])
  assert.deepEqual(
    progress.map((p) => p.done),
    [250, 500, 600],
  )
  assert.deepEqual(
    progress.map((p) => p.total),
    [600, 600, 600],
  )
  assert.equal(progress[0].created, 249)
  assert.equal(progress[2].created, 597)
  assert.equal(progress[2].updated, 3)
})

test('per-row failures accumulate across batches', async () => {
  const { importRowsInBatches } = await loadBatches()
  let n = 0
  const fake = async (rows) => {
    n += 1
    return {
      created: rows.length - 1,
      updated: 0,
      failed: 1,
      failures: [{ row: n, sku: `BAD-${n}`, reason: 'bad row' }],
    }
  }
  const res = await importRowsInBatches(makeRows(500), false, fake, () => {})
  assert.equal(res.failed, 2)
  assert.equal(res.failures.length, 2)
  assert.equal(res.failures[0].sku, 'BAD-1')
  assert.equal(res.failures[1].sku, 'BAD-2')
})

test('a failing batch stops the loop and reports partial totals', async () => {
  const { importRowsInBatches, ImportBatchError } = await loadBatches()
  let calls = 0
  const fake = async (rows) => {
    calls += 1
    if (calls === 2) throw new Error('connection reset')
    return { created: rows.length, updated: 0, failed: 0, failures: [] }
  }
  const progress = []
  await assert.rejects(
    importRowsInBatches(makeRows(600), false, fake, (p) => progress.push({ ...p })),
    (err) => {
      assert.ok(err instanceof ImportBatchError)
      assert.equal(err.name, 'ImportBatchError')
      assert.match(err.message, /Import stopped after 250 of 600 rows: connection reset/)
      assert.deepEqual(err.progress, { done: 250, total: 600, created: 250, updated: 0, failed: 0 })
      return true
    },
  )
  assert.equal(calls, 2)
  assert.deepEqual(
    progress.map((p) => p.done),
    [250],
  )
})

test('a single batch fires one progress update', async () => {
  const { importRowsInBatches } = await loadBatches()
  const calls = []
  const fake = async (rows) => {
    calls.push(rows.length)
    return { created: 90, updated: 10, failed: 0, failures: [] }
  }
  const progress = []
  const res = await importRowsInBatches(makeRows(100), false, fake, (p) => progress.push({ ...p }))
  assert.deepEqual(calls, [100])
  assert.equal(progress.length, 1)
  assert.deepEqual(progress[0], { done: 100, total: 100, created: 90, updated: 10, failed: 0 })
  assert.equal(res.created, 90)
})

test('empty row list calls nothing and returns zero totals', async () => {
  const { importRowsInBatches } = await loadBatches()
  let calls = 0
  let progressCalls = 0
  const res = await importRowsInBatches([], false, async () => {
    calls += 1
    return { created: 1, updated: 0, failed: 0, failures: [] }
  }, () => {
    progressCalls += 1
  })
  assert.equal(calls, 0)
  assert.equal(progressCalls, 0)
  assert.deepEqual(res, { created: 0, updated: 0, failed: 0, failures: [] })
})
