-- Sale signatures — PostgreSQL HQ schema.
--
-- Signature capture (feature #6, decompile `frmSignature`): a
-- customer signature captured on the till for a charge sale,
-- stored with the sale and shown again on reprint / in history.
-- Deliveries already capture a signature in their POD
-- (`delivery_pods`); this is the till-sale half.
--
-- Storage mirrors the POD signature: the capture bytes (PNG from
-- the till canvas) as base64 text plus the SHA-256 of those bytes,
-- so a stored signature can be verified against its bytes. One
-- signature per transaction at most — a re-capture replaces the
-- row (the till only ever captures one per sale).
--
-- * `signature_b64` — standard base64 of the PNG bytes.
-- * `signature_sha256` — SHA-256 hex of the decoded bytes.
-- * `signer_name` — the printed name (old form capped it at 26
--   chars; the edge enforces the same cap on write).
-- * `captured_at` — when the signature was captured (the sale's
--   completion time on the edge).
--
-- No f32/f64 anywhere. No credentials in this table.

CREATE TABLE sale_signatures (
    id                  TEXT PRIMARY KEY,
    transaction_id      TEXT NOT NULL UNIQUE REFERENCES transactions(id) ON DELETE CASCADE,
    signature_b64       TEXT NOT NULL,
    signature_sha256    TEXT NOT NULL,
    signer_name         TEXT NOT NULL,
    captured_at         TEXT NOT NULL,
    created_at          TEXT NOT NULL
);

CREATE INDEX idx_sale_signatures_transaction ON sale_signatures (transaction_id);
