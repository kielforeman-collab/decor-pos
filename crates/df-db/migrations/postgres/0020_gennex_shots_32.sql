-- decor-pos Gennex shots-per-ounce correction — PostgreSQL HQ schema.
-- Benjamin Moore Gennex uses 32 shots per fluid ounce, not 48.
-- The 48 came from the old Decor Enterprise formula screen (Oz / 48 /
-- 96 columns); the BM import in product_import.rs wrote 48 into every
-- Gennex colorant row. Correct existing rows and the column default,
-- and leave other systems alone — only Gennex rows that still carry
-- the wrong 48 are touched. The 0001 file is left as-is: sqlx verifies
-- checksums of applied migrations.

UPDATE colorants SET shots_per_fl_oz = 32
WHERE system_name = 'Gennex' AND shots_per_fl_oz = 48;

ALTER TABLE colorants ALTER COLUMN shots_per_fl_oz SET DEFAULT 32;
