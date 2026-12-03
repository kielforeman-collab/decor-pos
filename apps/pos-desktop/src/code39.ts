// Code 39 barcode encoder for the Avery 5160 label sheet.
//
// No dependency: each character is 9 elements alternating bar /
// space, starting with a bar; a `1` bit is a wide element (3 units),
// a `0` is narrow (1 unit). Exactly three wide elements per
// character. The encoded text is wrapped in `*` start/stop
// characters, with one narrow space between characters.
//
// The ZPL roll print uses Code 128 (df-hw); the sheet fallback uses
// Code 39 because it renders exactly from divs/SVG with no font or
// library. Any scanner reads Code 39, and the human-readable text
// under the bars always shows the exact barcode value.
//
// Characters outside the Code 39 set are replaced with `-` (the
// text under the bars still shows the original value), and input is
// uppercased — Code 39 has no lowercase.

export interface Code39Element {
  /** True for a bar, false for a space. */
  bar: boolean
  /** True for a wide (3-unit) element, false for narrow (1-unit). */
  wide: boolean
}

/** 9-bit patterns, bits alternate bar/space starting with a bar. */
const PATTERNS: Record<string, string> = {
  '0': '000110100',
  '1': '100100001',
  '2': '001100001',
  '3': '101100000',
  '4': '000110001',
  '5': '100110000',
  '6': '001110000',
  '7': '000100101',
  '8': '100100100',
  '9': '001100100',
  A: '100001001',
  B: '001001001',
  C: '101001000',
  D: '000011001',
  E: '100011000',
  F: '001011000',
  G: '000001101',
  H: '100001100',
  I: '001001100',
  J: '000011100',
  K: '100000011',
  L: '001000011',
  M: '101000010',
  N: '000010011',
  O: '100010010',
  P: '001010010',
  Q: '000000111',
  R: '100000110',
  S: '001000110',
  T: '000010110',
  U: '110000001',
  V: '011000001',
  W: '111000000',
  X: '010010001',
  Y: '110010000',
  Z: '011010000',
  '-': '010000101',
  '.': '110000100',
  ' ': '011000100',
  '*': '010010100',
  $: '010101000',
  '/': '010100010',
  '+': '010001010',
  '%': '000101010',
}

/** Width of `elements` in narrow-bar units (wide = 3). */
export function code39Width(elements: Code39Element[]): number {
  return elements.reduce((sum, el) => sum + (el.wide ? 3 : 1), 0)
}

/**
 * Encode `text` as Code 39 elements, wrapped in `*` start/stop.
 * Lowercase is uppercased; characters outside the Code 39 set are
 * replaced with `-` (the human-readable text is unaffected).
 */
export function encodeCode39(text: string): Code39Element[] {
  const chars = `*${text
    .toUpperCase()
    .split('')
    .map((c) => (c in PATTERNS ? c : '-'))
    .join('')}*`
  const elements: Code39Element[] = []
  for (const [index, ch] of [...chars].entries()) {
    if (index > 0) {
      // One narrow space between characters.
      elements.push({ bar: false, wide: false })
    }
    const pattern = PATTERNS[ch]
    for (let i = 0; i < pattern.length; i++) {
      elements.push({ bar: i % 2 === 0, wide: pattern[i] === '1' })
    }
  }
  return elements
}
