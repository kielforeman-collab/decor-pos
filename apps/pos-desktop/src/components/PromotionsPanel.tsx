// Promotional pricing (Wave 4 #5, migration 0030): time-boxed
// product- or category-scoped promos, fixed price or percent off
// list. At the till the final unit price is
// min(matrix/level price, promo candidate), so a promo never
// raises a price above the customer's level price.

import { useCallback, useEffect, useState } from 'react'
import { searchProducts } from '../api'
import { createPromotion, endPromotion, listPromotions } from '../backofficeApi'
import type { Promotion } from '../backofficeTypes'
import type { ProductSearchResult } from '../types'

function todayStr(): string {
  return new Date().toISOString().slice(0, 10)
}

function plusDaysStr(days: number): string {
  const d = new Date()
  d.setUTCDate(d.getUTCDate() + days)
  return d.toISOString().slice(0, 10)
}

type PromoStatus = 'Active' | 'Upcoming' | 'Expired' | 'Ended'

function statusOf(p: Promotion, today: string): PromoStatus {
  if (!p.active) return 'Ended'
  if (today < p.start_date) return 'Upcoming'
  if (today > p.end_date) return 'Expired'
  return 'Active'
}

export default function PromotionsPanel({
  onToast,
}: {
  onToast: (msg: string) => void
}) {
  const [promos, setPromos] = useState<Promotion[]>([])
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  // Create form.
  const [name, setName] = useState('')
  const [scope, setScope] = useState<'product' | 'category'>('product')
  const [productQuery, setProductQuery] = useState('')
  const [productResults, setProductResults] = useState<ProductSearchResult[]>([])
  const [picked, setPicked] = useState<ProductSearchResult | null>(null)
  const [category, setCategory] = useState('')
  const [valueKind, setValueKind] = useState<'price' | 'pct'>('pct')
  const [value, setValue] = useState('')
  const [startDate, setStartDate] = useState(todayStr())
  const [endDate, setEndDate] = useState(plusDaysStr(13))

  const load = useCallback(async () => {
    setLoading(true)
    setError(null)
    try {
      setPromos(await listPromotions(true))
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void load()
  }, [load])

  async function doProductSearch(q: string) {
    setProductQuery(q)
    setPicked(null)
    if (q.trim().length < 2) {
      setProductResults([])
      return
    }
    try {
      setProductResults(await searchProducts({ q: q.trim(), limit: 8 }))
    } catch {
      setProductResults([])
    }
  }

  async function doCreate() {
    setSaving(true)
    setError(null)
    try {
      const created = await createPromotion({
        name: name.trim(),
        product_id: scope === 'product' ? (picked?.product_id ?? null) : null,
        category: scope === 'category' ? category.trim() : null,
        promo_price: valueKind === 'price' ? value.trim() : null,
        pct_off: valueKind === 'pct' ? value.trim() : null,
        start_date: startDate,
        end_date: endDate,
      })
      onToast(`Promotion “${created.name}” created.`)
      setName('')
      setValue('')
      setPicked(null)
      setProductQuery('')
      setProductResults([])
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  async function doEnd(p: Promotion) {
    setError(null)
    try {
      await endPromotion(p.id)
      onToast(`Promotion “${p.name}” ended.`)
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  const today = todayStr()
  const canCreate =
    name.trim() !== '' &&
    value.trim() !== '' &&
    startDate !== '' &&
    endDate !== '' &&
    (scope === 'product' ? picked !== null : category.trim() !== '')

  return (
    <div className="screen-panel">
      <div className="screen-head" style={{ marginBottom: 8 }}>
        <h3>Promotions ({promos.length})</h3>
        <div className="screen-actions">
          <button type="button" className="screen-btn" disabled={loading} onClick={() => void load()}>
            {loading ? 'Loading…' : 'Refresh'}
          </button>
        </div>
      </div>

      <p className="screen-note" style={{ marginBottom: 8 }}>
        A promotion prices at min(matrix/level price, promo price) — it never raises a price above the
        customer’s level price, and percent-off is taken off list (no stacking on a level discount).
        When several promos match a line, the lowest price wins.
      </p>

      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          <button type="button" className="banner-x" aria-label="Dismiss error" onClick={() => setError(null)}>✕</button>
        </div>
      )}

      <div className="screen-form-row">
        <label>
          Name
          <input
            className="screen-input"
            value={name}
            placeholder="e.g. Interior paint week"
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <label>
          Scope
          <select
            className="screen-input"
            value={scope}
            onChange={(e) => setScope(e.target.value as 'product' | 'category')}
          >
            <option value="product">One product</option>
            <option value="category">Product category</option>
          </select>
        </label>
        {scope === 'product' ? (
          <label>
            Product (search SKU / name)
            <input
              className="screen-input"
              value={picked ? `${picked.sku} — ${picked.name}` : productQuery}
              placeholder="Type to search…"
              onChange={(e) => void doProductSearch(e.target.value)}
            />
          </label>
        ) : (
          <label>
            Category
            <input
              className="screen-input"
              value={category}
              placeholder="e.g. INTERIOR"
              onChange={(e) => setCategory(e.target.value)}
            />
          </label>
        )}
      </div>

      {scope === 'product' && !picked && productResults.length > 0 && (
        <table className="screen-table screen-table-clickable" style={{ marginBottom: 8 }}>
          <tbody>
            {productResults.map((r) => (
              <tr
                key={r.product_id}
                onClick={() => {
                  setPicked(r)
                  setProductResults([])
                }}
              >
                <td className="mono">{r.sku}</td>
                <td>{r.name}</td>
                <td>{r.category ?? '—'}</td>
                <td className="num">{r.list_price}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      <div className="screen-form-row">
        <label>
          Value
          <select
            className="screen-input"
            value={valueKind}
            onChange={(e) => setValueKind(e.target.value as 'price' | 'pct')}
          >
            <option value="pct">Percent off list</option>
            <option value="price">Fixed promo price</option>
          </select>
        </label>
        <label>
          {valueKind === 'pct' ? 'Percent off (0–100)' : 'Promo price'}
          <input
            className="screen-input"
            inputMode="decimal"
            value={value}
            placeholder={valueKind === 'pct' ? '25' : '79.99'}
            onChange={(e) => setValue(e.target.value)}
          />
        </label>
        <label>
          Start date
          <input
            type="date"
            className="screen-input"
            value={startDate}
            onChange={(e) => setStartDate(e.target.value)}
          />
        </label>
        <label>
          End date
          <input
            type="date"
            className="screen-input"
            value={endDate}
            onChange={(e) => setEndDate(e.target.value)}
          />
        </label>
        <button
          type="button"
          className="screen-btn screen-btn-primary"
          disabled={saving || !canCreate}
          onClick={() => void doCreate()}
        >
          {saving ? 'Creating…' : 'Create promotion'}
        </button>
      </div>

      {promos.length === 0 ? (
        <p className="screen-empty">No promotions yet.</p>
      ) : (
        <table className="screen-table">
          <thead>
            <tr>
              <th>Name</th>
              <th>Scope</th>
              <th className="num">Value</th>
              <th>Dates</th>
              <th>Status</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {promos.map((p) => {
              const status = statusOf(p, today)
              return (
                <tr key={p.id}>
                  <td>{p.name}</td>
                  <td className="mono">
                    {p.product_id ? `product ${p.product_id.slice(0, 8)}…` : `category ${p.category ?? ''}`}
                  </td>
                  <td className="num">
                    {p.promo_price !== null ? p.promo_price : `${p.pct_off ?? ''}% off`}
                  </td>
                  <td className="mono">
                    {p.start_date} → {p.end_date}
                  </td>
                  <td>{status}</td>
                  <td className="num">
                    {(status === 'Active' || status === 'Upcoming') && (
                      <button type="button" className="screen-btn" onClick={() => void doEnd(p)}>
                        End
                      </button>
                    )}
                  </td>
                </tr>
              )
            })}
          </tbody>
        </table>
      )}
    </div>
  )
}
