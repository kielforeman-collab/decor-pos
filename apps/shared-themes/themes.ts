// Shared theme registry — the single source of truth for all four
// Decor POS frontends (pos-desktop, mobile-pwa, web-portal,
// web-storefront). Moved verbatim from apps/pos-desktop/src/themes.ts
// (v1.4.3) and extended with the account preference: when a
// signed-in account is supplied, its saved pick is loaded on
// sign-in (the account pick wins over the browser-local choice)
// and every builtin pick is saved back to the account, so the
// theme follows the account to another till or device.
//
// Themes are token + layout plugins only. No screen code may branch
// on a theme name; screens read CSS custom properties. `useTheme`
// sets <html data-theme> + data-layout, the layout geometry vars,
// and (desktop) the live-monitor class. Theme choice, custom themes
// and the live-monitor state persist in localStorage (session-only
// in the desktop app).
//
// Custom themes stay browser-local everywhere: only the five
// builtin ids are ever sent to the account. The storefront has no
// sign-in, so it calls useTheme() with no account and keeps its
// local choice.

import { useCallback, useEffect, useRef, useState } from 'react'

export type BuiltinThemeId = 'expanse' | 'mono' | 'dark' | 'lcars' | 'tos'
export type ThemeId = BuiltinThemeId | string // string = custom:<id>

export interface ThemeDef {
  id: ThemeId
  label: string
  shortLabel: string
  layout: 'default' | 'lcars' | 'tos'
  note: string
  /** Layout plugin values applied inline on <html>. */
  touchMin: string
  pill: string
  elbow: string
  rail: string
  blockGap: string
}

export const BUILTIN_THEMES: ThemeDef[] = [
  {
    id: 'expanse',
    label: 'Expanse Ops',
    shortLabel: 'Expanse',
    layout: 'default',
    note: 'Expanse Ops — deep-space navy, ice-cyan instruments, MCRN-orange actions.',
    touchMin: '40px',
    pill: '6px',
    elbow: '0px',
    rail: '3px',
    blockGap: '6px',
  },
  {
    id: 'mono',
    label: 'Document · B/W',
    shortLabel: 'B/W',
    layout: 'default',
    note: 'Document · B/W — the wild base geometry: thick rules, monochrome receipt style.',
    touchMin: '40px',
    pill: '6px',
    elbow: '0px',
    rail: '3px',
    blockGap: '6px',
  },
  {
    id: 'dark',
    label: 'Dark · W/B',
    shortLabel: 'Dark',
    layout: 'default',
    note: 'Dark · W/B — white-on-black, same Document geometry.',
    touchMin: '40px',
    pill: '6px',
    elbow: '0px',
    rail: '3px',
    blockGap: '6px',
  },
  {
    id: 'lcars',
    label: 'LCARS · TNG',
    shortLabel: 'LCARS',
    layout: 'lcars',
    note: 'LCARS · TNG — pill blocks, elbow frames, 6px gaps everywhere, blocks never touch.',
    touchMin: '60px',
    pill: '999px',
    elbow: '52px',
    rail: '26px',
    blockGap: '6px',
  },
  {
    id: 'tos',
    label: 'TOS · Classic',
    shortLabel: 'TOS',
    layout: 'tos',
    note: 'TOS · Classic — chunky bridge controls, 56px touch, gold/blue/red division colours.',
    touchMin: '56px',
    pill: '6px',
    elbow: '0px',
    rail: '8px',
    blockGap: '5px',
  },
]

/** The five builtin ids — the only values the account preference may hold. */
export const BUILTIN_THEME_IDS: BuiltinThemeId[] = BUILTIN_THEMES.map((t) => t.id as BuiltinThemeId)

export function isBuiltinThemeId(id: string): id is BuiltinThemeId {
  return (BUILTIN_THEME_IDS as string[]).includes(id)
}

export const DEFAULT_THEME_ID: ThemeId = 'mono'

export interface CustomTheme {
  id: string
  name: string
  bg: string
  ink: string
  accent: string
}

/**
 * The account side of the theme preference. Implemented per app in
 * its api client (GET/PUT /pos/auth/me/theme through that app's
 * authenticated fetch); the hook never touches fetch itself, so it
 * works identically in the desktop, the PWA and the portal.
 */
export interface ThemeAccountSync {
  /** The account's saved pick, or null when it never picked one. */
  load: () => Promise<string | null>
  /** Save the pick; may throw (offline) — the hook remembers the pick and retries. */
  save: (id: BuiltinThemeId) => Promise<void>
}

export interface UseThemeOptions {
  /** Omitted on surfaces without a sign-in (storefront): local choice only. */
  account?: ThemeAccountSync
  /**
   * Stable key for the signed-in account (the user id). The account
   * pick is (re)loaded whenever this changes — i.e. on sign-in and
   * on counter-switch to another user.
   */
  accountKey?: string
}

const THEME_KEY = 'decor-pos-theme'
const CUSTOM_THEMES_KEY = 'decor-pos-custom-themes'
const LIVE_MONITORS_KEY = 'decor-pos-live-monitors'
/** A builtin pick that failed to save to the account (offline). */
const PENDING_ACCOUNT_THEME_KEY = 'decor-pos-theme-pending'

function loadCustomThemes(): CustomTheme[] {
  try {
    const raw = window.localStorage.getItem(CUSTOM_THEMES_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw) as CustomTheme[]
    return Array.isArray(parsed) ? parsed.filter((t) => t?.id && t?.name) : []
  } catch {
    return []
  }
}

function pendingAccountThemeKey(accountKey: string): string {
  return `${PENDING_ACCOUNT_THEME_KEY}:${accountKey}`
}

function loadPendingAccountTheme(accountKey: string): BuiltinThemeId | null {
  try {
    const raw = window.localStorage.getItem(pendingAccountThemeKey(accountKey))
    return raw && isBuiltinThemeId(raw) ? raw : null
  } catch {
    return null
  }
}

function savePendingAccountTheme(accountKey: string, id: BuiltinThemeId): void {
  try {
    window.localStorage.setItem(pendingAccountThemeKey(accountKey), id)
  } catch {
    // ignore
  }
}

function clearPendingAccountTheme(accountKey: string): void {
  try {
    window.localStorage.removeItem(pendingAccountThemeKey(accountKey))
  } catch {
    // ignore
  }
}

function themeDefFor(id: ThemeId, customs: CustomTheme[]): ThemeDef {
  const builtin = BUILTIN_THEMES.find((t) => t.id === id)
  if (builtin) return builtin
  const custom = customs.find((c) => `custom:${c.id}` === id)
  if (custom) {
    return {
      id,
      label: custom.name,
      shortLabel: custom.name,
      layout: 'default',
      note: `${custom.name} — custom theme (bg ${custom.bg}, ink ${custom.ink}, accent ${custom.accent}).`,
      touchMin: '40px',
      pill: '6px',
      elbow: '0px',
      rail: '3px',
      blockGap: '6px',
    }
  }
  return BUILTIN_THEMES.find((t) => t.id === DEFAULT_THEME_ID)!
}

function applyThemeToDom(def: ThemeDef, custom: CustomTheme | undefined, liveMonitors: boolean): void {
  const root = document.documentElement
  root.setAttribute('data-theme', def.layout === 'default' && def.id.startsWith('custom:') ? 'custom' : def.id)
  root.setAttribute('data-layout', def.layout)
  root.style.setProperty('--touch-min', def.touchMin)
  root.style.setProperty('--pill', def.pill)
  root.style.setProperty('--elbow', def.elbow)
  root.style.setProperty('--rail', def.rail)
  root.style.setProperty('--block-gap', def.blockGap)
  if (custom) {
    root.style.setProperty('--custom-bg', custom.bg)
    root.style.setProperty('--custom-ink', custom.ink)
    root.style.setProperty('--custom-accent', custom.accent)
  } else {
    root.style.removeProperty('--custom-bg')
    root.style.removeProperty('--custom-ink')
    root.style.removeProperty('--custom-accent')
  }
  root.classList.toggle('mon-live', liveMonitors)
}

export function useTheme(options?: UseThemeOptions) {
  const account = options?.account
  const accountKey = options?.accountKey
  const [customThemes, setCustomThemes] = useState<CustomTheme[]>(() => loadCustomThemes())
  const [themeId, setThemeIdState] = useState<ThemeId>(() => {
    try {
      return window.localStorage.getItem(THEME_KEY) || DEFAULT_THEME_ID
    } catch {
      return DEFAULT_THEME_ID
    }
  })
  const [liveMonitors, setLiveMonitorsState] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(LIVE_MONITORS_KEY) !== 'off'
    } catch {
      return true
    }
  })

  const def = themeDefFor(themeId, customThemes)
  const custom = themeId.startsWith('custom:')
    ? customThemes.find((c) => `custom:${c.id}` === themeId)
    : undefined

  // Mirror of the current theme for the account-sync effect, so a
  // load that resolves after the user already picked something in
  // this session never overwrites their pick.
  const themeIdRef = useRef(themeId)
  themeIdRef.current = themeId
  const accountRef = useRef(account)
  accountRef.current = account
  const accountKeyRef = useRef(accountKey)
  accountKeyRef.current = accountKey

  useEffect(() => {
    applyThemeToDom(def, custom, liveMonitors)
    try {
      window.localStorage.setItem(THEME_KEY, themeId)
    } catch {
      // storage unavailable — theme still applies for the session
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [themeId, liveMonitors, customThemes])

  // Account sync: on sign-in (or counter-switch to another user),
  // first flush any pick that failed to save while offline (scoped to
  // this account so a shared till never leaks one user's pending pick
  // onto another user), then load the account pick — it wins over the
  // browser-local choice, so the theme follows the account to this
  // till. A failed load or save is swallowed: the local choice stands
  // and the pick is retried on the next sign-in. No account → local only.
  useEffect(() => {
    if (!account || !accountKey) return
    let cancelled = false
    const themeAtStart = themeIdRef.current
    void (async () => {
      try {
        const pending = loadPendingAccountTheme(accountKey)
        if (pending) {
          try {
            await account.save(pending)
            clearPendingAccountTheme(accountKey)
          } catch {
            // Still offline — the pending pick stays queued.
          }
        }
        const saved = await account.load()
        if (cancelled) return
        if (saved && isBuiltinThemeId(saved) && themeIdRef.current === themeAtStart) {
          setThemeIdState(saved)
        }
      } catch {
        // Account unreachable — keep the local choice.
      }
    })()
    return () => {
      cancelled = true
    }
    // The adapter functions are module-level per app; the effect
    // re-runs only when the signed-in account changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [accountKey])

  const saveAccountTheme = useCallback(
    (id: BuiltinThemeId) => {
      const sync = accountRef.current
      const key = accountKeyRef.current
      if (!sync || !key) return
      void sync
        .save(id)
        .then(() => {
          clearPendingAccountTheme(key)
        })
        .catch(() => {
          // Offline (or the edge is down): remember the pick scoped to
          // this account and retry it on the next sign-in instead of
          // losing it.
          savePendingAccountTheme(key, id)
        })
    },
    [],
  )

  const setTheme = useCallback(
    (id: ThemeId) => {
      setThemeIdState(id)
      // Only builtin picks travel with the account; a custom theme
      // stays browser-local on the desktop.
      if (isBuiltinThemeId(id)) saveAccountTheme(id)
    },
    [saveAccountTheme],
  )

  const cycleTheme = useCallback(() => {
    const all: ThemeId[] = [...BUILTIN_THEMES.map((t) => t.id), ...customThemes.map((c) => `custom:${c.id}`)]
    const idx = all.indexOf(themeId)
    const next = all[(idx + 1) % all.length] ?? DEFAULT_THEME_ID
    setThemeIdState(next)
    if (isBuiltinThemeId(next)) saveAccountTheme(next)
  }, [themeId, customThemes, saveAccountTheme])

  const addCustomTheme = useCallback((t: Omit<CustomTheme, 'id'>) => {
    const id = `c${Date.now().toString(36)}`
    const next = [...customThemes, { ...t, id }]
    setCustomThemes(next)
    try {
      window.localStorage.setItem(CUSTOM_THEMES_KEY, JSON.stringify(next))
    } catch {
      // ignore
    }
    setThemeIdState(`custom:${id}`)
    return `custom:${id}`
  }, [customThemes])

  const setLiveMonitors = useCallback((on: boolean) => {
    setLiveMonitorsState(on)
    try {
      window.localStorage.setItem(LIVE_MONITORS_KEY, on ? 'on' : 'off')
    } catch {
      // ignore
    }
  }, [])

  return {
    themeId,
    themeDef: def,
    customThemes,
    allThemes: [
      ...BUILTIN_THEMES,
      ...customThemes.map((c): ThemeDef => themeDefFor(`custom:${c.id}`, customThemes)),
    ],
    setTheme,
    cycleTheme,
    addCustomTheme,
    liveMonitors,
    setLiveMonitors,
  }
}
