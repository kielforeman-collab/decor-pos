// Shared theme picker — the same five builtin themes on every
// surface. A plain <select>: it works with a mouse, touch, and
// keyboard, and needs no theme-specific styling of its own (it
// inherits the surface's tokens). The desktop keeps its existing
// top-bar dropdown; this is for the mobile PWA, contractor portal,
// and storefront headers.

import type { BuiltinThemeId } from './themes'
import { BUILTIN_THEMES } from './themes'

export interface ThemeSelectProps {
  themeId: string
  onSetTheme: (id: BuiltinThemeId) => void
  /** Compact label shown before the select. Defaults to "Theme". */
  label?: string
}

export default function ThemeSelect({ themeId, onSetTheme, label = 'Theme' }: ThemeSelectProps) {
  return (
    <label
      style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontWeight: 600 }}
    >
      {label}
      <select
        aria-label="Theme"
        value={BUILTIN_THEMES.some((t) => t.id === themeId) ? themeId : 'mono'}
        onChange={(e) => onSetTheme(e.target.value as BuiltinThemeId)}
        style={{ minHeight: 36 }}
      >
        {BUILTIN_THEMES.map((t) => (
          <option key={t.id} value={t.id}>
            {t.label}
          </option>
        ))}
      </select>
    </label>
  )
}
