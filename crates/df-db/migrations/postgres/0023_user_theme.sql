-- decor-pos Account Theme Preference — PostgreSQL HQ schema.
--
-- Shared themes: a signed-in account's theme pick is saved
-- server-side so it follows the account to another till or device.
-- The desktop, mobile PWA, and contractor portal all read it on
-- sign-in (the account pick wins over the browser-local choice);
-- the storefront has no sign-in and keeps its local choice only.
--
-- * `theme` — one of the five builtin theme ids (`expanse`,
--   `mono`, `dark`, `lcars`, `tos`), or NULL for "no account
--   pick yet" (the browser-local choice / default applies).
--   Only builtin ids are ever stored: custom themes stay
--   browser-local on the desktop and are never sent to the
--   account. The edge validates the id on write (400 otherwise);
--   this column carries no constraint of its own so an old row
--   can never break a read.
--
-- No f32/f64 anywhere. No credentials in this table.

ALTER TABLE users ADD COLUMN theme TEXT;
