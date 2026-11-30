-- decor-pos Hardware & Terminal Settings — PostgreSQL HQ schema.
--
-- Post-v1.3.0 roadmap item 1: one row per store holding the
-- counter hardware targets that used to live only in environment
-- variables, so the Admin screen can configure them without hand-
-- editing env vars on the counter PC.
--
-- * receipt_printer_host / receipt_printer_port — network ESC/POS
--   receipt printer (TCP; the form `df-hw`'s `TcpPrinter` speaks).
--   No row / no host means "no receipt printer attached", exactly
--   as before — checkout still succeeds and records that printing
--   was skipped.
-- * zpl_printer_host / zpl_printer_port — network ZPL label printer
--   (TCP, usually port 9100). A separate device from the receipt
--   printer: ZPL is never sent to the receipt printer.
-- * terminal_provider — mock | standalone | stripe_terminal |
--   moneris. NULL means "not set here": the `DF_TERMINAL_PROVIDER`
--   env var (default mock) still applies.
-- * terminal_reader_id / terminal_location_id — the paired Stripe
--   Terminal reader and its location. NULL means "not set here":
--   the `STRIPE_TERMINAL_READER_ID` / `DF_TERMINAL_READER_ID` and
--   `STRIPE_TERMINAL_LOCATION_ID` / `DF_STRIPE_TERMINAL_LOCATION_ID`
--   env vars still apply. The Stripe SECRET KEY is deliberately
--   NOT stored here — it stays env-only (`DF_STRIPE_SECRET_KEY`),
--   never written to disk by the POS.
--
-- All columns are nullable: a fresh row (or no row at all) means
-- "everything from env vars / defaults", so existing installs
-- keep working unchanged after the migration.
-- No f32/f64 anywhere. No PAN/CVV columns.

CREATE TABLE store_hardware_settings (
    store_id              TEXT PRIMARY KEY REFERENCES stores(id),
    receipt_printer_host  TEXT,
    receipt_printer_port  INTEGER,
    zpl_printer_host      TEXT,
    zpl_printer_port      INTEGER,
    terminal_provider     TEXT,
    terminal_reader_id    TEXT,
    terminal_location_id  TEXT
);
