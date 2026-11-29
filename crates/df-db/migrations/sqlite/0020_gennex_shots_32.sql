-- decor-pos Gennex shots-per-ounce correction — SQLite edge schema.
-- Benjamin Moore Gennex uses 32 shots per fluid ounce, not 48.
-- The 48 came from the old Decor Enterprise formula screen (Oz / 48 /
-- 96 columns); the BM import in product_import.rs wrote 48 into every
-- Gennex colorant row. Correct existing rows and leave other systems
-- alone — only Gennex rows that still carry the wrong 48 are touched.
-- The column DEFAULT in 0001 is left as-is: sqlx verifies checksums of
-- applied migrations, and every insert binds shots_per_fl_oz explicitly,
-- so the default is never read in practice.

UPDATE colorants SET shots_per_fl_oz = 32
WHERE system_name = 'Gennex' AND shots_per_fl_oz = 48;
