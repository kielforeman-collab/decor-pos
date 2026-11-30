// Live store currency for the desktop UI.
//
// The store row (GET /admin/store) is the source of truth for the
// currency sales price and validate in — the backend applies it at
// startup and immediately when the Admin screen saves one. `cad()`
// in types.ts is synchronous but the currency arrives async, so this
// module holds a module-level cache: 'Cad' until the first fetch
// after login, then whatever the store row says. Every `cad()` call
// reads the cache at call time, so register, customer and report
// views follow a currency change with no other file changes.
//
// Callers: App.tsx loads it once per login (and re-applies it when
// the Admin screen saves store settings); StoreSetupPrompt applies
// it right after a first-run save.

import { getStoreSettings } from './backofficeApi'
import type { StoreSettingsResponse } from './backofficeTypes'
import type { Money } from './types'

export type StoreCurrency = Money['currency']

/** The seeded placeholder name (`--store-name` default) — a store
 * still carrying it has never been set up. */
export const PLACEHOLDER_STORE_NAME = 'Decor POS Store'

let cached: StoreCurrency = 'Cad'

/** Synchronous read of the cached store currency ('Cad' until the
 * first successful GET /admin/store after login). */
export function getStoreCurrency(): StoreCurrency {
  return cached
}

/** Parse a store-row currency code (`'CAD'` / `'USD'`, any case)
 * into the `Money` currency union; `null` when it is not a
 * supported code, so a bad row can never corrupt the cache. */
export function parseStoreCurrency(code: string | null | undefined): StoreCurrency | null {
  const normalized = (code ?? '').trim().toUpperCase()
  if (normalized === 'CAD') return 'Cad'
  if (normalized === 'USD') return 'Usd'
  return null
}

/** Apply a store-row currency code to the cache (unknown codes are
 * ignored, leaving the previous value alone) and return the
 * currency now in effect. */
export function setStoreCurrency(code: string | null | undefined): StoreCurrency {
  const parsed = parseStoreCurrency(code)
  if (parsed) cached = parsed
  return cached
}

/** Fetch GET /admin/store, cache its currency, and return the
 * response (callers also use the row to decide first-run setup).
 * Throws on failure — a 403 for a role without `SyncIngest`
 * (Cashier) is expected and must be caught by the caller. */
export async function loadStoreCurrency(): Promise<StoreSettingsResponse> {
  const resp = await getStoreSettings()
  setStoreCurrency(resp.store.currency)
  return resp
}

/** Whether a store row still looks like the fresh-seed placeholder
 * from `Edge::ensure_configured_store`: the seed leaves the
 * jurisdiction blank (tax then prices as 0%) and names the store
 * after the `--store-name` default. */
export function isUnconfiguredStore(store: {
  name: string
  country_code: string
  region_code: string
}): boolean {
  return (
    !store.country_code.trim() ||
    !store.region_code.trim() ||
    !store.name.trim() ||
    store.name.trim() === PLACEHOLDER_STORE_NAME
  )
}
