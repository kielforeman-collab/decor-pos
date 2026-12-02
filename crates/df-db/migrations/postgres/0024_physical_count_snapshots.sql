-- decor-pos Physical count snapshots — PostgreSQL HQ schema.
--
-- Idea #8 (FrmInventoryPhysical): a count starts with a scope and
-- a snapshot, not a blank sheet. `start_count` records the on-hand
-- of every in-scope product at count start so variance is reported
-- against the snapshot even if sales land while the count is open
-- (sales are not frozen — no freeze support exists in the
-- codebase). Uncounted snapshot lines stay outstanding; only
-- scanned lines post `count_adj` entries at reconcile.
--
-- * `physical_counts.name` — optional label for the count
--   ("Year-end 2026", "Paint wall"), NULL when unnamed.
-- * `physical_counts.filter_category` / `filter_line` /
--   `filter_vendor_id` — the scope the count was started with
--   (`products.category` / `line_code` / `primary_vendor_id`);
--   all NULL for a whole-store count.
-- * `count_lines.reason` — optional per-line note recorded at
--   scan time ("damaged", "found in back"), carried into the
--   posted adjustment; NULL when none was given.
-- * `count_snapshots` — one row per in-scope product at start:
--   `snapshot_qty` is the on-hand at that moment, `unit_cost`
--   the product's average cost (variance value = variance x cost).
--
-- Same tables as migrations/sqlite/0024_physical_count_snapshots.sql.
-- No f32/f64 anywhere. No credentials in this table.

ALTER TABLE physical_counts ADD COLUMN name TEXT;
ALTER TABLE physical_counts ADD COLUMN filter_category TEXT;
ALTER TABLE physical_counts ADD COLUMN filter_line TEXT;
ALTER TABLE physical_counts ADD COLUMN filter_vendor_id TEXT;

ALTER TABLE count_lines ADD COLUMN reason TEXT;

CREATE TABLE count_snapshots (
    id                  TEXT PRIMARY KEY,
    count_id            TEXT NOT NULL REFERENCES physical_counts(id) ON DELETE CASCADE,
    product_id          TEXT NOT NULL REFERENCES products(id),
    snapshot_qty        TEXT NOT NULL,
    unit_cost           TEXT NOT NULL,
    UNIQUE (count_id, product_id)
);

CREATE INDEX idx_count_snapshots_count ON count_snapshots (count_id);
