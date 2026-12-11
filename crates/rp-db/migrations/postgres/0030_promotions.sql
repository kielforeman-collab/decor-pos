-- decor-pos Promotional pricing — PostgreSQL HQ schema.
--
-- Wave 4 #5: time-boxed promotions priced at the sale-pricing
-- choke point (`rp-edge` `pricing::price_lines`). A promotion is
-- scoped to exactly one product (`product_id`) or one free-text
-- product category (`category`, matching `products.category`), and
-- carries exactly one value: a fixed `promo_price` or a `pct_off`
-- percent off the line's list price. At pricing time the final
-- unit price is `min(matrix/level price, promo candidate)`, so a
-- promotion never raises a price above the customer's level price;
-- when several active promotions match a line the lowest candidate
-- wins. A promotion applies only while `active` and
-- `start_date <= today <= end_date` (UTC dates, inclusive).
-- Ending a promotion early is `active = FALSE`; the row stays for
-- history. Returns are unaffected (they reuse the original price).
--
-- Money / percent values are exact decimal strings; dates are
-- `YYYY-MM-DD` text, like the spiff rules in migration 0026.
-- The CHECKs mirror the edge service validation (scope XOR, value
-- XOR, date order) so a bad row cannot be written around it.
-- Same table as migrations/sqlite/0030_promotions.sql.
-- No f32/f64 anywhere. No credentials in this table.

CREATE TABLE promotions (
    id           TEXT PRIMARY KEY,
    org_id       TEXT NOT NULL,
    name         TEXT NOT NULL,
    product_id   TEXT,
    category     TEXT,
    promo_price  TEXT,
    pct_off      TEXT,
    start_date   TEXT NOT NULL,
    end_date     TEXT NOT NULL,
    active       BOOLEAN NOT NULL DEFAULT TRUE,
    created_at   TEXT NOT NULL,
    CHECK ((product_id IS NULL) <> (category IS NULL)),
    CHECK ((promo_price IS NULL) <> (pct_off IS NULL)),
    CHECK (start_date <= end_date)
);

CREATE INDEX idx_promotions_org ON promotions (org_id, active);
CREATE INDEX idx_promotions_product ON promotions (product_id);
