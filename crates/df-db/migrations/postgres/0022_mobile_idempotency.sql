-- decor-pos Mobile Idempotency & POD Photos — PostgreSQL HQ schema.
--
-- Post-v1.3.0 roadmap item 5: the mobile PWA replays offline
-- mutations (POD, cycle-count scan/reconcile, PO receive) from its
-- localStorage outbox, and a replay that actually reached the
-- server before the connection dropped used to apply twice. This
-- table records, per client-generated idempotency key, the JSON
-- result of the first application, so a replay returns the
-- original result and applies nothing again — the same pattern as
-- `portal_payments` (migration 0010) for bill pay, generalized to
-- these flows:
--
-- * `flow` — `pod` | `count_scan` | `count_reconcile` | `po_receive`
-- * `idempotency_key` — client-generated UUIDv7, one per mutation
--   attempt (generated in `apps/mobile-pwa/src/api.ts`, stable
--   across the live attempt and the outbox replay)
-- * `resource_id` — the delivery / count / PO the mutation acted
--   on (audit aid; the key + flow is the dedup identity)
-- * `result_json` — the exact JSON response of the first
--   application, returned verbatim on replay
--
-- POD photos themselves are files, not rows: see
-- `Edge::upload_pod_photo` (`DF_POD_PHOTO_DIR`, default
-- `./pod-photos`), content-addressed by SHA-256. No photo bytes in
-- this table or anywhere in the database.
--
-- Same tables as migrations/sqlite/0022_mobile_idempotency.sql,
-- adapted for PostgreSQL (same TEXT encoding the SQLite edge
-- already uses: ids hyphenated, timestamps RFC 3339, JSON
-- verbatim). No f32/f64 anywhere. No PAN/CVV columns.

CREATE TABLE mobile_idempotency_keys (
    idempotency_key TEXT NOT NULL,
    flow            TEXT NOT NULL,
    resource_id     TEXT,
    result_json     TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    PRIMARY KEY (idempotency_key, flow)
);

CREATE INDEX idx_mobile_idempotency_keys_resource ON mobile_idempotency_keys (resource_id, flow);
