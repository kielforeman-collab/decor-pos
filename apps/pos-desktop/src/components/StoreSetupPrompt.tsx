// First-run store setup prompt — shown once after an Admin signs in
// while the store row still looks like the fresh-seed placeholder
// (blank jurisdiction / default name). Collects the store name, the
// country/province tax preset and the currency, then saves through
// the existing POST /admin/store endpoint. The currency cache is
// updated immediately after save, so the till prices in the new
// currency with no restart. Dismissing skips setup for the session;
// the Admin screen holds the same fields for later.
//
// Field names, values and the preset-picker behaviour follow the
// AdminScreen store form: country `US`/`CA`, region as an upper-case
// code (`BC`, `ON`, `CA`, `TX` …), currency `USD`/`CAD`, and clicking
// a shipped preset fills country, region and currency together.

import { useState } from 'react'
import { updateStoreSettings } from '../backofficeApi'
import type { StoreProfile, StoreSettingsResponse } from '../backofficeTypes'
import { PLACEHOLDER_STORE_NAME, setStoreCurrency } from '../storeCurrency'

function fmtRatePct(decimalStr: string): string {
  const n = Number(decimalStr)
  if (!Number.isFinite(n)) return decimalStr
  return `${(n * 100).toFixed(3).replace(/\.?0+$/, '')}%`
}

export default function StoreSetupPrompt({
  settings,
  onSaved,
  onDismiss,
}: {
  settings: StoreSettingsResponse
  onSaved: (store: StoreProfile) => void
  onDismiss: () => void
}) {
  const store = settings.store
  const [name, setName] = useState(
    store.name.trim() === PLACEHOLDER_STORE_NAME ? '' : store.name,
  )
  const [countryCode, setCountryCode] = useState(store.country_code)
  const [regionCode, setRegionCode] = useState(store.region_code)
  const [currency, setCurrency] = useState(
    store.currency === 'CAD' || store.currency === 'USD'
      ? store.currency
      : store.country_code === 'CA'
        ? 'CAD'
        : 'USD',
  )
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const selectedPreset =
    countryCode && regionCode
      ? (settings.available_presets.find(
          (p) => p.country_code === countryCode && p.region_code === regionCode,
        ) ?? null)
      : null

  async function save(e: React.FormEvent) {
    e.preventDefault()
    if (!name.trim()) {
      setError('Give the store a name.')
      return
    }
    if (!countryCode) {
      setError('Pick a country so tax prices from the right preset.')
      return
    }
    if (!regionCode.trim()) {
      setError('Enter the province / state code (e.g. BC) so the tax preset matches.')
      return
    }
    setSaving(true)
    setError(null)
    try {
      const resp = await updateStoreSettings({
        name: name.trim(),
        country_code: countryCode,
        region_code: regionCode.trim().toUpperCase(),
        currency,
      })
      // The saved currency takes effect immediately — no restart.
      setStoreCurrency(resp.store.currency)
      onSaved(resp.store)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="modal-overlay" role="dialog" aria-modal="true" aria-label="Set up your store">
      <div className="modal" style={{ maxWidth: 680, width: '94vw', maxHeight: '90vh', overflowY: 'auto' }}>
        <div className="modal-head">
          <h2>Set up your store</h2>
          <button type="button" className="modal-x" aria-label="Skip store setup" onClick={onDismiss} disabled={saving}>
            ✕
          </button>
        </div>

        <p className="screen-note">
          This store has no name or tax jurisdiction yet, so sales would price at 0% tax. Set it up
          once here — you can change any of it later in Admin → Store &amp; tax.
        </p>

        {error && (
          <div className="error" role="alert" style={{ marginTop: 10 }}>
            <span>{error}</span>
            <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>✕</button>
          </div>
        )}

        <form onSubmit={(e) => void save(e)} style={{ marginTop: 12 }}>
          <div className="screen-form-row">
            <label>
              Store name
              <input
                className="screen-input"
                value={name}
                disabled={saving}
                placeholder="North Shore Decorating Centre"
                onChange={(e) => setName(e.target.value)}
                required
              />
            </label>
          </div>
          <div className="screen-form-row">
            <label>
              Country
              <select
                className="screen-input"
                value={countryCode}
                disabled={saving}
                onChange={(e) => {
                  setCountryCode(e.target.value)
                  setCurrency(e.target.value === 'CA' ? 'CAD' : 'USD')
                }}
              >
                <option value="">Pick a country…</option>
                <option value="US">US — United States</option>
                <option value="CA">CA — Canada</option>
              </select>
            </label>
            <label>
              Province / State
              <input
                className="screen-input mono"
                value={regionCode}
                disabled={saving}
                placeholder="e.g. BC, ON, CA, TX, WA"
                onChange={(e) => setRegionCode(e.target.value.toUpperCase())}
              />
            </label>
            <label>
              Currency
              <select
                className="screen-input"
                value={currency}
                disabled={saving}
                onChange={(e) => setCurrency(e.target.value)}
              >
                <option value="USD">USD</option>
                <option value="CAD">CAD</option>
              </select>
            </label>
          </div>

          {selectedPreset ? (
            <p className="screen-note" style={{ marginBottom: 8 }}>
              Tax preset{' '}
              <span className="mono">
                {selectedPreset.country_code}-{selectedPreset.region_code}
              </span>
              : <span className="mono">{fmtRatePct(selectedPreset.total_rate)}</span> combined
              {selectedPreset.components.map((c) => ` · ${c.kind} ${fmtRatePct(c.rate)}`).join('')}
              {selectedPreset.eco_fee_rule_count > 0 &&
                ` · ${selectedPreset.eco_fee_rule_count} eco-fee rule${selectedPreset.eco_fee_rule_count === 1 ? '' : 's'}`}
              . Preset rates are development defaults — verify against statutory schedules before
              live production.
            </p>
          ) : countryCode && regionCode ? (
            <p className="screen-note" style={{ marginBottom: 8 }}>
              No built-in tax preset matches{' '}
              <span className="mono">
                {countryCode}-{regionCode}
              </span>
              . Sales would calculate 0% tax until a supported jurisdiction is selected.
            </p>
          ) : null}

          <div className="screen-sub">
            <h4>Shipped US / CA presets</h4>
            <p className="screen-note" style={{ marginBottom: 6 }}>
              Click a preset to fill country, province / state, and currency.
            </p>
            <table className="screen-table screen-table-clickable">
              <thead>
                <tr>
                  <th>Jurisdiction</th>
                  <th className="num">Tax rate</th>
                  <th className="num">Eco rules</th>
                </tr>
              </thead>
              <tbody>
                {settings.available_presets.map((p) => {
                  const active = p.country_code === countryCode && p.region_code === regionCode
                  return (
                    <tr
                      key={`${p.country_code}-${p.region_code}`}
                      className={active ? 'selected' : ''}
                      onClick={() => {
                        if (saving) return
                        setCountryCode(p.country_code)
                        setRegionCode(p.region_code)
                        setCurrency(p.country_code === 'CA' ? 'CAD' : 'USD')
                      }}
                    >
                      <td className="mono">
                        {p.country_code}-{p.region_code}
                      </td>
                      <td className="num">{fmtRatePct(p.total_rate)}</td>
                      <td className="num">{p.eco_fee_rule_count}</td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>

          <div className="modal-foot">
            <button type="button" className="screen-btn screen-btn-ghost" disabled={saving} onClick={onDismiss}>
              Skip for now
            </button>
            <button type="submit" className="screen-btn screen-btn-primary complete-btn" disabled={saving}>
              {saving ? 'Saving…' : 'Save store setup'}
            </button>
          </div>
        </form>
      </div>
    </div>
  )
}
