// Tests for the Code 39 barcode encoder (src/code39.ts), used by
// the Avery 5160 label sheet.
//
// Run with: npm test   (node --test; no extra dependencies)
// The encoder is bundled with esbuild and exercised in Node, the
// same way productImport.test.mjs drives src/productImport.ts.

import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import * as esbuild from 'esbuild'

let code39 = null
async function loadCode39() {
  if (code39) return code39
  const dir = mkdtempSync(join(tmpdir(), 'code39-test-'))
  const out = join(dir, 'code39.cjs')
  await esbuild.build({
    entryPoints: ['./src/code39.ts'],
    bundle: true,
    platform: 'node',
    format: 'cjs',
    outfile: out,
    logLevel: 'silent',
  })
  code39 = await import(out)
  return code39
}

function patternOf(elements) {
  return elements.map((el) => `${el.bar ? 'B' : 's'}${el.wide ? 'W' : 'n'}`).join(' ')
}

test('every pattern has exactly three wide elements and starts with a bar', async () => {
  const { encodeCode39 } = await loadCode39()
  // Single digit: '*' + '0' + '*' with inter-character gaps.
  const els = encodeCode39('0')
  // 3 chars x 9 elements + 2 gaps = 29 elements.
  assert.equal(els.length, 29)
  assert.equal(els[0].bar, true)
  // The middle character is '0' (elements 10..18): 000110100.
  const zero = els.slice(10, 19)
  assert.equal(patternOf(zero), 'Bn sn Bn sW BW sn BW sn Bn')
  const wides = zero.filter((el) => el.wide).length
  assert.equal(wides, 3)
})

test('start/stop asterisks wrap the text', async () => {
  const { encodeCode39 } = await loadCode39()
  const els = encodeCode39('A')
  // First char '*' = 010010100: narrow bar, wide space, ...
  const first = els.slice(0, 9)
  assert.equal(patternOf(first), 'Bn sW Bn sn BW sn BW sn Bn')
  const last = els.slice(-9)
  assert.deepEqual(last, first)
})

test('lowercase is uppercased and unknown characters become dashes', async () => {
  const { encodeCode39 } = await loadCode39()
  const lower = encodeCode39('a')
  const upper = encodeCode39('A')
  assert.deepEqual(lower, upper)
  const weird = encodeCode39('!')
  const dash = encodeCode39('-')
  assert.deepEqual(weird, dash)
})

test('width counts wide elements as 3 units', async () => {
  const { encodeCode39, code39Width } = await loadCode39()
  // '1' alone: '*' (15 units: 9 elements, 3 wide) + gap 1 +
  // '1' (100100001: 3 wide, 6 narrow = 15) + gap 1 + '*' (15)
  // = 15 + 1 + 15 + 1 + 15 = 47.
  const els = encodeCode39('1')
  assert.equal(code39Width(els), 47)
  // A 12-digit UPC: 14 chars x 15 units + 13 gaps = 223.
  const upc = encodeCode39('012345678905')
  assert.equal(code39Width(upc), 223)
})

test('a SKU barcode encodes without throwing', async () => {
  const { encodeCode39, code39Width } = await loadCode39()
  const els = encodeCode39('BM-REGAL-1G')
  assert.ok(code39Width(els) > 0)
  assert.ok(els.every((el) => typeof el.bar === 'boolean' && typeof el.wide === 'boolean'))
})
