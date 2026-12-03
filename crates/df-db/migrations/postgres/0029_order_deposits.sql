-- decor-pos Order deposits — PostgreSQL HQ schema.
--
-- Decompile feature idea #3 (`FrmReportingOrderDeposit`,
-- `FrmReportingOrderDepositReconciliation`): money taken as a
-- deposit on a customer special order (`transactions` with
-- `doc_type = 'order'`), tracked against that order until it is
-- applied to the completed order or refunded.
--
-- * order_id — the special order the deposit belongs to.
-- * amount — the deposit, exact decimal string, always positive.
--   A refund is a status change, never a negative row: the money
--   out is a negative `payments` row on the order (same shape as
--   return refunds), so the deposit ledger stays append-only.
-- * tender — stored `payments.tender` value (`cash`, `visa`, …);
--   `charge_account` is rejected by the edge — a deposit is money
--   taken now, not a charge on the customer's tab.
-- * reference — terminal / e-transfer reference for the payment.
-- * status — `held` (money in hand, order still open),
--   `applied` (consumed against the completed order),
--   `refunded` (returned to the customer).
-- * received_by — cashier user id that took the deposit.
-- * resolved_at — when the deposit left `held` (applied/refunded).
--
-- `transactions.deposit_paid` is kept in sync by the edge as the
-- sum of the order's `held` + `applied` deposits, so the invoice
-- and the till read one number for "deposit paid / balance due".
-- No f32/f64 anywhere. No credentials in this table.

CREATE TABLE order_deposits (
    id           TEXT PRIMARY KEY,
    org_id       TEXT NOT NULL,
    store_id     TEXT NOT NULL,
    order_id     TEXT NOT NULL REFERENCES transactions(id),
    customer_id  TEXT,
    amount       TEXT NOT NULL,
    tender       TEXT NOT NULL,
    reference    TEXT,
    note         TEXT,
    status       TEXT NOT NULL DEFAULT 'held',
    received_by  TEXT,
    created_at   TEXT NOT NULL,
    resolved_at  TEXT
);
CREATE INDEX order_deposits_order_id_idx ON order_deposits (order_id);
CREATE INDEX order_deposits_store_id_idx ON order_deposits (store_id);
