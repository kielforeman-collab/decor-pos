-- decor-pos Finance-charge defaults — PostgreSQL HQ schema.
--
-- Decompile feature idea #2 (FrmCustomerFinanceCharge): one row per
-- store holding the store-level finance-charge defaults the monthly
-- assessment and the on-demand run share, instead of a CLI flag.
--
-- * default_rate_pct_monthly — store default monthly rate in
--   percent (e.g. `1.5` = 1.5%/month), used when a charge account
--   sets no own `customers.finance_rate_pct_monthly`. NULL means
--   "not set here": the built-in 1.5%/month default still applies.
--   Set it to `0` to charge nobody store-wide (an account's own
--   rate still wins when set; set that to `0` to exempt one
--   account).
-- * grace_days — extra days past the 30-day overdue line before a
--   balance counts as overdue for a finance charge (0 = the usual
--   31+ day rule). NULL = 0.
-- * min_balance — smallest overdue balance worth charging at all;
--   below this the account is skipped. NULL = no minimum.
-- * min_assessment — smallest charge worth posting; a computed
--   charge below this is skipped, never posted smaller. NULL = no
--   minimum.
-- * description — the label printed for the charge (e.g.
--   "Finance charge 1.5% per month on overdue balances"). NULL =
--   no label.
--
-- All columns are nullable: a fresh row (or no row at all) means
-- "everything from the built-in defaults", so existing installs
-- keep working unchanged after the migration. The statement batch
-- itself is untouched: it still assesses at each account's own
-- rate only (see `Edge::generate_statements`).
-- No f32/f64 anywhere. No money is stored here — only the policy.

CREATE TABLE store_finance_charge_settings (
    store_id               TEXT PRIMARY KEY REFERENCES stores(id),
    default_rate_pct_monthly TEXT,
    grace_days             INTEGER,
    min_balance            TEXT,
    min_assessment         TEXT,
    description            TEXT
);
