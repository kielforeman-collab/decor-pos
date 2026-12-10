-- decor-pos Spiffs and commission — PostgreSQL HQ schema.
--
-- Idea #1 from the Decor Enterprise decompile (FrmMiscellaneousSpiff,
-- FrmSpiffInquiry, FrmReportingCommission, FrmReportingSalesByRepByCustomer):
-- decor-pos had no salesperson tracking at all. This adds it:
--
-- * `salespeople` — one row per rep. A rep is NOT a login account:
--   `user_id` is an optional link to `users(id)` so the till can
--   default a sale to the signed-in cashier's rep row, but a rep
--   with no account works fine. `commission_rate_pct` is the rep's
--   sales commission in percent (5 = 5% of net sales).
-- * `spiffs` — one bonus rule. `spiff_type` mirrors the old app's
--   `spd_spifftype`: `per_unit` (a fixed dollar amount per unit
--   sold), `pct_extension` (a fraction of the line extension), or
--   `pct_margin` (a fraction of the line margin, floored at zero).
--   `amount` is dollars for `per_unit`, a fraction (0.10 = 10%)
--   for the two percent types. `product_id` NULL means "every
--   product"; set it to pay the spiff on one product only. The rule
--   applies to sales whose date falls in `[start_date, end_date]`.
-- * `spiff_participants` — which reps earn a given spiff (the old
--   app's SpiffParticipants table, keyed by rep instead of login).
-- * `spiff_accruals` — one row per sale line that earned a spiff,
--   written in the same transaction as the sale. `status` is
--   `accrued` until the spiff is paid out (`paid`, via a commission
--   payment that covers it) or the sale is voided / the line fully
--   returned (`voided`). The unique index keeps a re-run from
--   accruing the same line twice.
-- * `commission_payments` — cash paid to a rep for a period:
--   commission (rate x net sales) + accrued spiffs, less what was
--   already paid for the period. A payment never exceeds the unpaid
--   balance for its period (enforced by the service, not the table).
--
-- `transactions.salesperson_id` used to REFERENCES users(id)
-- (migration 0001); it now points at `salespeople(id)`, because a
-- rep need not hold a login account. The constraint is dropped
-- below; the edge (SQLite) never declared it. `customers.
-- salesperson_id` still references `users(id)` — a separate legacy
-- field, not wired to this table (see plan.md).
--
-- Same tables as migrations/sqlite/0026_spiffs_commission.sql,
-- adapted for PostgreSQL (same TEXT encoding the SQLite edge
-- already uses: ids hyphenated, money exact decimal strings,
-- timestamps RFC 3339, dates YYYY-MM-DD). No f32/f64 anywhere.
-- No credentials in this table.

CREATE TABLE salespeople (
    id                    TEXT PRIMARY KEY,
    org_id                TEXT NOT NULL,
    display_name          TEXT NOT NULL,
    email                 TEXT,
    commission_rate_pct   TEXT NOT NULL DEFAULT '0',
    active                BOOLEAN NOT NULL DEFAULT TRUE,
    user_id               TEXT REFERENCES users(id),
    created_at            TEXT NOT NULL
);

CREATE INDEX idx_salespeople_org ON salespeople (org_id, active);
CREATE INDEX idx_salespeople_user ON salespeople (user_id);

CREATE TABLE spiffs (
    id              TEXT PRIMARY KEY,
    org_id          TEXT NOT NULL,
    description     TEXT NOT NULL,
    spiff_type      TEXT NOT NULL,
    amount          TEXT NOT NULL,
    product_id      TEXT,
    start_date      TEXT NOT NULL,
    end_date        TEXT NOT NULL,
    active          BOOLEAN NOT NULL DEFAULT TRUE,
    created_at      TEXT NOT NULL
);

CREATE INDEX idx_spiffs_org ON spiffs (org_id, active);

CREATE TABLE spiff_participants (
    spiff_id        TEXT NOT NULL,
    salesperson_id  TEXT NOT NULL,
    PRIMARY KEY (spiff_id, salesperson_id)
);

CREATE TABLE spiff_accruals (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    store_id            TEXT NOT NULL,
    transaction_id      TEXT NOT NULL,
    transaction_line_id TEXT NOT NULL,
    salesperson_id      TEXT NOT NULL,
    spiff_id            TEXT NOT NULL,
    amount              TEXT NOT NULL,
    status              TEXT NOT NULL DEFAULT 'accrued',
    created_at          TEXT NOT NULL,
    paid_at             TEXT
);

CREATE UNIQUE INDEX idx_spiff_accruals_unique
    ON spiff_accruals (transaction_line_id, spiff_id, salesperson_id);
CREATE INDEX idx_spiff_accruals_rep ON spiff_accruals (salesperson_id, created_at);
CREATE INDEX idx_spiff_accruals_tx ON spiff_accruals (transaction_id);

CREATE TABLE commission_payments (
    id              TEXT PRIMARY KEY,
    org_id          TEXT NOT NULL,
    salesperson_id  TEXT NOT NULL,
    period_start    TEXT NOT NULL,
    period_end      TEXT NOT NULL,
    amount          TEXT NOT NULL,
    note            TEXT,
    paid_at         TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE INDEX idx_commission_payments_rep
    ON commission_payments (salesperson_id, period_start);

ALTER TABLE transactions DROP CONSTRAINT IF EXISTS transactions_salesperson_id_fkey;
