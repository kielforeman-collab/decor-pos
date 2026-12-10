-- decor-pos Real till close-out (idea #4, Dec 2, 2026) — PostgreSQL HQ schema.
--
-- The old Decor Enterprise app closed the day with a float count,
-- a cash-out, payouts from the till, a petty-cash ledger and a bank
-- deposit report (`frmDailyTillFloatCount`, `frmDailyTillCashOut`,
-- `frmPayOut`, `FrmMiscellaneousPayoutCodes`,
-- `FrmReportingPettyCash`, `FrmReportingDailyBankDeposit`).
-- Decor-pos had only the till open/close + Z-report: the close
-- totalled denominations in a demo mockup and closed nothing.
-- These tables make the close-out real:
--
-- * `payout_codes` — the coded reasons a payout can be made for
--   (postage, supplies, bank charges, ...). `code` is unique per
--   store; inactive codes stay on old payouts but cannot be used
--   for new ones.
-- * `till_payouts` — one cash payout from an open till: the code,
--   the amount, who it was paid to, and who recorded it. Payouts
--   reduce the cash expected in the drawer at close-out.
-- * `petty_cash_entries` — the petty-cash ledger. `kind` is `in`
--   (float top-up from the safe) or `out` (small cash spend);
--   outs reduce the expected cash, ins add to it.
-- * `till_closeouts` — one row per closed till: the full close-out
--   figures (expected / counted / over-short, payout + petty-cash
--   totals, retained float, bank deposit) plus the denomination
--   breakdown that produced the counted total, as JSON.
--
-- No f32/f64 anywhere. Money is exact decimal TEXT, UUIDv7 ids are
-- TEXT, timestamps are RFC 3339 TEXT (spec §5).

CREATE TABLE payout_codes (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL REFERENCES stores(id),
    code                TEXT NOT NULL,
    description         TEXT NOT NULL,
    is_active           BOOLEAN NOT NULL DEFAULT TRUE,
    created_at          TEXT NOT NULL,
    UNIQUE (store_id, code)
);

CREATE INDEX idx_payout_codes_store ON payout_codes (store_id, is_active);

CREATE TABLE till_payouts (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL REFERENCES stores(id),
    till_session_id     TEXT NOT NULL REFERENCES till_sessions(id),
    payout_code_id      TEXT NOT NULL REFERENCES payout_codes(id),
    amount              TEXT NOT NULL,
    payee               TEXT NOT NULL,
    note                TEXT,
    created_by          TEXT NOT NULL REFERENCES users(id),
    created_at          TEXT NOT NULL
);

CREATE INDEX idx_till_payouts_till ON till_payouts (till_session_id, created_at);

CREATE TABLE petty_cash_entries (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL REFERENCES stores(id),
    till_session_id     TEXT NOT NULL REFERENCES till_sessions(id),
    kind                TEXT NOT NULL,  -- in | out
    amount              TEXT NOT NULL,
    description         TEXT NOT NULL,
    created_by          TEXT NOT NULL REFERENCES users(id),
    created_at          TEXT NOT NULL
);

CREATE INDEX idx_petty_cash_till ON petty_cash_entries (till_session_id, created_at);

CREATE TABLE till_closeouts (
    id                  TEXT PRIMARY KEY,
    till_session_id     TEXT NOT NULL UNIQUE REFERENCES till_sessions(id),
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL REFERENCES stores(id),
    closed_by           TEXT NOT NULL REFERENCES users(id),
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
