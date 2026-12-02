import { useCallback, useEffect, useState } from 'react'
import { DEMO_STORE_ID, getAccountTheme, getHealth, saveAccountTheme } from './api'
import Driver from './Driver'
import Sales from './Sales'
import Warehouse from './Warehouse'
import { loadOutbox, replayOutbox } from './offline'
import { getSession, getToken, logout, type AuthSession } from './auth'
import Login from './Login'
import ThemeSelect from '../../shared-themes/ThemeSelect'
import { useTheme } from '../../shared-themes/themes'

type Tab = 'warehouse' | 'sales' | 'driver'

const TABS: { id: Tab; label: string }[] = [
  { id: 'warehouse', label: 'Warehouse' },
  { id: 'sales', label: 'Outside Sales' },
  { id: 'driver', label: 'Delivery Driver' },
]

const STORE_KEY = 'decor-pos-mobile-store-id'

export default function App() {
  // Phase 7: no session → login screen. Restored from localStorage on
  // reload; a 401 from any API call (or outbox replay) clears it and
  // the 'decor-pos-unauthorized' listener below returns here.
  const [session, setSession] = useState<AuthSession | null>(() => getSession())
  const [tab, setTab] = useState<Tab>('warehouse')
  const [online, setOnline] = useState(navigator.onLine)
  const [storeId, setStoreId] = useState(
    () => localStorage.getItem(STORE_KEY) ?? DEMO_STORE_ID,
  )
  const [pending, setPending] = useState(loadOutbox().length)

  // The account's saved theme pick (if any) wins over the local
  // choice, so the theme follows the account to another till;
  // accountKey is the user id, so a counter-switch reloads it.
  const theme = useTheme(
    session
      ? {
          account: { load: getAccountTheme, save: saveAccountTheme },
          accountKey: session.user.id,
        }
      : undefined,
  )
  const [health, setHealth] = useState<string | null>(null)
  const [syncMsg, setSyncMsg] = useState<string | null>(null)
  const [syncing, setSyncing] = useState(false)

  const refreshPending = useCallback(() => setPending(loadOutbox().length), [])

  useEffect(() => {
    const on = () => setOnline(true)
    const off = () => setOnline(false)
    window.addEventListener('online', on)
    window.addEventListener('offline', off)
    return () => {
      window.removeEventListener('online', on)
      window.removeEventListener('offline', off)
    }
  }, [])

  // Re-read the outbox count whenever the tab regains focus or a
  // mutation reports back (components call refreshPending via a
  // custom event they dispatch after mutate()).
  useEffect(() => {
    const handler = () => refreshPending()
    window.addEventListener('focus', handler)
    window.addEventListener('decor-pos-outbox', handler)
    return () => {
      window.removeEventListener('focus', handler)
      window.removeEventListener('decor-pos-outbox', handler)
    }
  }, [refreshPending])

  useEffect(() => {
    localStorage.setItem(STORE_KEY, storeId)
  }, [storeId])

  useEffect(() => {
    let cancelled = false
    if (!session) return
    getHealth()
      .then((h) => {
        if (!cancelled) setHealth(`edge ${h.status} · store ${h.store_id.slice(0, 8)}`)
      })
      .catch(() => {
        if (!cancelled) setHealth('edge unreachable')
      })
    return () => {
      cancelled = true
    }
  }, [session])

  useEffect(() => {
    const onUnauthorized = () => {
      setSession(null)
      setSyncMsg('Session expired — sign in again to sync.')
    }
    window.addEventListener('decor-pos-unauthorized', onUnauthorized)
    return () => window.removeEventListener('decor-pos-unauthorized', onUnauthorized)
  }, [])

  async function doLogout() {
    await logout()
    setSession(null)
    setSyncMsg(null)
    // Phase 7 choice: the outbox is KEPT on logout — queued work is
    // never deleted. It cannot sync until someone signs in again
    // (replayOutbox refuses while logged out), and there is no
    // background sync in this app, so nothing keeps running.
  }

  function handleLoggedIn(next: AuthSession) {
    setSession(next)
    setSyncMsg(null)
  }

  async function sync() {
    if (!getToken()) {
      setSyncMsg('Not signed in — sign in to sync the outbox.')
      return
    }
    if (!navigator.onLine) {
      setSyncMsg('Still offline — nothing to sync yet.')
      return
    }
    const count = loadOutbox().length
    if (count === 0) {
      setSyncMsg('Outbox is empty — nothing to sync.')
      return
    }
    if (
      !window.confirm(
        `${count} queued mutation(s) will be replayed.\n\n` +
          'PODs, cycle-count scans / reconciles, and PO receives are idempotent: ' +
          'replaying one that already reached the server returns the original result ' +
          'instead of applying it twice. Transfers, quotes, activities, and status ' +
          'changes are NOT deduped yet — only sync if those were queued while ' +
          'offline and never sent.\n\nReplay now?',
      )
    ) {
      return
    }
    setSyncing(true)
    setSyncMsg(null)
    try {
      const result = await replayOutbox()
      refreshPending()
      const parts: string[] = []
      if (result.sent.length) parts.push(`sent ${result.sent.length}`)
      if (result.failed.length) {
        parts.push(
          `${result.failed.length} failed: ${result.failed.map((f) => `${f.label} (${f.error})`).join('; ')}`,
        )
      }
      setSyncMsg(parts.join(' · ') || 'Outbox is empty.')
    } catch {
      // replayOutbox throws only on a 401 (session expired): the
      // listener already cleared the session, the entries stay queued.
      refreshPending()
      setSyncMsg('Session expired — sign in again to sync.')
    } finally {
      setSyncing(false)
    }
  }

  // Phase 7: login screen replaces the whole PWA until a session
  // exists. The outbox count is still shown on the login screen when
  // work is queued — it is kept, not deleted, and waits for sign-in.
  if (!session) {
    return (
      <div>
        <header className="app-header">
          <h1>Decor POS — Mobile</h1>
          <div className="sub">PWA v1.1</div>
        </header>
        <main>
          <Login
            title="Sign in — Mobile"
            subtitle="Sign in with your email + password, or quick-switch with a counter PIN / badge (driver / warehouse)."
            allowPin
            onLoggedIn={handleLoggedIn}
          />
          {pending > 0 && (
            <div className="outbox-bar">
              <span>
                Outbox: <span className="count">{pending}</span> pending — kept,
                syncs after you sign in.
              </span>
            </div>
          )}
          {syncMsg && <div className="outbox-bar">{syncMsg}</div>}
        </main>
      </div>
    )
  }

  return (
    <div>
      <header className="app-header">
        <h1>Decor POS — Mobile</h1>
        <div className="sub">
          {health ?? 'checking edge…'} · PWA v1.1 ·{' '}
          {session.user.display_name ?? session.user.email} ({session.user.role})
        </div>
        <div className="row" style={{ marginTop: 6 }}>
          <ThemeSelect themeId={theme.themeId} onSetTheme={theme.setTheme} />
          <button className="btn small secondary" onClick={() => void doLogout()}>
            Log out
          </button>
        </div>
      </header>

      {online ? (
        <div className="online-banner">Online — changes go straight to the edge.</div>
      ) : (
        <div className="offline-banner">
          OFFLINE — reads are unavailable and new changes queue in the outbox until you sync.
        </div>
      )}

      {pending > 0 && (
        <div className="outbox-bar">
          <span>
            Outbox: <span className="count">{pending}</span> pending
          </span>
          <button className="btn small" onClick={() => void sync()} disabled={syncing || !online}>
            {syncing ? 'Syncing…' : 'Sync now'}
          </button>
        </div>
      )}
      {syncMsg && (
        <div className="outbox-bar" style={{ background: '#f0fdf4', borderBottomColor: '#bbf7d0' }}>
          {syncMsg}
        </div>
      )}

      <nav className="tab-bar" aria-label="Role">
        {TABS.map((t) => (
          <button
            key={t.id}
            className={tab === t.id ? 'active' : ''}
            onClick={() => setTab(t.id)}
            aria-current={tab === t.id ? 'page' : undefined}
          >
            {t.label}
          </button>
        ))}
      </nav>

      <main>
        <section className="card">
          <label className="field" style={{ margin: 0 }}>
            Store id
            <input
              type="text"
              value={storeId}
              onChange={(e) => setStoreId(e.target.value)}
              className="mono"
            />
          </label>
        </section>
        {tab === 'warehouse' && <Warehouse storeId={storeId} />}
        {tab === 'sales' && <Sales storeId={storeId} />}
        {tab === 'driver' && <Driver />}
      </main>
    </div>
  )
}
