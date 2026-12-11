-- Invoice history search + technical notes — PostgreSQL HQ schema.
--
-- Wave 4 #7: staff can search past invoices (a `transactions` row
-- with its lines/payments) across the store and attach internal
-- technical notes to one — e.g. "tint matched to the 2024 batch,
-- customer warned the sheen will flash" — so the next person at
-- the counter sees the context on reprint/history. Notes are
-- internal only: they never print on the customer copy and never
-- alter totals.
--
-- * `invoice_notes` — append-only notes on one transaction.
--   `author_user_id` is the signed-in staff user who wrote it
--   (taken from the session by the edge, never from the request
--   body); no FK to `users`, matching `order_deposits.received_by`
--   — the edge must keep working if user data has not synced.
--   Deleting the transaction cascades its notes away.
-- * Search indexes on `transactions`: history search is always
--   store-scoped, then narrows by customer or by document number.
--   (The existing `idx_transactions_store` covers store + date.)
--
-- Money/ids/timestamps stay TEXT in both dialects. No f32/f64
-- anywhere. No credentials in this table.

CREATE TABLE invoice_notes (
    id              TEXT PRIMARY KEY,
    org_id          TEXT NOT NULL,
    store_id        TEXT NOT NULL,
    transaction_id  TEXT NOT NULL REFERENCES transactions(id) ON DELETE CASCADE,
    author_user_id  TEXT NOT NULL,
    body            TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE INDEX idx_invoice_notes_transaction_created
    ON invoice_notes (transaction_id, created_at);
CREATE INDEX idx_transactions_store_customer
    ON transactions (store_id, customer_id);
CREATE INDEX idx_transactions_store_doc_number
    ON transactions (store_id, doc_number);
