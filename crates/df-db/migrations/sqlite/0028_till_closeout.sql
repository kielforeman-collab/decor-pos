-- decor-pos Real till close-out (idea #4, Dec 2, 2026) — SQLite edge schema.
--
-- Same tables as migrations/postgres/0028_till_closeout.sql, adapted
-- for SQLite: UUID -> TEXT, TIMESTAMPTZ -> TEXT (RFC 3339), money
-- columns are TEXT holding exact decimal strings (spec §5: "scaled
-- integer/text in SQLite"). No f32/f64 anywhere.
--
-- SQLite note (as in 0002): this edge schema deliberately omits
-- FOREIGN KEY references to HQ reference data (stores, users) — the
-- edge must keep selling when that data has not synced down yet.
-- Edge-owned chains (till_payouts / petty_cash_entries /
-- till_closeouts -> till_sessions, till_payouts -> payout_codes)
-- are still enforced.

CREATE TABLE payout_codes (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL,
    code                TEXT NOT NULL,
    description         TEXT NOT NULL,
    is_active           INTEGER NOT NULL DEFAULT 1,
    created_at          TEXT NOT NULL,
    UNIQUE (store_id, code)
);

CREATE INDEX idx_payout_codes_store ON payout_codes (store_id, is_active);

CREATE TABLE till_payouts (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL,
    till_session_id     TEXT NOT NULL REFERENCES till_sessions(id),
    payout_code_id      TEXT NOT NULL REFERENCES payout_codes(id),
    amount              TEXT NOT NULL,
    payee               TEXT NOT NULL,
    note                TEXT,
    created_by          TEXT NOT NULL,
    created_at          TEXT NOT NULL
);

CREATE INDEX idx_till_payouts_till ON till_payouts (till_session_id, created_at);

CREATE TABLE petty_cash_entries (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL,
    till_session_id     TEXT NOT NULL REFERENCES till_sessions(id),
    kind                TEXT NOT NULL,
    amount              TEXT NOT NULL,
    description         TEXT NOT NULL,
    created_by          TEXT NOT NULL,
    created_at          TEXT NOT NULL
);

CREATE INDEX idx_petty_cash_till ON petty_cash_entries (till_session_id, created_at);

CREATE TABLE till_closeouts (
    id                  TEXT PRIMARY KEY,
    till_session_id     TEXT NOT NULL UNIQUE REFERENCES till_sessions(id),
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL,
    closed_by           TEXT NOT NULL,
    opened_at           TEXT NOT NULL,
    closed_at           TEXT NOT NULL,
    opening_float       TEXT NOT NULL,
    expected_cash       TEXT NOT NULL,
    counted_cash        TEXT NOT NULL,
    over_short          TEXT NOT NULL,
    total_payouts       TEXT NOT NULL,
    total_petty_cash_in TEXT NOT NULL,
    total_petty_cash_out TEXT NOT NULL,
    retained_float      TEXT NOT NULL,
    bank_deposit        TEXT NOT NULL,
    denominations_json  TEXT NOT NULL DEFAULT [],
    notes               TEXT,
    created_at          TEXT NOT NULL
);

CREATE INDEX idx_till_closeouts_store ON till_closeouts (store_id, closed_at);
