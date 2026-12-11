# Rust POS — Plan Progress

Source of truth: `~/workspace/your_files/decor-fusion-pos-plan/architectural-specification.md`
Repo: https://github.com/kielforeman-collab/rust-pos (public, `main`)
Local: `~/workspace/decor-pos/` — Rust 1.99 (`~/.cargo/bin`), Rust 2024, Apache-2.0 OR MIT.

Benjamin Moore COLORx is **deferred post-v1.0** (spec §9) — no COLORx code in any phase.
Nov 26 rescope (Kiel): tinting is **formula tracking only** — the POS keeps track of
formulas, it never drives a tint machine (no VirtualTinter, no dispense, no colorant inventory).
Standing caveats: PostgreSQL round-trip never tested live (no PG server in this VM);
tax/eco-fee presets are sample values; native Tauri shell build unverified in VM
(`gdk-3.0` missing, apt broken on `libzstd-dev`) — verified dev path is
`rp-server edge :8080` + `npm run dev :1420`.

Status key: ✅ done · 🔄 in progress · ⬜ not started. Each phase's builder updates
only its own section, ticking items as they are verified — not when code merely exists.

## Phase 0 — Core Engine & Blueprint (v0.1) — ✅ DONE Nov 25, 2026
### Scope
- ✅ `rp-domain` — Money/rust_decimal, UOM, matrix pricing, US/CA tax + PaintCare/eco fees, AR aging, tint costing
- ✅ `rp-db` — sqlx AnyPool, PG + SQLite migrations
- ✅ `rp-auth` — real Argon2id + PIN/badge, RBAC (WebAuthn/OIDC stubbed NotImplemented)
- ✅ `rp-api` — Axum, OpenAPI 3.1, `/health` live, auth routes 501
### Verification
- ✅ `cargo test --workspace` — 54/54 passing
- ✅ `cargo clippy --workspace --all-targets -- -D warnings` — clean
- ✅ `cargo fmt --all -- --check` — clean
### GitHub
- ✅ 60 files on `main` via browser upload (connector push 403'd at the time), latest `3551557`

## Phase 1 — Offline Counter POS & Hardware (v0.2) — ✅ DONE Nov 25, 2026
### Scope
- ✅ `rp-edge` — SQLite WAL daemon, HTTP+WS API, tills/Z-report, holds/quotes/returns/layaways
- ✅ `rp-sync` — UUIDv7 outbox, replay-safe ledger merge, append-only union, completed txns immutable
- ✅ `rp-hw` — real ESC/POS + ZPL bytes, HID scanner parse, drawer kick, mock printer/drawer
- ✅ `rp-payments` — provider trait, mock + standalone terminals, 3% card surcharge (Stripe Terminal skeleton errors without credentials, never calls API)
- ✅ `pos-desktop` — Tauri 2 React checkout, keyboard-first (native shell unverified in VM; dev path `rp-server edge :8080` + `npm run dev :1420` verified live end-to-end)
### Exit test
- ✅ Offline cash sale → receipt + drawer → sync → HQ inventory/AR match edge exactly; replay is a no-op; return reverses on next sync
### Verification
- ✅ `cargo test --workspace` — 130/130 passing
- ✅ clippy clean, fmt clean
### GitHub
- ✅ Pushed via connector in ONE commit `267edca` (111 files). Connector writes confirmed working.
### Known limits
- ✅ All four Phase 1 counter limits (provider refunds on returns, DB-backed holds, card auto-void on failed commit, and real signed-in cashier attribution) were closed on Nov 28, 2026 (see bottom section).

## Phase 2 — Formula Tracking & Vendor EDI (v0.3) — ✅ DONE Nov 25, 2026; rescoped Nov 26, 2026
### Scope — kept (formula tracking only; Kiel, Nov 26: the POS tracks formulas, it never drives a tint machine)
- ✅ Formula tracking — formula lookup by name/code and by customer colour history
- ✅ `rp-edi` — X12 850 PO generation, 856 ASN + 810 invoice intake, vendor catalog CSV import
- ✅ `rp-plugin-sdk` — real HTTP transport (spawns/manages plugin child process; gRPC/WASM honest NotSupported stubs)
- ✅ `rp-reports` — daily usage, low-stock alerts (JSON + text)
- ✅ `rp-jobs` — daily 06:00 UTC registry, run_now/run_due, in-memory history
- ✅ Edge formula endpoints + HQ admin endpoints
### Dropped Nov 26 (machine tinting — not needed)
- ❌ `VirtualTinter` + deterministic dispense simulation
- ❌ `TinterPlugin` machine interface + `HttpTinterPlugin`
- ❌ Colorant inventory, shortage/threshold alerts, tint job lifecycle
- ❌ Edge dispense endpoints
### Exit test
- ✅ Formula tracking — past-colour lookup returns the stored formula (exercised by the Phase 2 exit test's lookup step)
- ❌ Old exit test's dispense leg (virtual dispense → levels decrement → threshold alert) — dropped with the machine scope
### Verification
- ✅ `cargo test --workspace` — 209/209 passing
- ✅ clippy clean, fmt clean
### GitHub
- ✅ Pushed via connector in ONE commit `817d89f` (148 files, 37 new)
### Note
- ✅ Machine-tinting code (`df-tinter`, `rp-plugin-sdk/src/tinter.rs`, canister `colorant_levels`/`tint_jobs` repos, `shortage-alerts`, `/pos/tinting/dispense`) removed Nov 28, 2026 (see bottom section). Legacy `0003_phase2` SQL migrations stay untouched for existing DB checksums.
- The `HttpTinterPlugin ↔ TinterPlugin unification` open item is closed by this rescope (moot — the whole machine interface is dropped).
### Known limits
- PG round-trip still untested; no product min-level table (low-stock product thresholds caller-supplied); job history in-memory only; decorating verticals (flooring/window/wallpaper/sample loans) deliberately left out — flags only.

## Phase 3 — Contractor AR, Inventory & Back-Office (v0.4) — ✅ DONE Nov 26, 2026
### Scope
- ✅ `rp-ar` — charge accounts COD/NET/EOM, credit check blocks at/over limit, FIFO payment allocation, finance charges on 31+ day overdue balances (idempotent per period), collections queue oldest-bucket-first, statement batch data with exact identity check
- ✅ Migration `0005_phase3` — statements, inventory_transfers, physical_counts, reorder_points (credit_limit/credit_hold already existed since 0001)
- ✅ `rp-db` AR repos + edge checkout credit-enforcement (409 on hold/over-limit, charge entry in the same tx as the sale) + AR payment/finance-charge/collections/statement methods
- ✅ `rp-reports` Typst 0.15.1 statement PDFs (real PDFs; prebuilt binary at `~/workspace/tools/typst/`)
- ✅ `rp-accounting` — CSV + QuickBooks IIF exports with round-trip/validating parsers, AccountingPlugin trait + file-based adapters (no live QB/Xero API)
- ✅ `rp-jobs` monthly-statements + finance-charges jobs; `rp-server` CLI `statements run --period YYYY-MM` + `accounting export`
- ✅ `web-backoffice` — React 19 + TS + Vite on :1421, 7 tabs, all real edge API: Inventory, Purchasing (Min/Max + velocity suggestions, PO create/receive), Transfers (draft→ship→receive), Counts (scan/reconcile), Shelf Tags (ZPL), Pricing (bulk matrix editor, min-margin guardrail), AR reads
- ✅ Edge inventory endpoints + HQ read surface in `rp-api`
### Exit tests
- ✅ (a) Statement batch reconciles to the cent (400 + 300 − 150 + 3.75 finance = 553.75 exactly); re-run is a no-op; over-limit/on-hold charges rejected with zero AR rows
- ✅ (b) Multi-store transfer A −5 / B +5 with in-transit leg in both ledgers
- ✅ (c) Count reconciliation posts exact count_adj (−2 / +2) and on-hand equals count; statement PDF verified real via pdftotext extraction of key figures
### Verification
- ✅ `cargo test --workspace` — 267/267 passing (cargo test + nextest)
- ✅ clippy clean, fmt clean, back-office `npm run build` clean
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `65e96f0` (224 files, Phases 3 + 4 together, per Kiel's pick)
### Known limits
- PG round-trip still untested; job history still in-memory (job_runs table deferred again); unallocated payments count in closing but not aging; Typst CreationDate changes sha256 on re-render; charge for a customer with no edge row is not blocked (HQ enforces on sync); shelf-tag barcode is the SKU (no barcode repo wired).
- Fixes folded in during verification: rp-edi PO `created_at` now derives from the passed PO date (was wall-clock — date-rot test failure), rp-edge `let...else` → `?`, test-helper arg bundling.

## Phase 4 — Vendor EDI, CRM & Delivery Logistics (v0.5) — ✅ DONE Nov 26, 2026
### Scope
- ✅ `rp-edi` full X12 — 850 PO / 855 PO ack (parse + build, application is a report only — the PO is never mutated) / 856 ASN / 810 invoice / 832 price catalog (parse + build, apply report is review-only; `mark-applied` records the decision, writes no prices)
- ✅ 3-way match (PO ↔ ASN ↔ invoice) with per-line status + variance flags; persisted as match reports
- ✅ SFTP/AS2 file-based transports only, no live vendors — `LocalSftpStandIn` stages files under `outbox/`/`inbox/`/`processed/` (no SSH, no remote server, no delivery confirmation); AS2 MIME packaging + MDN real, sign/encrypt return `NotSupported` (no network, no crypto)
- ✅ `rp-plugin-sdk` EDI side — `EdiVendorPlugin` trait, `FileEdiVendorPlugin`, `HttpEdiVendorPlugin`
- ✅ `rp-crm` (new crate, pure domain) — activity log + `ActivityType`, reminder tickler (due = max(due, snoozed); complete/snooze errors on completed), appointments (valid window, overlap = same contractor OR same staff, scheduled only), saved views (two distinct dialects — `CustomerFilter` and `ActivityFilter`), lapsed-contractor report (never-purchased first, then oldest first, strictly > N days)
- ✅ `rp-delivery` (new crate, pure domain) — dispatch state machine (`draft → assigned → out_for_delivery → delivered`, direct jump to delivered refused), POD (signature bytes + SHA-256, photo ref + SHA-256; complete only with both), packing slips (42-col text, ESC/POS, ZPL)
- ✅ Migrations `0006_phase4`, `0007_phase4_crm_delivery`, `0009_phase4_edi` (both dialects; 0009 reserved — do not reuse) + `rp-db` repos (crm_activities, appointments, crm_saved_views, deliveries, delivery_events, delivery_pods, packing_slips, po_acknowledgments, invoice_match_reports, price_catalog_applications, transport_records)
- ✅ `rp-edge` wiring (delegates to the domain crates, no second implementation) — CRM activities CRUD, reminders due/overdue + complete/snooze, appointments CRUD + by-day/by-contractor, saved views CRUD + run (activity dialect) and run-customers (customer dialect via `evaluate_saved_view`, which rejects activity-dialect JSON), lapsed report, deliveries create/dispatch/assign/status/packing-slip/POD (JSON base64 signature + photo ref + SHA-256; a POD without both is refused up front and writes nothing), EDI send/intake/match/acks/price-applications/transport/catalog-import
- ✅ `rp-api` HQ reads — `GET /api/v1/crm/activities`, `/crm/appointments`, `/deliveries/dispatch`, `/edi/documents` (plain JSON reads, not in OpenAPI `paths`)
- ✅ `rp-server` CLI `edi send|intake|match|catalog` (JSON out; SQLite file must already exist)
- ✅ `web-backoffice` — now 9 tabs, all real edge API: new CRM tab (activities, tickler, appointments, saved views, lapsed report) and Delivery tab (dispatch board + assign + POD status + packing slip); EDI view under Purchasing (PO send, intake, three-way match, acks, price-application review, transport records, catalog CSV import)
### Exit tests
- ✅ (a) X12 850/856 round-trip — PO → 850 sent via the local SFTP stand-in → 855/856/810 intake → three-way match `matched` at 477.00 → 832 apply report (reprice/add/skip); mark-applied leaves product prices unchanged; re-sending a sent PO fails; an 855 for an unknown PO errors
- ✅ (b) Delivery cannot close without recorded signature + photo reference (POD gating) — direct jump to `delivered` refused; signature-only POD refused up front with nothing written (delivery stays `out_for_delivery`, no audit event, no pod row); sig+photo closes out with audit event + packing slip rendering the sale's line/doc number; linked open order auto-closes to `completed`
- ✅ (c) Lapsed-contractor report includes a stale contractor, excludes a recent one — never-purchased (B) first, then lapsed (A, 100 days); recent buyer (C) and retail (D) absent; 200-day window clears A; tickler complete/snooze rules and errors; same-contractor and same-staff overlap blocked, adjacent/parallel free, cancel frees the slot; saved-view dialects kept distinct (activity view matches open follow-ups only; customer view matches buyers only; customer endpoint rejects activity-dialect JSON)
### Verification
- ✅ `cargo test --workspace` — 327/327 passing (58 suites, 0 failed; `cargo nextest run --workspace` 325/325)
- ✅ clippy clean (`-D warnings`), fmt clean, back-office `npm run build` clean (tsc + Vite, 32 modules, 278.60 kB JS)
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `65e96f0` (224 files, Phases 3 + 4 together, per Kiel's pick)
### Known limits
- SFTP is a local stand-in only (no SSH/remote/delivery confirmation); AS2 has no network/crypto; POD is bytes+hash over JSON, no camera hardware, no photo stored; ack application is a report, PO untouched; 832 mark-applied records review only, no repricing; lapsed report is edge-only (no rp-api read); activity-filter endpoint parses leniently, so running it on a customer-dialect view matches every activity — use the customer endpoint for customer views; PG round-trip still untested.
- Fixes folded in during verification: rp-api version strings 0.4.0 → 0.5.0 (health test), rp-edge re-exports/signatures aligned to the sibling crates (old 4-arg `assign_delivery` removed, 7-arg state-machine version kept), `Serialize` added to rp-edi row types, rp-server `run_edi_intake` refactored behind an `EdiCtx` struct (clippy too-many-arguments).

## Phase 5 — Mobile PWA/Tauri & Contractor Portal (v0.6) — ✅ DONE Nov 26, 2026
### Scope
- ✅ `rp-portal` (new crate, pure domain) — portal access (`portal_enabled` gate), bill-pay intent validation, formula-reorder requests, BOPIS order validation, mobile KPIs view
- ✅ Migration `0010_phase5` — `portal_payments` (idempotency-keyed bill payments, provider reference only, no PAN/CVV) + `bopis_orders` (guest pickup contact) (both dialects)
- ✅ `rp-edge` portal wiring — portal customer/invoices/statements/formulas/payments, formula reorder (priced via matrix path, line linked to formula), bill pay (mock-provider authorize → FIFO AR post, idempotent replay), catalog, BOPIS order + pickup completion, mobile KPIs
- ✅ `mobile-pwa` — React 19 + TS + Vite on :1422, offline-first (hand-rolled SW + manifest, localStorage outbox + manual Sync), Tauri 2 Mobile wrapper files (`src-tauri/tauri.conf.json`, unverified — no Android SDK in VM)
- ✅ Warehouse — PO receive, counts, transfers (all real edge API)
- ✅ Outside Sales — KPIs, CRM, quotes (all real edge API)
- ✅ Delivery Driver — POD flow (canvas signature + photo file → SHA-256; server gates on both)
- ✅ `web-portal` — React 19 + TS + Vite on :1423, 24/7 Contractor Portal: overview, invoices, statements, formula reorders, US/CA online bill pay (mock provider)
- ✅ Retail BOPIS storefront — React 19 + TS + Vite on :1424: public catalog, cart, mock checkout, order status + counter pickup completion
- ✅ Demo seed `apps/phase5-seed-demo.sql` — portal contractor C-PORTAL (700.00 open), formula OC-17 White Dove, 10 gal on hand
### Exit test
- ✅ Contractor online formula reorder + statement payment auto-applied to AR — Rust exit test `phase5_portal_exit` + my own live HTTP re-verification: reorder TX-000001 (2 gal, grand 216.1088) → bill pay 150.00 card (mock_1, FIFO to oldest 400.00 charge) → balance 700.00 → 550.00 exactly, replay returns same entry, statement closing 550.00; BOPIS order TX-000002 → pickup completed, on-hand 10 → 8, committed 0
### Verification
- ✅ `cargo test --workspace` — 328/328 passing (Phase 4 was 327; Phase 5 added 1 exit test)
- ✅ clippy clean, fmt clean
- ✅ Frontend `npm run build` clean — mobile-pwa (255 kB JS), web-portal (237 kB), web-storefront (236 kB)
- ✅ Live HTTP verification by me from a clean seeded edge: portal reorder + bill pay + replay + BOPIS order/pickup + KPIs (open_orders 2, AR 550.00)
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `e4ae658` (279 files, 57 new; 2 binary PWA icons excluded — connector cannot carry binaries)
### Known limits
- PG round-trip still untested; bill pay has no surcharge in v0.6; portal has no separate login (customer id is the scope — anyone with the id can view that contractor's portal); mobile KPIs use the UTC calendar day (store-local day is a follow-up); BOPIS pickup completion is not idempotent (a double-complete is refused as already-completed, but the mobile outbox replay of POD/counts/PO-receives can double-apply — only portal bill-pay is idempotent); POD stores photo ref + hash only, no photo bytes, no upload endpoint; Tauri Mobile wrapper unverified (no Android SDK in VM); statements tab is empty until a month-end run exists; API-shape notes: Money currency serializes as `"Usd"`/`"Cad"` (not `"USD"`), reorder fulfillment over HTTP is `"Pickup"`/`"Delivery"` (variant names), statements return raw decimal strings (not Money objects); Vite dev binds `::1` only — use `http://localhost:<port>`, not `127.0.0.1`.
- Fixes folded in during verification: health-version test assert 0.5.0 → 0.6.0; `default_provider` made `pub(crate)` for the portal module; `insert_order_tx` args bundled into `OrderTxParams` (clippy too-many-arguments).

## Phase 6 — BI, Scheduling+, Migrator & v1.0 — ✅ DONE Nov 26, 2026
### Scope
- ✅ `rp-reports` KPI dashboards + ad-hoc inquiries — sales, margin (revenue − COGS), inventory turns from the append-only ledger, AR aging (same derivation as statements), formula usage (tracking only); `GET /bi/kpi`, `/bi/inquiry`, BI tab in web-backoffice
- ✅ PaintCare/Eco remittance reports — eco-fee totals by (country, region, store, category) from real transaction lines, JSON + CSV with TOTAL row; `GET /bi/eco?format=json|csv`
- ✅ Excel/PDF scheduled emails — `scheduled-report-email` job (Daily 07:00 UTC) renders KPI PDF + eco CSV into a file-based email outbox (`manifest.json`, status `"queued"` — never `"sent"`); no SMTP anywhere; no native `.xlsx` (no xlsx crate vendored offline — CSV + PDF only)
- ✅ `rp-scheduling` (new crate) — shift templates, staff shifts (overlap-checked), timeclock (double clock-in refused), sales-driven labor forecasting (sales per labor-hour ratio, per-day-of-week + per-hour buckets, `InsufficientHistory` rather than inventing a number), coverage check (±10% band); edge routes + Scheduling tab in web-backoffice; `labor-forecast-refresh` job (Daily 05:30 UTC)
- ✅ `rp-migrator` (new crate, lib + standalone binary) — imports legacy Decor Fusion CSVs (customers, products, formulas as tracking records, AR balances, inventory) with SHA-256 file/row checksums, per-row imported/skipped/failed with reasons, deterministic UUIDv5 re-import is a no-op; `rp-server migrate import` + `rp-migrator import`; fixtures under `crates/rp-migrator/fixtures/`
- ✅ Chaos-testing offline sync — `crates/rp-sync/tests/chaos_sync.rs` + `crates/rp-edge/tests/chaos_sync_edge.rs`: dropped/reordered/duplicated messages, two-edge same-aggregate edits, conflicting edits, outbox redrain, 40-round randomized sweep — all model-checked; found and fixed 2 real bugs (F6 partial applies silently lost — `sync_now` now marks only `applied_ids` synced; F7 one poisoned entry bricked a store's sync — conflicts now handled per-entry)
- ✅ Security/PCI review — `docs/security-review-v1.0.md`: no PAN/CVV anywhere (migration scan + payment-type key pinning tests), no hardcoded secrets, no f32/f64 in non-test Rust, all SQL parameterized, Argon2id auth; fixed F5 (DB credentials printed in logs — `redact_db_url` at all three sites); OPEN and recorded honestly: F1 rp-api has no auth, F2 edge HTTP has no auth, F3 RBAC never enforced, F4 portal scope is the customer UUID, F8 no dead-letter for conflicts, F9 no TLS/mTLS on sync, F10 no CORS/rate limiting; `cargo audit` could not run (no binary, no network) — CI must run it before any release tag
- ✅ Docker/Helm self-hosting docs — `Dockerfile` (multi-stage rust:1.99 → slim, non-root), `docker-compose.yml` (edge :8080 + api :3000 + provisioned Postgres), Helm chart `deploy/helm/rust-pos/`, `docs/self-hosting.md`; release binaries smoke-tested live; `docker build` / `docker compose up` / `helm template` NOT run (no Docker daemon or Helm binary in VM) — stated in the docs
- ✅ Version bumped to 1.0.0 (workspace + health-version asserts)
### Exit tests
- ✅ v1.0 — all prior phases' exit tests re-run green by the coordinator: offline checkout parity, tint/formula end-to-end, AR statement batch, inventory back-office, Phase 4 EDI round-trip / POD close-out / CRM lapsed, Phase 5 portal exit, Phase 6 scheduling — plus 9 rp-sync chaos tests and the migrator fixture test
- ✅ Migrator imports the sample legacy dataset with checksums matching — verified live by the coordinator: 24 rows read, 14 imported, 5 failed (all intentional bad rows with named reasons), re-import is a no-op for imported rows; inventory rows fail with "unknown store code MAIN" on an unseeded DB (documented behavior)
- ✅ Chaos sync tests pass — dropped 4 of 12 then redelivered to exact totals (inv −7, AR 200.0000); same batch 3× is a no-op (12 duplicates); two-edge same-aggregate merge inv −5, AR 150.0000; conflicting resend at 999.0000 rejected, stored TX stays 216.1088
### Verification
- ✅ `cargo test --workspace` — 402/402 passing (71 suites, 0 failed; Phase 5 was 328, Phase 6 added 74)
- ✅ clippy clean (`-D warnings`), fmt clean, web-backoffice `npm run build` clean (297.79 kB JS)
- ✅ Live checks by the coordinator: `rp-server migrate import` end-to-end on real SQLite files; release `rp-server`/`rp-api` binaries smoke-tested (`/health` ok)
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `a553a19` (329 files, 52 new; 2 binary PWA icons excluded — connector cannot carry binaries)
- ✅ Tag v1.0 created Nov 26 via browser release page (connector has no tag tool), commit `a553a19`, marked Latest
### Known limits
- PG round-trip still untested (SQLite only in this VM); Postgres migrations compile-checked only.
- No native `.xlsx` — scheduled "Excel" artifact is CSV + PDF.
- Scheduling times are UTC in v1.0; no staff directory (staff_id is a UUID text field); overnight shift templates not supported.
- Skipped sync-conflict entries stay pending forever — no dead-letter path (open F8).
- `rp-api` and edge HTTP have no auth (F1/F2); RBAC defined but never enforced (F3); portal scope is the customer UUID (F4).
- Docker image layers / compose runtime / Helm templates unverified until run on a Docker host (no daemon in VM).
- `rp-server hq` / `migrate` (standalone mode) / `standalone` are unimplemented — Postgres is provisioned only in compose.

## Phase 7 — Authentication (v1.1) — ✅ DONE Nov 26, 2026
### Scope
- ✅ Auth core — opaque session tokens (`rsp_` + 32 random bytes, SHA-256 hash stored server-side, never the raw token), 8h staff TTL / 30d portal remember-me (explicit only), migration `0012_phase7` (`roles` seed with fixed UUIDs, `users.portal_customer_id`, `sessions`), user + session repos, `rp-server users create-admin` / `create` / `list` / `revoke-sessions` CLI (no hardcoded default password; second admin needs `--force` + typed `YES`)
- ✅ HTTP enforcement — valid token required on ALL rp-api + rp-edge routes except GET /health (+ public OpenAPI doc, verified data-free); 401 unauthenticated, 403 wrong role; RBAC enforced per route from rp-auth roles (role→route matrix in docs/auth.md §6); login/counter-switch/override-verify implemented on both surfaces (were 501); logout revokes; actor identity comes from the session (`cashier_id` in request bodies ignored)
- ✅ Portal login (F4) — real contractor login (`POST /pos/auth/portal-login`) replaces customer-UUID-as-scope; session carries the linked `customer_id`; another contractor's id → 403; `portal_enabled` remains a second gate; BOPIS catalog/order placement/status stay public by design, pickup completion requires staff auth
- ✅ Frontend login screens — pos-desktop (password + PIN/badge counter-switch, manager override prompts for void/price-below-cost), web-backoffice (role-gated tabs, UI-only), web-portal (`?customer=` identity removed — customer id comes only from the login response), mobile-pwa (outbox kept on logout, replay refuses while logged out); token key `rp-pos-token`, `Authorization: Bearer`, 401 → login; public BOPIS storefront untouched
- ✅ Security review update — F1–F4 marked FIXED with mechanism in docs/security-review-v1.0.md; F8/F9/F10 stay OPEN (not in this phase)
- ✅ Coordinator fixes during verification — rp-jobs wall-clock time-bomb fixed (`run_now_at` stamps the simulated instant; `run_due` uses it); `run_users_create` 10-arg clippy error fixed by bundling into `CreateUserArgs`; two RBAC holes found by the HTTP worker and closed: scheduling now has real permissions (`SchedulingView` every staff role, `SchedulingManage` Manager/Admin) and `PortalContractor` holds no staff permissions (its `ArView` removed — it had leaked other customers' AR summaries through the unscoped staff AR routes); docs/auth.md §6/§9 + security review updated to match
### Exit tests
- ✅ (a) Unauthenticated → 401 on protected edge + HQ routes; GET /health → 200 without a token on both; OpenAPI → 200 with no data rows
- ✅ (b) Cashier token → 403 on manager-only routes (edge reorder-points, HQ colorant levels); manager token → 200
- ✅ (c) Portal login as contractor A → 200 + token with `customer_id` = A; B's statements → 403; A's own → 200; reorder for A → 200, for B → 403
- ✅ (d) Expired token (minted −1s TTL) → 401 on both surfaces; logout → 200 `{revoked: true}`, token then → 401
- ✅ (e) All prior phases' exit tests re-run green by the coordinator: 26 rp-edge exit tests + 9 rp-sync chaos + 1 migrator fixture, 0 failed
### Verification
- ✅ `cargo test --workspace` — 439/439 passing, 0 failed (Phase 6 baseline: 402; Phase 7 added 37)
- ✅ clippy clean (`-D warnings`, workspace-wide), fmt clean, `npm run build` clean in pos-desktop (253 kB), web-backoffice (304 kB), web-portal (241 kB), mobile-pwa (262 kB)
- ✅ Exit-test files re-run by the coordinator: `rp-edge/tests/phase7_http_auth.rs` 4/4, `rp-api/tests/phase7_http_auth.rs` 3/3
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `1d7cf78` (352 files, 25 new; 2 binary PWA icons excluded — connector cannot carry binaries)
- ✅ Tagged v1.1 Nov 26 via browser release page (commit `1d7cf78`, marked Latest): https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.1
### Known limits
- Tokens live in localStorage (`rp-pos-token`), readable by any script on the origin — httpOnly cookies are the follow-up before exposing the POS beyond the store network.
- No login rate limiting/lockout; no refresh/sliding sessions (8h is hard); no expired-session janitor (expired rows rejected on read, never deleted).
- PIN/badge login identifies by email — a bare PIN/badge cannot name its user (hashes can't be searched); badge-only tap-to-switch needs a non-secret badge identifier column.
- Audit actor columns: void/return record no actor; override `reason_code` accepted but not persisted.
- EDI vendor config has no separate permission (all `/edi/*` is `ReportView`-gated).
- Tauri `invoke()` calls cannot carry a Bearer token (local IPC) — login gates the UI in Tauri mode, but in-process command enforcement belongs to the Tauri layer.
- PG round-trip still untested; F8/F9/F10 stay OPEN (dead-letter, TLS/mTLS, CORS/rate limiting).

## Phase 8 — PostgreSQL HQ (v1.2) — ✅ DONE Nov 26, 2026
### Scope
- ✅ `rp-server hq` — `rp-server hq --db <url> --org-id <uuid> [--store-id <uuid>] [--listen <addr>]` (default 127.0.0.1:3000); `--db` falls back to `DATABASE_URL` env (`--db` wins; exit 2 when neither is set); connects via `rp-db::connect`, applies pending migrations, serves the `rp-api` router with the pool in `ApiState` — Phase 7 auth gate reused verbatim; logs the redacted URL, migration counts, listen address; never logs the password
- ✅ `rp-server migrate schema` — applies pending migrations, prints JSON `{database (redacted), dialect, status, newly_applied, applied}`; second run `"already_up_to_date"`, exit 0. Reporting reads sqlx's own `_sqlx_migrations` table before/after (sqlx 0.8.6 does not expose applied migrations on the migrator API)
- ✅ rp-db Postgres parity — the AnyPool layer could NOT run on Postgres at all (found live, not by audit): sqlx 0.8.6 `Any` does not rewrite `?` → `$N` (reaches PG literally, where `?` is the JSONB operator), cannot bind TEXT params to uuid/numeric/timestamptz columns, and cannot decode native PG types on read. Fix: all queries rewritten `?` → `$N` (803 placeholders, 218 literals, 19 files) and Postgres migrations use TEXT columns with the same encoding SQLite already uses (ids hyphenated, money exact decimal strings, timestamps RFC 3339, JSON verbatim). Native PG types remain a future data-layer phase (logical schema identical, reversible from here). Also fixed: `payments.authorization` is a reserved word in PG — quoted `"authorization"` in the Postgres migration + repo INSERT. New migration `0013_phase8` (both dialects): `sync_applied_entries` + `sync_conflicts` tables for idempotent ingest
- ✅ HTTP sync ingest — `POST /api/v1/sync/ingest` on rp-api, gated by `Permission::SyncIngest` (Manager/Admin staff session token only — no separate service token; recorded in docs/auth.md §6: no new credential type to build/rotate, 8h TTL is the cost). Accepts a `DeltaBatch`, applies through a DB-backed `DbHq` sink (one transaction per batch); idempotency at the DB layer via `sync_applied_entries` (`ON CONFLICT(entry_id) DO NOTHING` — replay counted duplicate, nothing else changes); same-id/different-content → `sync_conflicts`, stored row never overwritten. Edge push client: `RemoteHq` (`POST {base}/api/v1/sync/ingest`, Bearer, 30s timeout) wired via `RP_HQ_URL` + `RP_HQ_TOKEN` env (read in `Edge::open`); `sync_now_with_configured_hq` prefers remote, then in-process `MemoryHq`, else `NoHq`. Payloads enriched additively (job_id/po_number on transactions, all four deltas + unit_cost/lot on inventory, reference_type/due_date on AR) — also fixes the transfer "close" leg's `delta_in_transit` being lost in sync
- ✅ Version bump to 1.2.0 for real — workspace Cargo.toml, rp-api health version, rp-edge health (via `CARGO_PKG_VERSION`), all version-asserting tests; `grep -rn '1\.1\.0'` clean; `rp-server --version` prints `1.2.0`
- ✅ Docs — docs/self-hosting.md (HQ against PostgreSQL section, local apt Postgres provisioning, v1.2 validation notes) + docs/auth.md (§6 SyncIngest matrix row + decision note, §7 HQ bootstrap variant)
### Exit tests
- ✅ (a) `rp-server migrate schema` against fresh live Postgres applies 12 migrations `[1,2,3,4,5,6,7,9,10,11,12,13]` (no 0008), second run `already_up_to_date` — re-verified by the coordinator manually against the live DB
- ✅ (b) `rp-server hq` against live Postgres: GET /health → 200 `{"status":"ok","version":"1.2.0"}`; 3 protected routes without a token → 401
- ✅ (c) Live round-trip (re-run by the coordinator): offline SQLite edge cash sale 2 gal (grand 173.2088, TX-000001) + charge sale 1 gal (grand 86.6044, TX-000002) → HTTP ingest `applied=5 duplicates=0`; HQ inventory −3 (edge −3), HQ AR 86.6044 (edge 86.6044), rows inv=2 ar=1 tx=2; replay `applied=0 duplicates=5`, figures unchanged
- ✅ (d) Portal + AR reads against Postgres HQ return the same figures as the SQLite HQ path for the same fixture (repo-level + HTTP-level via two spawned `hq` instances; inventory on_hand −3, AR 86.6044, portal payment 150.0000)
- ✅ (e) All prior phases' exit tests re-run green: full workspace suite 458/0 (see Verification); Worker 3's per-file table: 57/57 across rp-edge/rp-sync/rp-api/rp-migrator/rp-server exit-test files
### Verification
- ✅ `cargo test --workspace --no-fail-fast` re-run by the coordinator — **458 passed, 0 failed** (Phase 7 baseline: 439; Phase 8 added 19)
- ✅ `cargo test -p rp-server --test postgres_hq_round_trip` re-run by the coordinator — **4/4 pass live** (5.9s); skips cleanly with a printed reason when no live Postgres is reachable
- ✅ clippy clean (`-D warnings`, workspace-wide), fmt clean — both re-run by the coordinator. No frontend touched, no `npm run build` needed
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `a7fc201` (361 files, 11 new; 2 binary PWA icons excluded — connector cannot carry binaries)
- ✅ Tagged v1.2 Nov 26 via browser release page (commit `a7fc201`, marked Latest): https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2
### Known limits
- Postgres columns are TEXT, not native UUID/NUMERIC/TIMESTAMPTZ — deliberate Phase 8 trade (see Scope); native types are a future data-layer phase. Spec §5's native-type language is not yet met.
- HTTP ingest auth uses a staff Manager/Admin session token (8h TTL, re-login on expiry) — no long-lived service token yet.
- `RemoteHq` edge→HQ push is exercised through the ingest endpoint test, not as a live edge-daemon push; `Edge::open` always runs SQLite migrations (edge is SQLite-only).
- `rp-server standalone` / `worker` remain Phase 0 stubs (exit 2). `docker-compose.yml` still runs the `rp-api` service (not switched to `rp-server hq`).
- The VM's Postgres is ephemeral by design: a VM restart wipes `/tmp` (including the URL/password files) and the installed server — re-provision with the apt steps in docs/self-hosting.md. Kiel's Linux box (100.94.29.18) already has Postgres 18.3 + decor-pos at v1.1 as a fallback host.
- PG round-trip test uses per-test fresh DBs (`rustpos_hq_rt_a/b/c/d`); `rp-db pg_repos` shares the `rustpos_hq` DB and its rows accumulate (fresh UUIDv7 ids per run, no cleanup).
- F8/F9/F10 stay OPEN (dead-letter, TLS/mTLS, CORS/rate limiting). No COLORx code. No f32/f64 money code.

## GUI first-run setup (v1.2.1) — ✅ DONE Nov 26, 2026
### Scope
- ✅ First-admin setup in the GUI — both surfaces (HQ was a small reuse): public `GET /pos/auth/setup-status` + `POST /pos/auth/setup` on the edge, `GET /api/v1/auth/setup-status` + `POST /api/v1/auth/setup` on HQ. Setup creates the first Admin ONLY when the users table is empty (409 otherwise, nothing created); always Admin, no role parameter accepted (unknown `role` field → 422); Argon2id via existing rp-auth/rp-db; returns the same flat `LoginResponse` as login (fresh `rsp_` token). Shared service `rp-db::setup_first_admin` (one transaction: count → ensure org row → insert user → re-count → insert session → commit); org_id from the edge/HQ configured org, org row created in-transaction when missing (PG FK needs it); `count_users` helper + executor variants in rp-db/rp-auth-http. pos-desktop login screen calls setup-status on load: `needs_setup` true → "Create your admin account" form (email, display name, password + confirm) instead of login, success logs the new admin straight in (same localStorage keys); false or status-call failure → the existing login form unchanged, login never blocked
- ✅ Coordinator fix during verification — the Phase 7 frontend `normalizeSession` (all four apps) could NOT parse the real backend response: the backend `LoginResponse` is FLAT (`{token, user_id, email, ...}`), the normalizer only read a nested `user` object, so `login()` and the new `setupAdmin()` would have thrown "Login response did not include a user id" on a successful response. Fixed in the normalizer (the one place auth.ts names for shape fixes): fall back to the top-level object when no nested user exists. Proven with a real esbuild-bundled node test importing the actual `auth.ts`: flat shape parses (token, user_id, email, display_name, role Admin, customer_id null), nested shape still accepted, missing token still throws. Same one-line fix applied to web-backoffice, web-portal, mobile-pwa (identical defect in all four)
- ✅ One-command `.env` setup: `setup.ps1` (Windows) + `setup.sh` (repo root, chmod +x) — create `.env` from `.env.example` ONLY if missing, fresh UUIDs for STORE_ID/ORG_ID, random 32-hex-char POSTGRES_PASSWORD from a crypto RNG; never overwrite (refusal message, exit 1); password printed ONCE with a "SAVE THIS PASSWORD NOW" note
- ✅ Docs: docs/self-hosting.md Docker admin step is now the GUI flow (open the POS at :1420, "Create your admin account" form); CLI `rp-server users create-admin` stays as the alternative; setup.ps1/setup.sh in the Windows instructions
- ✅ Version bump to 1.2.1 for real — workspace Cargo.toml, rp-api health version, rp-edge health (via `CARGO_PKG_VERSION`), all version-asserting tests + docs examples; `grep -rn '"1.2.0"'` clean; `rp-server --version` prints `1.2.1`
### Exit tests
- ✅ (a) Fresh DB: setup-status → needs_setup true; POST setup → 201 + `rsp_` token + role Admin + display_name defaulted to email local part; login with the new credentials → 200; setup-status after → needs_setup false (edge + HQ test files, 5 tests each)
- ✅ (b) Second POST setup (different email) → 409, user count unchanged at 1; concurrent setups → exactly one 201 + one 409, count 1
- ✅ (c) Blank email / blank password / password < 8 chars → 400, user count 0; `role` field in the body → 422, count 0
- ✅ (d) pos-desktop login screen shows the setup form when needs_setup is true and the normal login form otherwise — verified by the coordinator by tracing the code path (App.tsx:552 renders Login only; Login useEffect calls getSetupStatus once; null → "Checking first-run status…", true → setup form, false/failure → login form); no component test (pos-desktop has no test setup, none added)
- ✅ (e) setup.sh executed by the coordinator in a scratch dir: run 1 exit 0, .env with fresh UUIDs + 32-hex password; run 2 exit 1, refusal message, .env byte-identical. setup.ps1 read-verified only (no PowerShell in this VM) — its guard/exit-1/RNG/UTF-8-no-BOM logic checked by reading; needs one real Windows run before it is trusted
- ✅ (f) All prior phases' exit tests still green: full workspace suite 468/0 (see Verification); PG round-trip test re-run LIVE by the coordinator against a re-provisioned Postgres 16 (the VM restarted again and wiped /tmp; package survived, cluster re-started, role + round-trip DB re-created) — 4/4 in 5.57s
### Verification
- ✅ `cargo test --workspace --no-fail-fast` re-run by the coordinator — **468 passed, 0 failed** (Phase 8 baseline: 458; +10 new setup tests, 5 edge + 5 HQ). Full suite ran BEFORE the 1.2.1 version bump; the bump touched version strings only and every version-asserting test re-ran green after it (rp-api lib 11/11, rp-edge lib 12/12, hq_mode 1/1, phase7 api auth 3/3)
- ✅ `cargo test -p rp-server --test postgres_hq_round_trip` re-run LIVE by the coordinator — **4/4 pass** (5.57s)
- ✅ clippy clean (`-D warnings`, workspace-wide), fmt clean — both re-run by the coordinator. `npm run build` clean in all four touched apps (pos-desktop 255.84 kB, others build clean)
- ✅ Normalizer fix proven by the coordinator with a real esbuild-bundled node test against the actual `auth.ts` (see Scope) — flat + nested + missing-token cases, all pass
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `2d5d389` (365 files, 6 new; 2 binary PWA icons excluded — connector cannot carry binaries)
### Known limits
- setup.ps1 is read-verified only (no PowerShell in this VM) — needs one real Windows run before it is trusted.
- Scripts generate UUIDv4, not the UUIDv7 the `.env.example` comment suggests — `Uuid::parse_str` accepts any version, so v4 works, but if v7 is ever enforced the scripts need updating.
- Residual race window on PostgreSQL only: two concurrent setups with different emails could both commit in the sliver between the second's post-insert re-count and its commit (needs a table lock or serializable isolation); on SQLite (the edge's real DB) the single-writer lock closes it, and the concurrent test passes. HQ setup is a one-time operator action, left as a documented limit.
- No email-format validation beyond non-blank (mirrors the CLI). The GUI flow needs the pos-desktop dev server (`npm run dev`, :1420) running against an edge on :8080 — the Docker Compose stack alone does not serve the POS UI.
- The VM's Postgres is ephemeral: a VM restart wipes /tmp (URL file) — the 16 package survived the last restart, only the cluster needed re-starting and the role/DB re-creating.
- F8/F9/F10 stay OPEN. No COLORx code. No f32/f64 money code.

## GUI product import — ✅ DONE Nov 26, 2026 (pushed `240f386`, no version bump)

**Follow-up fix Nov 26 (pushed `6b74934`):** the import failed live with `row not found: store <id>` because a fresh edge database has an empty `stores` table — `Edge::open` seeds nothing and no production path ever created the configured store. Fix: `Edge::ensure_configured_store()` (org + store from config, code `MAIN`, no-op when rows exist, never overwrites), called once in `rp-server edge` startup. Country/region/postal/timezone are placeholders (no store-edit UI yet). Test `ensure_configured_store.rs` (seeds fresh DB, idempotent). Full `cargo test -p rp-edge`: 62 passed, 0 failed; clippy/fmt clean.
### Scope
- ✅ "Import products" button on the back-office Inventory tab (apps/web-backoffice, :1421): file picker accepts .xlsx and .csv; the spreadsheet is parsed IN THE BROWSER with SheetJS (`xlsx` 0.18.5, new dep) — the file itself is never uploaded, only parsed JSON rows are POSTed. Reads sheet "EXCEL" when present, else the first sheet; first row is the header.
- ✅ Preview before anything is sent: row count, first ~5 ready rows (SKU, name, list price, net price), and every row that will be skipped with its reason (skipped list capped at 20 shown). Confirm button posts only the problem-free rows; result shows created / updated / failed plus a per-row failure table. Inventory refreshes after a successful import.
- ✅ Backend: `POST /pos/inventory/import` on rp-edge (new `Edge::import_products` in crates/rp-edge/src/inventory.rs + handler/route in http.rs), gated on `PricingManage` — Manager/Admin only. Warehouse holds `InventoryAdjust` but NOT `PricingManage`, so it gets 403 (proven by test). Route + matrix row added to docs/auth.md and the http.rs route docs.
- ✅ Upsert by `(org_id, sku)`: new SKUs created, existing SKUs repriced (name + list/standard/avg cost + manufacturer code only — department, tax class, type, UOM untouched), so re-importing the same file is safe. One bad row never fails the batch; failures carry the 1-based spreadsheet row number and a named reason. 10,000-row per-request cap; unknown store_id → 404; empty rows → 400.
- ✅ Row mapping / validation in unit-testable `rp-db::product_import` (`parse_money`, `validate_import_row`, `import_products`) + `update_imported_product` repo fn. Prices are `Decimal`, "$"/commas stripped, negatives rejected. Column mapping: SKU → sku, Product Name → name, List Price → list_price, NET Price → standard_cost (and avg_cost on create), Brand Code → manufacturer_code. NOT stored (no columns): Category, French Description, French Category Name, Line, Color, Size, Product UPC, MSRP, MAP, Brand Discount Y/N, Brand Discount, Attention flags — the preview and this doc say so; MSRP/MAP are still validated when present (garbage → bad row). Defaults for columns the file cannot supply follow the existing seed pattern: product_type "paint_base", base_uom "gal", fresh `Uuid::now_v7()` department_id / tax_class_id (no departments or tax-class tables exist — free-form UUIDs, no FK). The malformed shifted row (sheet row 1012: every cell "K7931X-001") is rejected by the price check with reason `net_price "K7931X-001" is not a valid price` (backend) / `List Price price "K7931X-001" is not a valid price` (preview).
- ✅ Role-gating in the UI is Manager/Admin only (mirrors the BI-tab pattern); the backend enforces it — the button is hidden for other roles and the endpoint 403s them.
### Verification
- ✅ rp-db: 7 unit tests (`product_import::tests`: money parsing, missing SKU/name, bad/missing prices, malformed shifted row, optional MSRP/MAP) + 4 SQLite integration tests (`sqlite_product_import.rs`: create-then-update on re-import, duplicate SKU in one file, bad rows don't fail the batch, malformed shifted row) — 11/11
- ✅ rp-edge: 4 HTTP integration tests (`product_import.rs` over the real router): unauthenticated → 401; Cashier + Warehouse → 403, Manager + Admin → 200; mixed batch (1 create + 1 update + 3 failures incl. row 1012) with DB repricing verified; unknown store → 404 — 4/4
- ✅ Dry-run of the REAL frontend parser against the REAL file (esbuild-bundled `productImport.ts` run in node, read-only, nothing written to any database): 1,228 rows parsed, 1,227 ready, 1 skipped (sheet row 1012, malformed row, named reason), 0 duplicate SKUs
- ✅ Frontend builds: `npm run build` (tsc + vite) clean in apps/web-backoffice (bundle 646.96 kB — SheetJS; chunk-size warning only, no error)
- ✅ `cargo fmt --check` clean and `cargo clippy -p rp-db -p rp-edge --all-targets` clean for the touched crates (clippy run before the final fmt pass; fmt touches formatting only)
- ✅ Full `cargo test -p rp-db -p rp-edge` suite: **115 passed, 0 failed** (exit 0; ~10.5 min, dominated by the slow Argon2-seeded auth tests — no failures anywhere, including all pre-existing suites)
### GitHub
- ✅ Pushed Nov 26 via connector in ONE commit `240f386` (369 files, 6 new; 2 binary PWA icons excluded — connector cannot carry binaries)
### Known limits
- Imported products carry the seed defaults (product_type "paint_base", base_uom "gal", fresh department/tax-class UUIDs) — the price list has no UOM/type/department columns. A later pass could map BM Size codes to UOMs or real departments; deliberately not invented here.
- Category / UPC / MSRP / MAP are not stored — if Kiel wants them searchable later, `products` needs new columns (a migration, not a silent drop).
- The 10,000-row cap and the per-row (non-transactional) upsert are deliberate: a failure mid-batch leaves earlier rows imported, reported in the result.
- The frontend bundle grew ~430 kB (SheetJS); no code-splitting done — back-office only, acceptable.

## CI installer downloads (v1.2.2) — ✅ DONE Nov 28, 2026
### Scope
- ✅ Release workflow `.github/workflows/release.yml` — on tags `v*`, two build jobs: Windows (`windows-latest`, free for public repos with MSVC/Windows SDK/NSIS/WiX) builds the Rust POS desktop installer (NSIS `.exe` + WiX `.msi`) + `rp-server` Windows binary; Linux (`groundbox-4vcpu`) builds the desktop installer (`.rpm` + `.AppImage`, switched from `.deb` in `7fd897b`) + `rp-server` Linux binary. Each build job uploads run artifacts; a `publish` job (`groundbox-4vcpu`, tag runs only) attaches both sets to the GitHub release for the tag, so two jobs never race creating the release. `workflow_dispatch` supports a `platform` choice (`all` / `linux` / `windows`) and stops at artifacts — no release — which is how the pipeline is tested before any tag.
- ✅ Existing CI check job moved `ubuntu-latest` → `groundbox-4vcpu` (one-line change per Groundbox docs). Groundbox free plan: 3,000 CI minutes/month; the GitHub App must be installed for this repo or Groundbox jobs queue forever.
- ✅ Version bump 1.2.1 → 1.2.2 for real — workspace Cargo.toml, rp-api health version, all version-asserting tests, docs/self-hosting.md examples; tauri.conf.json + pos-desktop package.json were still at 0.2.0 (Phase 1) — both now 1.2.2, package-lock.json root version too.
- ✅ App icon as text SVG `apps/pos-desktop/src-tauri/icons/icon.svg` — same mark as the PWA icon-512.png (navy `#1a1a2e` ticket: white rounded rect 64..448, rx 48, cut by a 65px navy band at y 224..288, measured from the PNG). CI generates the binary icon set with `cargo tauri icon` before building; `tauri.conf.json` lists `32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.icns`, `icon.ico`, `icon.png`; no binary icon files are committed.
- ✅ Tauri builds use `cargo tauri build --features tauri-shell` (plain build exits 2 without the shell feature) with explicit bundles (`nsis,msi` on Windows, `rpm,appimage` on Linux); Linux job installs the webkit/appindicator/librsvg/patchelf deps first.
### Verification
- ✅ Both workflow files parse as YAML and pass on GitHub Actions
- ✅ CI on `82a2967` passed (run `46120986250`, 2m44s — Rust `check` + all 4 frontend builds)
- ✅ Version-asserting tests re-run green after the 1.2.2 bump: rp-api lib 11/11, rp-edge lib 22/22, rp-server hq_mode 1/1, rp-api phase7_http_auth 3/3, rp-server postgres_hq_round_trip 4/4 (live leg skipped — no live Postgres in this VM)
- ✅ `workflow_dispatch` dry-run of `release.yml` on `82a2967` **PASSED** (run `46120995977`: `build-linux` 7m6s, `build-windows` 23m39s; both `decor-pos-linux` and `decor-pos-windows` artifacts uploaded cleanly)
- ✅ Tagged release `v1.2.2` **PUBLISHED** (re-tagged on `6b6bb73`, run `46130155428`: `build-linux` 7m42s, `build-windows` 22m12s, `publish` 13s; earlier `.deb` run `46122843029` superseded) — all 6 assets verified live on GitHub Release `v1.2.2`:
  - `Decor.POS_1.2.2_x64-setup.exe` (5.8 MB) — Windows NSIS installer
  - `Decor.POS_1.2.2_x64_en-US.msi` (8.3 MB) — Windows MSI installer
  - `df-server-v1.2.2-windows-x86_64.exe` (22.6 MB) — Windows server binary
  - `Decor.POS-1.2.2-1.x86_64.rpm` (9.4 MB) — Linux RPM package
  - `Decor.POS_1.2.2_amd64.AppImage` (87.3 MB) — Linux AppImage
  - `df-server-v1.2.2-linux-x86_64` (27.8 MB) — Linux server binary
### GitHub
- ✅ Historical troubleshooting: Release #1 (`46107924150`) failed on Windows (no bash for `dtolnay/rust-toolchain`) and Linux (missing `bundle.icon` for AppImage); Release #2 (`46109942823`) & #3 (`46111316618`) passed Linux, failed Windows on `groundbox-windows-4vcpu` because `rustup` defaulted to `x86_64-pc-windows-gnu` without `dlltool.exe`.
- ✅ Fixes committed & pushed: `82a2967` switched `build-windows` to GitHub-hosted `windows-latest` + `dtolnay/rust-toolchain@stable` and added `icons/icon.ico`/`icons/icon.icns` to `tauri.conf.json`; `7fd897b` switched Linux bundle from `.deb` to `.rpm` (verified in run `46125808511`).
- ✅ Release `v1.2.2` re-tagged at `6b6bb73` (CI run `46126461287` passed) and published live with `.rpm`: https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.2
### Known limits
- The release jobs do not re-run the test suite: a tag points at a main commit, and the check job runs on every push to main, so tagged code has already passed tests + clippy + fmt. A tag cut on a commit whose check run has not finished yet would ship untested code.
- `rp-server` is the only server binary in the release (edge + HQ modes in one binary); the mobile PWA / Tauri Mobile wrapper is not built here.
- Windows installer needs WebView2 on the target machine (standard on Windows 10/11); compiling `tauri-cli` from source makes the Windows job ~24 min (switching to prebuilt `@tauri-apps/cli` or `taiki-e/install-action` is an easy future speedup).

## pos-desktop polish & default theme — ✅ DONE Nov 27, 2026
### Scope
- ✅ Multi-line same-SKU ticket preview fix (`apps/pos-desktop/src/components/Ticket.tsx`): `lineAmount` matches server preview lines by row index (verified against `product_id`) instead of `.find()`, and uses exact decimal helpers (`mulDecimals` + `discountedPrice`) instead of `Number()` for provisional totals.
- ✅ Real tint color swatches (`types.ts`, `TintModal.tsx`, `Ticket.tsx`): added optional `colorHex?: string | null` to `TintInfo`, persisted `rgb_hex` through `TintModal`, and rendered the actual swatch hex on ticket lines instead of hardcoded `#3d4a57`.
- ✅ Sidebar cleanup (`Sidebar.tsx`): removed hardcoded `badge: '2'` on `Deliveries`.
- ✅ Custom theme contrast (`styles.css`): `:root[data-theme="custom"]` now derives `--panel`, `--panel-2`, `--field`, `--ink-2`, `--ink-3`, `--line`, `--line-strong`, and `--sel` via `color-mix(in srgb, ...)` for readable hierarchy.
- ✅ Lazy-loaded SheetJS (`productImport.ts`): converted `xlsx` to a type-only import + dynamic `await import('xlsx')` inside `parseImportFile`, splitting SheetJS into its own on-demand chunk.
- ✅ Default theme (`themes.ts`, `styles.css`): switched `DEFAULT_THEME_ID` and `:root` fallback tokens from `tos` to `mono` (`Document · B/W`) so initial paint matches without FOUC; all themes (`tos`, `lcars`, `expanse`, `dark`, custom) stay selectable.
- ✅ `.gitignore`: added `node_modules/`, `dist/`, and `*.tsbuildinfo`.
### Verification
- ✅ `apps/pos-desktop` `npm run build` (`tsc -b && vite build`) clean with zero errors and zero chunk-size warnings: main JS bundle `384.13 kB` (down from ~720 kB), lazy `xlsx` chunk `429.52 kB`.
### GitHub
- ✅ Pushed to `main`: `0f40ba8` (polish fixes + `.gitignore`) and `ff901ab` (default theme `mono`).

## Backend monolith modularization — ✅ DONE Nov 27, 2026
### Scope
- ✅ `crates/rp-edge/src/http.rs` (3,771 lines) → `crates/rp-edge/src/http/`: split into `mod.rs` (router, WS, shared error/query helpers, public re-exports), `pos.rs`, `bi.rs`, `inventory.rs`, `crm.rs`, `delivery.rs`, `edi.rs`, `portal.rs`, `scheduling.rs`, `auth.rs`, and `tests.rs` (0 behavior change, all `rp_edge::http::*` exports preserved).
- ✅ `crates/rp-edge/src/edge.rs` (1,965 lines) → `crates/rp-edge/src/edge/`: split into `mod.rs` (`Edge` struct, init/config/pricing/serve/`test_support`), `checkout.rs`, `tills.rs`, `returns.rs`, `holds_quotes.rs`, and `sync.rs`.
- ✅ `crates/rp-api/src/lib.rs` (2,070 lines) → split into `lib.rs` (state, OpenAPI `ApiDoc`, router, re-exports), `schemas.rs`, `auth.rs`, `tinting.rs`, `reports.rs`, `reads.rs`, and `tests.rs` (all public exports and OpenAPI 3.1 paths preserved).
- ✅ `crates/rp-server/src/main.rs` (2,197 lines) → split into `main.rs` (dispatch + unit tests), `cli.rs`, `db.rs`, `hq.rs`, `edge.rs`, `ops.rs`, `edi.rs`, and `users.rs`.
- ✅ `crates/rp-edge/src/inventory.rs` (1,554 lines) → `crates/rp-edge/src/inventory/`: split into `mod.rs` (balances, reorder points, product import, shelf tags, shared outbox helper, public re-exports), `purchasing.rs` (replenishment + POs), `transfers.rs`, `counts.rs`, `pricing.rs`, and `ar_reads.rs`.
- ✅ Bonus Rust 1.100 clippy fix in `crates/rp-db/src/vendors.rs`: replaced redundant closure with `crate::purchase_orders::po_from_row`.
### Verification
- ✅ `cargo fmt --all -- --check` — clean.
- ✅ `cargo clippy --workspace --all-targets -- -D warnings` — clean across all workspace crates.
- ✅ `cargo test -p rp-api -p rp-server -p rp-edge` — **105 passed, 0 failed** across 27 test suites (after `1ce55f9`), plus `cargo test -p rp-edge --lib --test inventory_backoffice --test product_import --test ar_statement_batch` — **38 passed, 0 failed** after the `inventory/` split.
### GitHub
- ✅ Pushed to `main`: `1ce55f9` (`http/`, `edge/`, `rp-api`, `rp-server`, `rp-db` clippy fix) and `b4e2e8e` (`inventory/`).

## Frontend consolidation (`pos-desktop` absorbs `web-backoffice`) — ✅ DONE Nov 27, 2026
### Scope
- ✅ Absorbed every remaining `apps/web-backoffice` workflow into `apps/pos-desktop` using `pos-desktop`'s CSS token/theme system (no hardcoded colors, works across `mono`, `dark`, `expanse`, `lcars`, `tos`, and custom themes):
  - `backofficeTypes.ts` + `backofficeApi.ts` — modular types and authenticated `/api` client helpers (401 clears session).
  - `DeliveriesScreen.tsx` — dispatch board (status/date filters), create delivery, assign driver/vehicle, status transitions, 42-col packing slip preview, and POD close-out (signature + photo ref + SHA-256).
  - `CountsScreen.tsx` — start physical count, scan counted quantities via `ProductPicker`, reconcile variances and inspect posted adjustments.
  - `CrmScreen.tsx` — activities CRUD, due/overdue reminder tickler (complete/+24h snooze), appointments CRUD/cancel, saved views (activity + customer dialects), and lapsed-contractor report.
  - `SchedulingScreen.tsx` — shift templates, daily staff shifts & status, timeclock clock-in/out, labor forecast & coverage check.
  - `ReportsScreen.tsx` — daily usage & low-stock reports, PaintCare/Eco remittance with CSV download, ad-hoc transaction inquiry, and scheduled email outbox.
  - `PricingRulesPanel.tsx` + ZPL shelf tags integrated into `ProductsScreen.tsx` (`Catalog & stock` / `Pricing rules` tab + `Generate shelf tag (ZPL)` on product detail).
  - `EdiIntakePanel.tsx` integrated into `OrdersScreen.tsx` (collapsible `EDI intake & 832` panel for 855/856/810/832 intake, 832 review `mark-applied`, and vendor catalog CSV import).
- ✅ Updated `Sidebar.tsx` and `App.tsx` so all 12 sidebar items (`Transactions`, `Deliveries`, `Orders`, `Transfers`, `Counts`, `Products`, `Customers`, `CRM`, `Vendors`, `Scheduling`, `Dashboards`, `Reports`) are wired live.
- ✅ Retired and removed `apps/web-backoffice/` (~4.8k LOC duplicate React app deleted) and updated `README.md`, `docs/index.html`, and `docs/auth.md`.
- ✅ CI (`.github/workflows/ci.yml`): added `frontend` build matrix (`npm ci && npm run build` for `pos-desktop`, `mobile-pwa`, `web-portal`, `web-storefront`) and expanded the `f32`/`f64` guard across all 8 financial/transactional crates (`rp-domain`, `rp-db`, `rp-auth`, `rp-ar`, `rp-accounting`, `rp-edge`, `rp-edi`, `rp-payments`).
### Verification
- ✅ `apps/pos-desktop` `npm run build` (`tsc -b && vite build`) clean — main bundle `445.40 kB` (`122.08 kB` gzipped), lazy `xlsx` chunk `429.52 kB`, zero warnings.
- ✅ `apps/mobile-pwa`, `apps/web-portal`, `apps/web-storefront` `npm ci && npm run build` — all 3 clean.
- ✅ Float-money grep across all 8 financial crates — clean.
### GitHub
- ✅ Pushed to `main`: `099e1d9` (CI run `46119908512` passed).

## Machine-tinting cleanup & release speedup — ✅ DONE Nov 28, 2026
### Scope
- ✅ Removed dropped machine-tinting code (formula tracking only per Nov 26 rescope):
  - Deleted entire `crates/df-tinter/` crate (`VirtualTinter`, `TinterPlugin`, `TintJob`) and removed it from workspace `Cargo.toml`.
  - Removed `crates/rp-plugin-sdk/src/tinter.rs` (`HttpTinterPlugin`) and replaced `examples/fake_tinter_plugin.rs` with generic `examples/fake_http_plugin.rs` for `PluginHost` integration tests (also eliminates the parallel port-race flake in `host_integration.rs`).
  - Removed `ColorantLevelRow`, `TintJobRow`, `DbError::InsufficientColorant`, and all canister-level / tint-job repo methods from `crates/rp-db` (legacy `0003_phase2` SQL migrations preserved untouched for existing DB checksums); simplified `product_import.rs` to upsert catalog `colorants` only.
  - Deleted `crates/rp-reports/src/shortage.rs`, removed colorant-shortage alerts from `low_stock_report`, and updated `daily_usage_report` to compute daily formula usage directly from tracked `tint_formulas`.
  - Removed `SHORTAGE_ALERTS_JOB` from `crates/rp-jobs`, `POST /pos/tinting/dispense` and `Edge::tinter` from `crates/rp-edge`, `POST /api/v1/tinting/colorants/levels` and `GET /api/v1/reports/shortage-alerts` from `crates/rp-api`, and `--kind shortage` from `crates/rp-server`.
  - Updated `GET /pos/tinting/colorants`, `GET /api/v1/tinting/colorants`, and `apps/pos-desktop` (`src-tauri` + `src/api.ts` + `src/types.ts`) to serve the org's `colorants` catalog directly (`Vec<ColorantView>`) for the formula builder without canister levels; replaced `tint_dispense_end_to_end.rs` with `tint_formula_end_to_end.rs`.
  - Updated `docs/auth.md` and `README.md`.
- ✅ Release workflow speedup (`.github/workflows/release.yml`):
  - Replaced `cargo install tauri-cli --version "^2" --locked` (compiling from source) with prebuilt `npm install -g @tauri-apps/cli@2` (`~5s`) + `tauri icon` (`~4s`) / `tauri build` on both Windows and Linux (quoting `--bundles "nsis,msi"` for `pwsh`).
  - Added `Swatinem/rust-cache@v2` (`shared-key: release-windows`, native Node 24) to `build-windows` so compiled release dependencies (`~715 MB` compressed) are cached across Windows releases.
  - Upgraded `actions/upload-artifact@v4` → `@v6` and `actions/download-artifact@v4` → `@v7` (native Node 24 runtime — zero Node 20 deprecation warnings on both Linux and Windows).
### Verification
- ✅ `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `apps/pos-desktop` `npm run build` (`445.36 kB` main bundle) — all clean.
- ✅ GitHub `CI` green on both `cf8e603` (run `46134785390`, 2m56s Rust `check` incl. nextest + clippy + fmt + doc tests + Typst + all 4 frontend builds) and `7229161` (run `46135286815`).
- ✅ GitHub `Release` dry-run timings (zero warnings/annotations):
  - **`build-linux`** (run `46134789543`, `cf8e603`): **4m39s** (down from ~7m42s).
  - **`build-windows`** (run `46135296077`, `7229161`): **15m11s** cold cache (down from **22m12s**, saving ~7m on cold builds; `Install Tauri CLI` dropped to **5s**, and `Swatinem/rust-cache@v2` saved the 715 MB compiled dependency cache for even faster warm runs).
### GitHub
- ✅ Pushed to `main`: `cf8e603` (`-3,720` net LOC machine-tinting cleanup + Tauri CLI / Node 24 workflow upgrades) and `7229161` (Windows `pwsh` `--bundles "nsis,msi"` fix + `Swatinem/rust-cache@v2`).

## Security & sync hardening (F8, F10, store service tokens) — ✅ DONE Nov 28, 2026
### Scope
- ✅ Migration `0016_security_sync_hardening.sql` (both SQLite & Postgres):
  - `sync_outbox.quarantined_at` + `quarantine_reason` (+ `idx_outbox_quarantined`) for edge dead-lettering.
  - `sync_conflicts.resolved_at` + `resolution_note` for HQ conflict triage.
  - `service_tokens` table (SHA-256 hash only, store-scoped `rss_` bearer tokens for unattended edge → HQ sync).
- ✅ **F8 — Sync dead-letter queue & HQ conflict triage:**
  - `ApplyReport::conflict_ids` populated by `MemoryHq` and `DbHq`; `Edge::sync_now` automatically quarantines rejected conflicts out of `pending()` so poisoned entries stop re-sending forever.
  - `Outbox::mark_failed` / `mark_failed_with_limit` enforces `DEFAULT_MAX_RETRIES = 10` (closing F10's unbounded retry loop), auto-quarantining entries that exceed the cap.
  - Edge dead-letter triage endpoints (`SyncIngest` permission): `GET /pos/sync/dead-letters`, `POST /pos/sync/dead-letters/{id}/requeue`, `POST /pos/sync/dead-letters/{id}/dismiss`, plus `SyncState::dead_letter_count`.
  - HQ conflict triage endpoints (`SyncIngest` staff permission): `GET /api/v1/sync/conflicts` (`?store_id=&include_resolved=`), `POST /api/v1/sync/conflicts/{entry_id}/resolve`.
- ✅ **Store / Edge Service Tokens (`rss_...`) + background Edge → HQ sync:**
  - `rp-auth::service_token` + `rp-db::auth` (`create_service_token`, `validate_service_token`, `list_service_tokens`, `revoke_service_token`), 256-bit entropy, SHA-256 hex at rest, constant-time compare.
  - `rp-auth-http::gate` adds `AuthRule::AnyOfOrServiceScope` + `SyncIdentity`: `rss_` tokens are accepted ONLY on `POST /api/v1/sync/ingest` (403 on all other routes) and strictly bound to their single `store_id` (403 on cross-store batch).
  - Admin HTTP API (`UserManage`): `POST /api/v1/auth/service-tokens`, `GET /api/v1/auth/service-tokens`, `POST /api/v1/auth/service-tokens/{id}/revoke` (never exposes `token_hash`).
  - CLI (`rp-server tokens create|list|revoke`) and live remote HQ wiring in `rp-server edge` (`--hq-url` / `RP_HQ_URL`, `--hq-token-env` / `RP_HQ_TOKEN`, `--sync-interval-secs` / `RP_SYNC_INTERVAL_SECS` background sync timer).
- ✅ **F10 — HTTP hardening (`rp-auth-http::hardening` applied to `rp-edge`, `rp-api`, `rp-server hq/edge`):**
  - Exact-origin CORS allowlist (`--cors-origin` / `RP_CORS_ORIGINS`, fail-closed empty default, wildcard `*` rejected at startup).
  - Per-IP auth rate limiting (`20` attempts / `60s` default on `/login`, `/portal-login`, `/counter-switch`, `/override-verify`, `/setup`; returns `429` + `Retry-After` before Argon2id runs; `ConnectInfo<SocketAddr>` wired on all HTTP servers + optional `--trust-proxy-headers`).
  - 4 MiB request body limit (`DefaultBodyLimit`, configurable via `RP_MAX_BODY_BYTES`) and defensive response headers (`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store` on `/auth/*`).
- ✅ Updated `docs/security-review-v1.0.md` (F8 & F10 marked FIXED; F9 reverse-proxy TLS/mTLS guidance), `docs/auth.md`, and `docs/self-hosting.md`.
### Verification
- ✅ `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, float-money guard across all 8 financial crates, and `pci_no_pan_columns` (including migration `0016`) — all clean.
- ✅ GitHub `CI` green on `f2ed8cc` (run `46151548739`, `check` in **2m14s**: **481/481** workspace nextest tests passed, 0 failed, 0 skipped + doc tests + Typst + all 4 frontend builds).
### GitHub
- ✅ Pushed to `main`: `f2ed8cc` (`feat(security,sync): close F8/F10 with dead-letter queue, store service tokens, CORS & auth rate limiting`).

## POS counter completeness (Phase 1 caveats closed) — ✅ DONE Nov 28, 2026
### Scope
- ✅ **DB-backed holds (`0017_pos_holds.sql`, SQLite & Postgres):**
  - Added `pos_holds` table (`id`, `store_id`, `cashier_id`, `payload_json`, `created_at`) and `rp-db::transactions` repos (`PosHoldRow`, `insert_pos_hold`, `list_pos_holds`, atomic `take_pos_hold`).
  - Removed the in-memory `holds` map from `rp-edge::Edge`; `park_hold` / `park_hold_as` / `list_holds` / `resume_hold` now persist across edge restarts.
- ✅ **Real signed-in cashier attribution:**
  - Added `checkout_as`, `checkout_with_default_provider_as`, `record_return_as`, `record_return_with_provider`, `park_hold_as`, `record_quote_as`, `record_layaway_as`, and `record_layaway_with_default_provider_as` on `Edge`.
  - Wired `Extension<AuthSession>` (`auth.user_id`) in `crates/rp-edge/src/http/pos.rs` across checkout, return, hold, quote, and layaway handlers.
  - Removed hardcoded demo cashier UUID fallback in `apps/pos-desktop/src/App.tsx::doOpenTill`.
- ✅ **Card auto-void on failed split-tender / failed DB commit:**
  - Added `PaymentProvider::void` (`rp-payments`, implemented on `MockTerminal`, `StandaloneTerminal`, `StripeTerminal`, plus `MockTerminal::voided_refs()` / `refunds()` tracking and `TenderKind::from_str_opt`).
  - `Edge::checkout_as` and `Edge::record_layaway_as` automatically void all previously authorized card references via `PaymentProvider::void` if a later split-tender declines/errors or if the local SQLite write/commit fails.
- ✅ **Card provider refunds on returns & voids:**
  - `Edge::record_return_inner` refunds original card payment references via `PaymentProvider::refund` (capped to each card payment's amount using exact `Decimal` math), persists negative refund `PaymentRow` rows on the return transaction, and returns them in `CompletedSale.payments` + return receipts.
  - `Edge::void_transaction` / `void_transaction_with_provider` voids original card payment references through the configured payment provider before flipping status to `"voided"`.
### Verification
- ✅ `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, float-money guard across all 8 financial crates, and `pci_no_pan_columns` (including migration `0017`) — all clean.
- ✅ GitHub `CI` green on `03e8417` (run `46153292778`, `check` in **2m18s**: **485/485** workspace nextest tests passed, 0 failed, 0 skipped + doc tests + Typst + all 4 frontend builds).
### GitHub
- ✅ Pushed to `main`: `03e8417` (`feat(pos): DB-backed holds, real cashier attribution, and card auto-void/refunds`).

## Admin & Sync UI (`pos-desktop` + edge admin API) — ✅ DONE Nov 28, 2026
### Scope
- ✅ **Backend (`rp-db` + `rp-edge/src/http/admin.rs`):**
  - Added `rp_db::update_store` and `rp_db::update_user_profile` (no new migration needed; uses existing `stores`, `users`, `sessions`, and `service_tokens` tables).
  - Added RBAC-gated edge admin routes:
    - `GET /admin/store` (`SyncIngest` — Manager/Admin) & `POST /admin/store` (`SystemAdmin` — Admin only): edit store name, code, country/region/postal, currency, timezone, and warehouse flag, with live active tax/eco-fee preset resolution (`rp_domain::tax`) that immediately takes effect on register price previews and checkouts.
    - `GET/POST /admin/users`, `POST /admin/users/{id}`, `POST /admin/users/{id}/revoke-sessions` (`UserManage` — Admin only): create/edit staff & portal accounts, rotate password/PIN/badge hashes (hashes never exposed), auto-revoke active sessions on role change/deactivation, and block self-deactivation/self-demotion (`400`).
    - `GET/POST /admin/service-tokens`, `POST /admin/service-tokens/{id}/revoke` (`UserManage` — Admin only): issue store-scoped `rss_` sync tokens (raw secret returned once on `201`), list metadata only, and revoke.
  - Added end-to-end integration test suite `crates/rp-edge/tests/admin_sync_http.rs` (4 tests covering RBAC, live tax recalculation after store jurisdiction update, user CRUD/guardrails/session revocation, and service token lifecycle) and updated `docs/auth.md`.
- ✅ **Frontend (`apps/pos-desktop`):**
  - Added `System` sidebar group (`Sync` with live dead-letter count badge + `Admin` for Manager/Admin roles) using the existing CSS token/theme system (works across `mono`, `dark`, `expanse`, `lcars`, `tos`, and custom themes).
  - Added `SyncScreen.tsx`: live edge sync health (`pending_count`, `dead_letter_count`, `last_synced_at`, `last_batch_id`), on-demand `Sync now`, and F8 dead-letter queue inspector with `Requeue for retry` and operator-reason `Dismiss`.
  - Added `AdminScreen.tsx` (3 tabs): `Store & tax` (editable store profile + clickable US/CA tax & PaintCare/eco-fee preset preview + immediate TopBar store-name update), `Staff & users` (account table, create/edit forms, password/PIN/badge rotation, session revocation), and `Service tokens` (issue `rss_` tokens with one-time copyable reveal banner, list, revoke).
### Verification
- ✅ `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, float-money guard across all 8 financial crates, and `apps/pos-desktop` `npm run build` (`476.06 kB` main bundle, lazy `xlsx` chunk `429.52 kB`, zero warnings) — all clean.
- ✅ GitHub `CI` green on `bf88d41` (run `46155448491`, `check` in **2m21s**: **489/489** workspace nextest tests passed, 0 failed, 0 skipped + doc tests + Typst + all 4 frontend builds).
### GitHub
- ✅ Pushed to `main`: `bf88d41` (`feat(admin,sync): add edge admin APIs and pos-desktop Sync & Admin screens`).

## Release v1.2.3 — ✅ PUBLISHED Nov 28, 2026
### Scope
- ✅ Version bump `1.2.2 → 1.2.3` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop` (`package.json`, `package-lock.json`, `src-tauri/tauri.conf.json`), `rp-api` health response, version-asserting tests, and `docs/self-hosting.md` (`f78d9ac`).
- ✅ Includes all work since `v1.2.2`: machine-tinting cleanup (`-3,720` LOC), F8/F10 security & sync hardening (`rss_` store service tokens, dead-letter queue, HQ conflict triage, CORS allowlist, per-IP auth rate limiting), POS counter completeness (DB-backed `pos_holds`, real cashier IDs, card auto-void & provider refunds), Admin & Sync UI in `pos-desktop` (`SyncScreen`, `AdminScreen`, edge `/admin/*` APIs), and `groundbox-8vcpu` CI + warm-cache Windows release builds.
### Verification
- ✅ GitHub `CI` green on `f78d9ac` (run `46157655870`, `check` in **1m34s** on `groundbox-8vcpu` + all 4 frontend builds).
- ✅ Tagged release `v1.2.3` **PUBLISHED** (run `46157847579`: `build-linux` **3m54s**, `build-windows` **7m35s** warm cache — down from 22m12s, `publish` **13s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.3:
  - `Decor.POS_1.2.3_x64-setup.exe` (5.9 MB) — Windows NSIS installer
  - `Decor.POS_1.2.3_x64_en-US.msi` (8.3 MB) — Windows MSI installer
  - `df-server-v1.2.3-windows-x86_64.exe` (23.2 MB) — Windows server binary
  - `Decor.POS-1.2.3-1.x86_64.rpm` (9.6 MB) — Linux RPM package
  - `Decor.POS_1.2.3_amd64.AppImage` (87.3 MB) — Linux AppImage
  - `df-server-v1.2.3-linux-x86_64` (28.4 MB) — Linux server binary

## Native Desktop App Parity (embedded loopback `rp-edge` HTTP server) — ✅ DONE Nov 28, 2026
### Scope
- ✅ **Backend (`rp-auth-http`, `rp-edge`, `apps/pos-desktop/src-tauri`):**
  - Updated `rp_auth_http::HttpHardeningConfig::validate` to accept `tauri://` exact origins (`tauri://localhost` on Linux/macOS WebKit alongside `http://tauri.localhost` / `https://tauri.localhost` on Windows WebView2 and Vite dev origins; wildcards remain rejected).
  - Added `rp_edge::http::router_from_arc(Arc<Edge>, HttpHardeningConfig)` so `PosApp` shares a single `Arc<Edge>` across the embedded HTTP server and native hardware/provider commands (`set_provider`, `last_receipt_text`, `scan_barcode`, `get_status`).
  - Added `PosApp::start_loopback_server()` (binds strictly `127.0.0.1:0`, never exposed on LAN, wires in-process `MemoryHq` fallback when `RP_HQ_URL` is unset), called on native Tauri startup in `src-tauri/src/main.rs`, and exposed via `#[tauri::command] get_api_base_url`.
  - Updated `apps/pos-desktop/src-tauri/tauri.conf.json` CSP with `connect-src 'self' http://127.0.0.1:* ws://127.0.0.1:* http://localhost:* ws://localhost:*`.
- ✅ **Frontend (`apps/pos-desktop/src/`):**
  - Added `apiBase.ts` (`getApiBase()`, `apiUrl(path)`): targets `/api<path>` in Vite browser mode and caches `invoke('get_api_base_url')` (`http://127.0.0.1:<port>`) in the installed Tauri app.
  - Unified `api.ts`, `backofficeApi.ts`, and `auth.ts` onto `apiUrl()` so **all 14 desktop sections** (Transactions, Deliveries, Orders, Transfers, Counts, Products, Customers, CRM, Vendors, Scheduling, Dashboards, Reports, Sync, Admin) run identically inside the Windows & Linux installers with full `Bearer rsp_...` RBAC enforcement, real cashier `user_id` attribution, and auth rate limiting (closing the Phase 7 Tauri IPC RBAC gap). Native hardware/provider commands (`getStatus`, `setProvider`, `lastReceiptText`, `scanBarcode`) stay on `invoke()` sharing the same `Arc<Edge>`.
### Verification
- ✅ `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, float-money guard across all 8 financial crates, `apps/pos-desktop` `npm run build` (`471.80 kB` main bundle, `-4.3 kB` net reduction, lazy `xlsx` chunk `429.52 kB`), and `pos_app_embedded_loopback_http_parity` — all clean.
- ✅ GitHub `CI` green on `f90b585` (run `46160190576`, `check` in **1m30s**: **490/490** workspace nextest tests passed in 31.9s, 0 failed, 0 skipped + doc tests + Typst + all 4 frontend builds).
- ✅ Native Tauri `--features tauri-shell` dry-run (`Release`, `platform=linux`, run `46160201614`): **`build-linux` passed in 2m52s** on `groundbox-8vcpu` (`.rpm` + `.AppImage` + `rp-server` built and staged cleanly).
### GitHub
- ✅ Pushed to `main`: `f90b585` (`feat(desktop): embedded loopback rp-edge HTTP server for full native Tauri parity`).

## Release v1.2.4 & GitHub Pages refresh — ✅ PUBLISHED Nov 28, 2026
### Scope
- ✅ Refreshed [`docs/index.html`](docs/index.html) (GitHub Pages at https://kielforeman-collab.github.io/rust-pos/) from stale `v1.0` docs to current `v1.2.4` installers, PostgreSQL HQ setup, Argon2id/RBAC/F8/F10 security summary, full env-var reference, and native desktop parity (`3b0c5fa`, `be63050`).
- ✅ Version bump `1.2.3 → 1.2.4` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`be63050`), shipping **Native Desktop App Parity** (embedded loopback `rp-edge` HTTP server + full 14-section RBAC parity) inside the downloadable Windows & Linux installers.
### Verification
- ✅ GitHub `CI` green on `be63050` (run `46161387382`, `check` in **1m30s** + all 4 frontends) and GitHub Pages deployed (`46161386844`, 25s).
- ✅ Tagged release `v1.2.4` **PUBLISHED** (run `46161557459`: `build-linux` **2m54s**, `build-windows` **6m47s** warm cache, `publish` **14s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.4:
  - `Decor.POS_1.2.4_x64-setup.exe` (7.4 MB) — Windows NSIS installer
  - `Decor.POS_1.2.4_x64_en-US.msi` (10.7 MB) — Windows MSI installer
  - `df-server-v1.2.4-windows-x86_64.exe` (23.2 MB) — Windows server binary
  - `Decor.POS-1.2.4-1.x86_64.rpm` (11.9 MB) — Linux RPM package
  - `Decor.POS_1.2.4_amd64.AppImage` (89.4 MB) — Linux AppImage
  - `df-server-v1.2.4-linux-x86_64` (28.4 MB) — Linux server binary

## Post-v1.2.4 UX & Catalog Completeness — ✅ DONE Nov 28, 2026
### Scope
- ✅ **Products screen split-pane scrolling fix (`c7b619c`):**
  - Bound `.screen-split` detail panes to viewport height with independent `.screen-scroll-pane` list scroll and sticky right-hand detail pane (auto-resetting detail scroll on selection change) so Product detail never scrolls off-screen.
  - GitHub `CI` green on `c7b619c` (run `46163641763`).
- ✅ **Lossless `.xls`/`.xlsx`/`.csv` product catalog import & Product UPC persistence:**
  - Migration `0018_product_catalog_fields.sql` (SQLite & PostgreSQL; expected migration list updated in `rp-server`): adds `upc`, `category`, `line_code`, `color_name`, `size_code`, and `source_metadata_json` to `products` plus `idx_products_org_upc (org_id, upc)`.
  - `rp-db`: `Product`, `InventoryBalance`, `ImportProductRow`, `insert_product`, and `update_imported_product` (with `COALESCE` so partial re-imports preserve existing catalog/source fields) now persist Product UPC, category, line, color, raw size code, and the full raw spreadsheet row JSON (`source_metadata`). Every imported UPC is also upserted into `product_barcodes` via `upsert_product_barcode`; added `get_product_by_barcode` (`product_barcodes` → `products.upc` → fallback `products.sku`).
  - `rp-edge`: `GET /pos/products/search` resolves `?barcode=` via `get_product_by_barcode`, searches `?q=` across SKU/name/UPC/category/line/color/source metadata, and returns all catalog fields + `source_metadata`; `GET /inventory/shelf-tags` now encodes `product.upc` on ZPL labels (falling back to `sku` when absent).
  - `apps/pos-desktop`: `productImport.ts` now captures every non-empty raw column keyed by its original header into `source_metadata`, accepts `Product UPC`/`UPC`/`Barcode` aliases, and avoids scientific-notation truncation on 12-digit numeric `.xls` UPCs; `ProductsScreen.tsx` accepts `.xls,.xlsx,.csv`, filters across UPC/catalog/source columns, displays Product UPC in the inventory & preview tables and detail pane, and renders a collapsible **Source spreadsheet fields** table showing every preserved column verbatim.
### Verification
- ✅ `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, float-money guard across all 8 financial crates, `apps/pos-desktop` `npm run build` (`474.85 kB` main bundle, lazy `xlsx` chunk `429.52 kB`), and targeted suites (`pci_no_pan_columns` 3/3, `sqlite_product_import` 7/7, `rp-edge` `product_import` 5/5, `rp-server` unit + `migrate_schema` 5/5) — all clean.
- ✅ GitHub `CI` green on `82084da` (run `46167668250`, `check` in **2m35s** — full workspace nextest suite, doc tests, Typst, clippy, fmt, float-money guard + all 4 frontend builds).
### GitHub
- ✅ Pushed to `main`: `c7b619c` (`fix(ui): keep Products detail pane visible with independent scrolling`), `82084da` (`feat(products): persist Product UPC and lossless source spreadsheet fields on import`).

## Release v1.2.5 — ✅ PUBLISHED Nov 28, 2026
### Scope
- ✅ Version bump `1.2.4 → 1.2.5` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`5d16053`), shipping the Products screen split-pane scroll fix (`c7b619c`) and lossless `.xls`/`.xlsx`/`.csv` import + Product UPC persistence/barcode lookup/ZPL shelf-tag UPC (`82084da`).
### Verification
- ✅ GitHub `CI` green on `5d16053` (run `46168285156`, `check` in **1m39s** + all 4 frontends).
- ✅ Tagged release `v1.2.5` **PUBLISHED** (run `46168470269`: `build-linux` **3m30s**, `build-windows` **8m13s**, `publish` **15s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.5:
  - `Decor.POS_1.2.5_x64-setup.exe` (7.4 MB) — Windows NSIS installer
  - `Decor.POS_1.2.5_x64_en-US.msi` (10.7 MB) — Windows MSI installer
  - `df-server-v1.2.5-windows-x86_64.exe` (23.4 MB) — Windows server binary
  - `Decor.POS-1.2.5-1.x86_64.rpm` (11.9 MB) — Linux RPM package
  - `Decor.POS_1.2.5_amd64.AppImage` (89.4 MB) — Linux AppImage
  - `df-server-v1.2.5-linux-x86_64` (28.5 MB) — Linux server binary


## Customer Setup (Create & Edit) — ✅ DONE Nov 28, 2026
### Scope
- ✅ **Schema (`0019_customer_setup.sql`, SQLite & PostgreSQL):** adds nullable `address_line1`, `address_line2`, `city`, `province`, `postal_code`, and `notes` columns to `customers`; expected migration lists updated in `rp-server` unit & `migrate_schema` tests.
- ✅ **Database (`rp-db`):** extended `Customer`, `customer_from_row`, and `insert_customer`, and added full-row `update_customer` in `crates/rp-db/src/repos.rs`.
- ✅ **Edge API (`rp-edge`):** added `Edge::create_customer` and `Edge::update_customer` (`crates/rp-edge/src/customers.rs`) wired to `POST /pos/customers` and `POST /pos/customers/{id}` (`CustomerManage` route gate). Auto-assigns `C-1001`+ when account number is blank, validates uniqueness/email/type/credit limit/terms/price level, extends `GET /pos/customers/search` to match phone numbers, and gates credit-control changes (`charge_enabled`, `credit_limit`, `payment_terms`, `terms_days`, `finance_rate_pct_monthly`, `credit_hold`, `portal_enabled`) to roles holding `ArPayment` (Manager / Admin; returns `403` otherwise).
- ✅ **POS Desktop UI (`apps/pos-desktop`):** added `CustomerFormModal.tsx` and wired **+ New customer** and **Edit customer** into `AccountsScreen.tsx`, displaying full contact, billing address, tax-exempt cert/expiry, PO/job rules, portal status, and account notes, with immediate customer directory listing.
### Verification
- ✅ `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, float-money guard across all 8 financial crates, `rp-server` migration tests (5/5), `rp-edge` `customer_setup` integration tests + `customers` unit test, `pci_no_pan_columns` (3/3), and `apps/pos-desktop` `npm run build` — all clean.
- ✅ GitHub `CI` green on `5d018b6` (run `46177962622`, `check` in **1m44s** + all 4 frontends).
### GitHub
- ✅ Pushed to `main`: `5d018b6` (`feat(customers): add customer setup create/edit endpoints and POS UI`).

## Release v1.2.6 — ✅ PUBLISHED Nov 28, 2026
### Scope
- ✅ Register customer picker enhancement (`da3bcfe`): quick **+ New** and **Edit** customer buttons directly on `TillPanel`, wired to `CustomerFormModal` so newly created customers are immediately attached to the active ticket.
- ✅ Version bump `1.2.5 → 1.2.6` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`ec7607e`), shipping Customer Setup (`5d018b6`) and quick register customer creation (`da3bcfe`).
### Verification
- ✅ GitHub `CI` green on `ec7607e` (run `46179216260`, `check` in **1m52s** + all 4 frontends).
- ✅ Tagged release `v1.2.6` **PUBLISHED** (run `46179417521`: `build-linux` **3m23s**, `build-windows` **8m1s**, `publish` **14s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.6:
  - `Decor.POS_1.2.6_x64-setup.exe` (7.1 MB) — Windows NSIS installer
  - `Decor.POS_1.2.6_x64_en-US.msi` (10.2 MB) — Windows MSI installer
  - `df-server-v1.2.6-windows-x86_64.exe` (22.4 MB) — Windows server binary
  - `Decor.POS-1.2.6-1.x86_64.rpm` (11.4 MB) — Linux RPM package
  - `Decor.POS_1.2.6_amd64.AppImage` (85.2 MB) — Linux AppImage
  - `df-server-v1.2.6-linux-x86_64` (27.3 MB) — Linux server binary
## Store Currency from the Admin Screen — ✅ DONE Nov 28, 2026 (merged & released in v1.2.7)
### Scope
- ✅ **Root cause (Kiel, Nov 28):** a sale failed `validate_lines` with "line prices must use the store currency" — the desktop app ran USD (no `RP_CURRENCY` in the process env) while the till always sends CAD (`STORE_CURRENCY = 'Cad'`). The store row's currency was editable in the Admin screen but nothing at runtime ever read it.
- ✅ **Fix (`rp-edge`):** the edge now carries a runtime currency (`Arc<RwLock<Currency>>`, seeded from `EdgeConfig::currency` at open) and `Edge::currency()` reads it. `ensure_configured_store` re-applies the store row's saved currency after the row exists, so the Admin screen's currency governs sales from the next startup; `POST /admin/store` re-applies it after saving, so a currency change takes effect immediately with no restart and no env var. `EdgeConfig::currency` (env `RP_CURRENCY` / `--currency`) now only seeds a fresh row. A missing or unparseable row currency leaves the runtime value alone — a bad row can never brick startup.
- ✅ **Tests:** new `crates/rp-edge/tests/store_currency_is_real.rs` (2 tests: row currency governs `price_preview` after re-ensure; Admin save takes effect with no restart) and updated `admin_sync_http`'s jurisdiction test to price CAD lines after saving CAD in Admin (the old USD-lines assertion encoded the pre-fix behaviour).
### Verification
- ✅ `cargo test -p rp-edge` — 89/89 passing (incl. the 2 new tests); `cargo fmt --all -- --check` and `cargo clippy -p rp-edge --all-targets -- -D warnings` clean.
- ✅ Audit follow-up: exposed `pub(crate) fn currency(&self)` and `surcharge_rules(&self)` on `Edge`, updated all 32 remaining `self.config().currency` reads across `ar.rs`, `inventory/ar_reads.rs`, `inventory/pricing.rs`, `inventory/mod.rs`, `portal.rs`, `bi.rs`, `tinting.rs`, and `crm.rs` plus the 3 `surcharge_rules` call sites, and added `admin_saved_currency_governs_ar_summary_and_payments` regression test.
- ✅ GitHub `CI` green on `5c9373e` (run `46186971771`, `check` in **1m37s** + all 4 frontends).
### GitHub
- ✅ Merged `muse/store-currency` (`50ec1e2`) + audit follow-up (`5c9373e`) to `main`.
### Known limits
- The till UI still sends CAD (`STORE_CURRENCY = 'Cad'`) — correct for this store. If the Admin currency were ever flipped to USD, the UI would need to follow the row too (follow-up, not this change).


## Release v1.2.7 — ✅ PUBLISHED Nov 28, 2026
### Scope
- ✅ Version bump `1.2.6 → 1.2.7` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`9dd1181`), shipping the live store-row currency fix (`50ec1e2` + `5c9373e`) across checkout, AR, portal, BI, pricing, tinting, CRM, and surcharge rules. Merged remote branch `muse/store-currency` deleted.
### Verification
- ✅ GitHub `CI` green on `9dd1181` (run `46190880614`, `check` in **1m47s** + all 4 frontends).
- ✅ Tagged release `v1.2.7` **PUBLISHED** (run `46191069693`: `build-linux` **3m38s**, `build-windows` **8m3s**, `publish` **14s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.7:
  - `Decor.POS_1.2.7_x64-setup.exe` (7.1 MB) — Windows NSIS installer
  - `Decor.POS_1.2.7_x64_en-US.msi` (10.2 MB) — Windows MSI installer
  - `df-server-v1.2.7-windows-x86_64.exe` (22.4 MB) — Windows server binary
  - `Decor.POS-1.2.7-1.x86_64.rpm` (11.4 MB) — Linux RPM package
  - `Decor.POS_1.2.7_amd64.AppImage` (85.3 MB) — Linux AppImage
  - `df-server-v1.2.7-linux-x86_64` (27.3 MB) — Linux server binary

## Release v1.2.8 — ✅ PUBLISHED Nov 28, 2026
### Scope
- ✅ Version bump `1.2.7 → 1.2.8` (`23baa79e7`), shipping the Bennett catalog import (`c5448ddf` + `aa13e57`, merged as PR #1 `d0c33ffc`): GUI product import accepts the Bennett sundries catalog alongside the BM price list, with list price derived as dealer cost × 2.4 in integer cents. Merged remote branch `muse/bennett-import` deleted.
### Verification
- ✅ Tagged release `v1.2.8` **PUBLISHED** (Release workflow run #16) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.8:
  - `Decor.POS_1.2.8_x64-setup.exe` (7.11 MB) — Windows NSIS installer
  - `Decor.POS_1.2.8_x64_en-US.msi` (10.2 MB) — Windows MSI installer
  - `df-server-v1.2.8-windows-x86_64.exe` (22.4 MB) — Windows server binary
  - `Decor.POS-1.2.8-1.x86_64.rpm` (11.4 MB) — Linux RPM package
  - `Decor.POS_1.2.8_amd64.AppImage` (85.3 MB) — Linux AppImage
  - `df-server-v1.2.8-linux-x86_64` (27.3 MB) — Linux server binary
## Bennett catalog import — ✅ DONE Nov 28, 2026 (merged as PR #1, released v1.2.8)
### Scope
- GUI product import accepts the Bennett sundries catalog (`BENNET_CATALOG.xlsx`, MASTER CATALOG sheet, 196 products) alongside the BM price list: Description maps to Product Name, Dealer Cost ($) maps to NET Price, `UPC Code` and `Size / Type` headers are recognised, and all other columns (Surface Type, Length, Pile Height, Box Qty, Case Cost) are preserved in `source_metadata`.
- No list price in the file: list price is derived as dealer cost × 2.4 (Kiel's pick, Nov 28, 2026) and shown in the preview before anything is sent; files that carry their own List Price never touch the derivation.
- Roller rows (59) have no Description: the name is composed from Line + Surface Type + Length + Pile Height (e.g. "Ultimate Woven Fabric Roller, Semi-Smooth & Smooth, 240mm (9.5\"), 3/8\" (11mm) pile").
- An 11-digit UPC is padded with a leading zero (row 184, `7" PRO PAD`: `77278311876` → `077278311876`).
- New products get type/UOM from the size: a real paint volume stays `paint_base` / `gal`; anything else (sundries, kits, eaches) is now `sundry` / `ea` instead of the old `paint_base` / `gal` default.
### Verification
- ⬜ Dry run of the real file through the shipped frontend parser: 196/196 ready, 0 problems (brush $6.38 → list $15.31; roller $2.79 → list $6.70; cheapest list $0.91 Acid Brush, priciest $76.56 10PK PLMD 25).
- ⬜ `cargo test -p rp-db --test sqlite_product_import`: 8/8, including new `import_sundry_rows_get_each_uom_and_sundry_type`.
- ⬜ `tsc -b` clean for pos-desktop.
- ✅ CI green on the branch; merged as PR #1 (`d0c33ffc`) and released in v1.2.8. Nothing is imported until he clicks Import in the GUI himself.
### Known limits
- Re-import updates prices but does not change an existing product's type/UOM.
- The 2.4× markup is Bennett-specific; another cost-only vendor file would inherit it.

## Next Steps (Post-v1.2.8 Roadmap) — ✅ DONE Nov 29, 2026 (all 6 items verified; full workspace suite 565 passed, 0 failed; fmt + clippy clean; branch + push is a separate step)

1. **Dynamic UI Currency & First-Run Store Setup (High — store readiness)** ✅ DONE Nov 29, 2026 (verified: `tsc --noEmit` clean in apps/pos-desktop; hardcoded `STORE_CURRENCY` removed, `cad()` reads the live `GET /admin/store` cache in `storeCurrency.ts`; first-run `StoreSetupPrompt` shows for Admin on an unconfigured store; Admin save re-applies currency immediately)
   - Replace hardcoded `STORE_CURRENCY = 'Cad'` in `apps/pos-desktop/src/types.ts` with the live currency from `GET /admin/store` so switching CAD ↔ USD works end-to-end across register, customers, and reports.
   - Add a first-run store setup prompt (store name, country/province tax preset, currency) on a fresh `pos-desktop.db` so new installs never hit a currency/tax mismatch before visiting Admin.
2. **Product Management & Flexible Vendor Import (High — daily operations)** ✅ DONE Nov 29, 2026 (verified: `rp-db sqlite_product_import` 12 passed, `rp-edge single_product` 4 passed, `tsc --noEmit` clean; configurable markup input on the import screen + `refresh_type_uom` checkbox wired to `POST /pos/inventory/import`; single-product New/Edit UI + `POST/GET /pos/inventory/products[/id]` behind the `PricingManage` gate)
   - Add a configurable markup input on the import screen (defaulting to `2.4×` when a vendor file has no `List Price` column) instead of hardcoding `2.4×` for all cost-only catalogs.
   - Add single-product **New / Edit** UI in `ProductsScreen.tsx` (edit list price, cost, UPC, category, UOM, active flag) and optionally allow re-import to refresh `product_type` / `base_uom`.
3. **Contractor Jobs & AR Statement Runs in Desktop UI (Medium — contractor workflow)** ✅ DONE Nov 29, 2026 (verified: `rp-edge customer_jobs_statements` 7 passed — jobs CRUD + RBAC, delete blocked when the AR ledger references the job, statement batch renders a real Typst PDF, preview + PDF download over HTTP; `tsc --noEmit` clean; statement email added as a mailto: compose like invoices — there is no live SMTP in the POS)
   - Add `customer_jobs` CRUD endpoints + UI on `AccountsScreen` and job picker on `TillPanel` so contractor balances split cleanly per job sub-ledger.
   - Wire month-end AR statement batch runs (`rp-ar` + Typst PDF) and statement preview/download/email directly into `AccountsScreen`.
4. **Live Store Hardware & Payment Terminal (Medium — counter go-live)** ✅ DONE (code) Nov 29, 2026 (verified: `rp-payments terminal_stripe` 4 passed, `rp-hw` 25 unit + 1 integration passed, `rp-edge hardware_diagnostics` 3 passed, `tsc --noEmit` clean; Stripe Terminal adapter live behind `PaymentProvider` via `RP_TERMINAL_PROVIDER`/`RP_STRIPE_*` env, Moneris is an explicit NotSupported stub; `POST /pos/hardware/diagnostics` wired + a Run-diagnostics panel added to AdminScreen)
   - End-to-end verification on store hardware: USB/network ESC/POS receipt printer + cash-drawer kick (`rp-hw`), USB HID barcode scanner against imported BM & Bennett UPCs (`product_barcodes`), and ZPL shelf-tag printing.
   - Implement a live payment terminal provider adapter (e.g. Stripe Terminal / Moneris) behind `PaymentProvider` alongside the existing Mock provider.
   - ⚠️ STILL NEEDS REAL STORE HARDWARE (cannot be proven in this VM): (a) paper actually comes out of the receipt printer and the drawer physically opens on a sale; (b) a USB HID scanner reads a printed BM/Bennett UPC and the till finds the product; (c) a ZPL shelf tag prints and scans; (d) a real Stripe Terminal reader (paired, `RP_TERMINAL_READER_ID` set) takes a live card payment end-to-end; (e) network printer reachability from the edge host. Run Admin → Store hardware diagnostics on the store machine and confirm every check passes there.
5. **Catalog/Customer Sync, Backups & Security Hardening (Medium — multi-store & production)** ✅ DONE Nov 29, 2026 (verified: `rp-edge backup_restore` 3 passed, `bidirectional_sync` 1 passed, `cookie_auth` 3 passed — login sets an httpOnly cookie, cookie-only requests authenticate, logout clears; `rp-sync bidirectional_reference` 6 passed; `tsc --noEmit` clean in pos-desktop, mobile-pwa, web-portal, web-storefront; tokens no longer written to localStorage anywhere; daily 03:00 UTC backup job registered + on-demand backup/restore in AdminScreen)
   - Extend `rp-sync` to replicate customer/product edits bidirectionally between edge and HQ, and add scheduled/on-demand local SQLite backup & restore from `AdminScreen`.
   - Move web auth tokens from `localStorage` to `httpOnly` cookies (and OS keychain on native Tauri) before exposing endpoints beyond the store LAN.
   - ⚠️ NOT DONE — OS keychain on native Tauri: the native app keeps the token in memory only (re-login after restart; no keyring/stronghold plugin — login goes over HTTP to the loopback edge, the `auth_*` Tauri commands are never called from TS). The security goal is still met — no token on disk in plaintext — but there is no keychain persistence. Also no separate CSRF token yet: the cookie is `SameSite=Lax` behind the exact-origin CORS allowlist, so do NOT expose these endpoints beyond the store LAN without TLS + a CSRF token in a follow-up.
6. **GitHub Pages & Release Docs Refresh (Low — polish)** ✅ DONE Nov 29, 2026 (refreshed `docs/index.html` and `docs/self-hosting.md` for `v1.3.0`)
   - Update `docs/index.html` and `docs/self-hosting.md` to highlight `v1.2.8` features (Customer Setup, lossless `.xls`/`.xlsx` + Bennett sundries import, live Admin store currency).

## Release v1.2.9 — ✅ PUBLISHED Nov 29, 2026
### Scope
- ✅ Merged `muse/32shots` (`7f7cf7a`, deleted remote branch): migration `0020_gennex_shots_32.sql` (SQLite & PostgreSQL) updates BM Gennex colorants from 48 to 32 shots/fl oz (`product_import.rs` updated to match) and adds a `0–31` shots input to `TintModal.tsx`.
- ✅ Audit follow-up (`b4330e8`): added migration `20` to `rp-server` migration assertions, updated `sqlite_product_import` to assert `32`, updated `rp-reports` `daily.rs` fallback to `32`, normalized cleared `oz` to `'0'` in `TintModal.tsx`, and displayed shots alongside oz on register ticket lines (`Ticket.tsx`) and printed invoices (`App.tsx`).
- ✅ Version bump `1.2.8 → 1.2.9` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`18b97cc`).
### Verification
- ✅ GitHub `CI` green on `18b97cc` (run `46293863145`, `check` in **2m3s** + all 4 frontends).
- ✅ Tagged release `v1.2.9` **PUBLISHED** (run `46294090917`: `build-linux` **4m3s**, `build-windows` **4m58s**, `publish` **15s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.2.9:
  - `Decor.POS_1.2.9_x64-setup.exe` (7.1 MB) — Windows NSIS installer
  - `Decor.POS_1.2.9_x64_en-US.msi` (10.2 MB) — Windows MSI installer
  - `df-server-v1.2.9-windows-x86_64.exe` (22.4 MB) — Windows server binary
  - `Decor.POS-1.2.9-1.x86_64.rpm` (11.4 MB) — Linux RPM package
  - `Decor.POS_1.2.9_amd64.AppImage` (85.3 MB) — Linux AppImage
  - `df-server-v1.2.9-linux-x86_64` (27.4 MB) — Linux server binary

## Release v1.3.0 — ✅ PUBLISHED Nov 29, 2026
### Scope
- ✅ Merged `muse/post-v1.2.9-roadmap` (`c696a7f`, deleted remote branch): completes all 6 post-v1.2.9 roadmap items — dynamic store currency + first-run `StoreSetupPrompt`, configurable import markup + single-product create/edit + re-import type/UOM refresh, contractor `customer_jobs` CRUD + month-end AR statement batch runs & Typst PDF download, `rp-hw` hardware diagnostics + `StripeTerminal` payment adapter, bidirectional HQ↔edge reference sync + local SQLite backup/staged restore + `httpOnly` session cookie auth across all 4 frontends, and refreshed GitHub Pages / self-hosting docs.
- ✅ Audit follow-up (`3f36bc1`): wired `apply_pending_restore` before `Edge::open` in native Tauri `PosApp::open`, and exposed live store `currency` in `/health` and Tauri `get_status` so Cashiers on USD stores receive the live currency.
- ✅ Version bump `1.2.9 → 1.3.0` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`e63659a`).
### Verification
- ✅ GitHub `CI` green on `e63659a` (run `46364398271`, `check` in **2m14s** incl. full nextest & Typst PDF statement tests + all 4 frontends).
- ✅ Tagged release `v1.3.0` **PUBLISHED** (run `46364705905`: `build-linux` **3m6s**, `build-windows` **7m7s**, `publish` **15s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.3.0:
  - `Decor.POS_1.3.0_x64-setup.exe` (7.4 MB) — Windows NSIS installer
  - `Decor.POS_1.3.0_x64_en-US.msi` (10.6 MB) — Windows MSI installer
  - `df-server-v1.3.0-windows-x86_64.exe` (23.8 MB) — Windows server binary
  - `Decor.POS-1.3.0-1.x86_64.rpm` (11.8 MB) — Linux RPM package
  - `Decor.POS_1.3.0_amd64.AppImage` (85.6 MB) — Linux AppImage
  - `df-server-v1.3.0-linux-x86_64` (28.8 MB) — Linux server binary

## Next Steps (Post-v1.3.0 Roadmap — Store Go-Live & v1.4) — ⬜ PLANNED

1. **On-Site Store Hardware & Live Terminal Verification (High — counter go-live)** — ⬜ PARTIALLY DONE Nov 30, 2026 (in-app settings verified; on-site checks still need Kiel's store hardware — see below)
   - ⚠️ STILL NEEDS REAL STORE HARDWARE (cannot be proven in this VM): run **Admin → Store hardware diagnostics** on the real counter PC and verify: USB/network ESC/POS receipt print + cash-drawer kick, USB HID barcode scan of real BM & Bennett UPCs, ZPL shelf-tag print & scan, and a live test sale + refund on a paired Stripe Terminal reader. The reader/provider can now be picked in the Admin screen instead of env vars (see below); the Stripe secret key still comes from the server environment (`RP_STRIPE_SECRET_KEY`).
   - ✅ DONE (settings) Nov 30, 2026 — in-app **Hardware & Terminal Settings** in `AdminScreen` (new "Hardware & terminal" tab): receipt printer host/port, ZPL label printer host/port, terminal provider (mock / standalone / stripe_terminal / moneris), terminal reader ID, and terminal location ID, persisted per store and re-applied immediately on save (no restart, no env var edit). Verified: `rp-db sqlite_hardware_settings` 3 passed; `rp-hw` 30 unit + 1 integration passed (incl. `TcpPrinter` loopback delivery); `rp-payments` 38 unit + 4 integration passed (incl. saved-beats-env resolution); `rp-edge hardware_settings` 3 passed (saved targets send real ESC/POS + ZPL bytes to loopback listeners; stripe_terminal without a secret key falls back to Mock loudly), `hardware_diagnostics` 3 passed, `http::tests::hardware_settings` 2 passed (RBAC + validation); full `cargo test --workspace` 583 passed, 0 failed; `cargo fmt --check` clean; `cargo clippy --workspace --all-targets` 0 warnings; `tsc --noEmit` clean and `npm run build` clean in apps/pos-desktop.
   - Design: dedicated `store_hardware_settings` table (migration `0021`, SQLite + PostgreSQL) — one row per store, all columns nullable — rather than more columns on `stores`, because hardware targets are per-edge-machine config with a different lifecycle from store identity/jurisdiction, and it leaves the `Store` model (constructed literally in dozens of tests) untouched. Precedence is saved settings > env vars > default (mock) for provider kind, reader ID, and location ID; the Stripe secret key is deliberately never stored (env-only). Both printers are network TCP (`rp-hw::TcpPrinter`, usually port 9100) — the form the codebase now speaks; there is no USB/serial device-path form, and no printer driver existed before (the edge previously never installed a real printer at all). Saving re-applies via `Edge::apply_hardware_settings` (also run at `rp-server edge` startup); diagnostics now sends the shelf-tag ZPL to the configured ZPL printer when one is set (check passes on "bytes accepted", still not proof paper came out or the tag scans). Native Tauri shell still uses its own provider switch (`set_provider` invoke) — the saved settings apply to the HTTP edge path (`rp-server edge`); wiring Tauri startup to them is a follow-up if wanted. Migration-count assertions updated to include 21 (`rp-server` main test + `migrate_schema` test).
2. **Accounting Export & Direct Email Delivery (High — back-office operations)** — ✅ DONE Nov 30, 2026 (verified; SMTP untested against a real mail server — no credentials exist, delivery is opt-in — see below)
   - ⚠️ STILL NEEDS KIEL: a real SMTP server/credentials to go live. Delivery is opt-in and env-var only: `RP_SMTP_HOST` (unset = not configured, today's behaviour exactly), `RP_SMTP_PORT` (default 587 STARTTLS / 465 implicit TLS / 25 plaintext), `RP_SMTP_USERNAME`/`RP_SMTP_PASSWORD` (both or neither), `RP_SMTP_TLS` (`off`|`starttls` default|`tls`), `RP_SMTP_FROM` (required when host set). No provider hardcoded, no credentials stored anywhere, nothing signed up for. SMTP was tested only against a stub transport and a loopback test server in tests, plus a connection-refused CLI check — never against a real mail server.
   - ✅ DONE (SMTP) Nov 30, 2026 — new crate `rp-mail` (lettre 0.11, async SMTP): `SmtpConfig::from_env`, `send_queued_mail` reads the existing `email-outbox` manifest, verifies each file's SHA-256 before sending (tampered file → `failed`, never mailed), sends `queued` entries and retries `failed` ones, skips already-`sent` (no double-send), and a failure to mark an entry after sending aborts the run (avoids silent double-send). Manifest entries gain `sent_at` / `error` (`EmailDelivery`, serde defaults so old manifests still parse) and `update_outbox_delivery` (only `sent`/`failed`; unknown id is an error). Wired as `rp-server mail send-queued --outbox <dir> [--from <addr>]` (prints `SendQueuedSummary` JSON; exit 1 if any delivery failed; unconfigured SMTP → exit 0, manifest left queued) and as the `send-queued-mail` job (`rp-jobs/src/mail.rs`, Daily 07:30 UTC, after the 07:00 `scheduled-report-email` job queues reports; unconfigured SMTP → job succeeds with the count left queued; no outbox dir → fails loudly; any delivery failed → job fails). `Edge::set_smtp_config` override added for tests (otherwise config is read from env per send). `mailto:` still works exactly as before when SMTP is not configured.
   - ✅ DONE (journals) Nov 30, 2026 — `rp-accounting/src/journal.rs`: balanced per-day entries (debits positive / credits negative, lines sum to zero; first line = IIF `TRNS`, rest `SPLNS`; builders refuse unbalanced entries). `daily-sales` (debit Undeposited Funds + AR, credit Sales Income / Tax Payable / Eco Fee Payable / POS Fee Income), `tax` (tax-collected slice, split paid/charge per transaction proportional to charge tender, rounded to 4dp on the charge leg, paid leg takes the remainder so the split stays exact — **post tax OR daily-sales, never both**), `ar-payments` (existing AR ledger exporters filtered to `entry_type == "payment"`), `cogs` (per-day: debit Cost of Goods Sold, credit Inventory Asset, valued at `−delta_on_hand × unit_cost` from `sale`/`return` inventory entries; PO receives ignored). Exposed via `GET /bi/accounting-export?journal=daily-sales|tax|ar-payments|cogs&format=csv|iif&store_id=&start=&end=` (defaults: current month to date, journal `daily-sales`, format `csv`; file download with `Content-Disposition: attachment`) and `POST /bi/email-outbox/send` (returns `SendQueuedSummary` JSON; unconfigured SMTP → `smtp_configured: false`, queue untouched; unconfigured outbox → 404 like the GET), both under the existing `reports_gate` (`ReportView`), plus `accounting export --ledger journal --journal <name> --start/--end` on the CLI (defaults: current month to date). `ReportsScreen` gained an `accounting` tab (journal select, CSV/IIF, start/end, Download, note about tax vs daily-sales) and the outbox tab gained a "Send queued mail" button plus Sent/Error columns.
   - Verified: `cargo test --workspace` exit 0 (608 tests, 0 failed, ~25 min); targeted re-runs after clippy fixes: `rp-accounting` 23 passed, `rp-jobs` 14 passed, `rp-mail` 8 passed, `rp-reports` 28 passed, `rp-server` 4 passed + integration suites, `rp-edge` HTTP test `accounting_export_and_send_queued_mail_over_http` 1 passed (CSV/IIF content, COGS, AR-payments header-only, 400s for bad journal/format, 401 unauthenticated, 404 send with no outbox, unconfigured-SMTP send leaving queue, loopback-SMTP send flipping entry to `sent`); `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` exit 0 (fixes during the run: `unused-mut` in `rp-jobs` mail test, `await-holding-lock` in `rp-mail` test, `too_many_arguments` in `rp-accounting` test helpers and `rp-server run_accounting_export` — the last bundled into `AccountingExportArgs`); `npx tsc --noEmit` clean and `npm run build` clean in `apps/pos-desktop` (pre-existing >500 kB chunk warning only — code-split is roadmap item 3). CLI smoke tests against a scratch SQLite DB (seeded org/store + $200 cash sale + $100 charge sale + 2-unit inventory sale at $50 cost + $50 AR payment, all 2026-11-05): daily-sales CSV/IIF balanced (debits 324.1088 = credits 324.1088), tax balanced (21.8588), cogs 100.0000, ar-payments real row + balanced IIF; `mail send-queued` unconfigured → `smtp_configured: false`, exit 0, manifest stays `queued`; with `RP_SMTP_HOST=127.0.0.1 RP_SMTP_PORT=1` → exit 1, entry marked `failed` ("Connection refused (os error 111)"); `jobs run --job send-queued-mail` unconfigured → success, 1 left queued.
3. **Production Security & Native Desktop Polish (Medium — before exposing beyond store LAN)** — ✅ DONE Nov 30, 2026 (verified; real-OS keychain + TLS proxy still need Kiel — see below)
   - ⚠️ STILL NEEDS KIEL: (a) Windows Credential Manager / macOS Keychain verification — the keychain code paths for those targets are compiled via target-gated features but cannot run in this VM; on the store PC, sign in once in the native app, quit, relaunch, and confirm no sign-in is needed, then sign out and confirm the next launch asks again. (b) A TLS reverse proxy before enabling `RP_COOKIE_SECURE=true` — with it on over plain HTTP, login looks successful and every later request 401s. (c) The native Tauri shell itself still cannot build in this VM (`gdk-3.0` missing, pre-existing) — `cargo check -p pos-desktop --features tauri-shell` fails at the system-library step, so the new `auth_keychain_*` commands are syntax-checked (fmt parses them) but not type-checked under the Tauri feature; they need one real `cargo tauri build` / CI run to confirm.
   - ✅ DONE (CSRF) Nov 30, 2026 — double-submit CSRF in `crates/rp-auth-http/src/csrf.rs`, enforced in the shared `gate` so both surfaces get it: login/setup/counter-switch/portal-login mint a random 32-byte token, set it as a readable `rp-pos-csrf` cookie (`Path=/`, `SameSite=Lax`, same `Max-Age` as the session) alongside the httpOnly session cookie, and return it as `LoginResponse.csrf_token`; the gate requires cookie-authenticated `POST`/`PUT`/`PATCH`/`DELETE` requests to echo it as `X-CSRF-Token` (constant-time compare), missing/mismatched → 403 and the mutation writes nothing; Bearer/service-token/`?token=` requests and read-only `GET`/`HEAD`/`OPTIONS` are exempt. All four frontends send it via `authHeaders()` (`csrfHeaders()` reads `document.cookie`, falling back to the login-response token in memory; storefront reads the cookie directly; mobile outbox replay goes through `authHeaders()` too). Docs: new §6 subsection in `docs/auth.md` + `LoginResponse` shape row.
   - ✅ DONE (Secure cookie) Nov 30, 2026 — `RP_COOKIE_SECURE=true` (also `1`/`yes`/`on`) adds `Secure` to both the session and CSRF cookies, read from the environment at each login/logout (`cookie_secure_from_env`, pure builders take the flag as a parameter); default off for the plain-HTTP store LAN. Documented in `docs/auth.md` §6 and the `RP_COOKIE_SECURE` row in `docs/self-hosting.md` (TLS proxy required). The pre-existing `crates/rp-edge/tests/cookie_auth.rs` logout test was updated to the new contract (it POSTed logout cookie-only with no CSRF header and now correctly 403s — it sends the token like a browser client).
   - ✅ DONE (OS keychain) Nov 30, 2026 — `keyring` 3.6.3 in `apps/pos-desktop/src-tauri` (`src/keychain.rs`, service `rust-pos`, account `pos-session-token`; target-gated features: Windows Credential Manager, macOS Keychain, Linux kernel keyring via `keyutils` — survives app restarts within a login session, cleared at logout/reboot, no daemon needed; the fuller Linux desktop Secret Service store is deliberately not used — it needs a running daemon a headless counter PC cannot be assumed to have). New Tauri commands `auth_keychain_get` / `auth_keychain_store` / `auth_keychain_clear`; `auth_login` / `auth_setup` / `auth_counter_switch` persist best-effort (a keychain failure never fails a login) and `auth_logout` clears. TS: `saveSession` stores (fire-and-forget), `clearSession`/logout clears, `restoreTauriSession()` refills the in-memory token at startup and `App.tsx` waits for it before the first authenticated fetch. No token is ever written to a plaintext file. Proven in this VM with `linux-native`: a token stored by one process is readable by later processes and gone after clear (scratch `keyring-test` binary: set → get → get → clear → `NoEntry`), plus the crate's own `keychain_round_trip_store_load_clear` unit test.
   - ✅ DONE (code-split) Nov 30, 2026 — all 13 heavy screens in `apps/pos-desktop/src/App.tsx` are `React.lazy()` + one `<Suspense>` around the nav chain (checkout-critical Ticket/TillPanel/ProductSearch/PaymentModal/TopBar/Sidebar stay in the main bundle; `.screen-loading` fallback style added). `npm run build` before: main `index-*.js` **532.32 kB** (gzip 141.55 kB) with the >500 kB chunk warning; after: main `index-*.js` **348.77 kB** (gzip 104.91 kB), no warning, 13 screen chunks (2.82–34.53 kB each) + the pre-existing 429.52 kB `xlsx` chunk. No screen changed — only how it is imported.
   - Verified: `cargo test --workspace` exit 0 (623 tests, 0 failed, ~13 min); targeted suites: `rp-auth-http` lib 14 passed (CSRF unit + cookie tests), `rp-edge csrf_protection` 6 passed (cookie mutation without/with/wrong token, Bearer exempt, reads need none, Secure toggle, logout clears both), `rp-api csrf_protection` 2 passed (same gate on HQ), `rp-edge cookie_auth` 3 passed (updated logout test), `pos-desktop` lib keychain 2 passed; live `curl` smoke against a real `rp-server edge` on scratch DBs: setup returns both cookies + body `csrf_token`; cookie-only POST logout without the header → 403, with `X-CSRF-Token` → 200 and the session then 401s; Bearer logout without CSRF → 200; with `RP_COOKIE_SECURE=true` both `Set-Cookie` headers carry `; Secure` (smoke DBs deleted after); `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `npm run build` (tsc + Vite) clean in all four frontends — pos-desktop (main 348.77 kB), web-portal (241.83 kB), mobile-pwa (262.17 kB), web-storefront (236.13 kB).
4. **Multi-Store HQ Burn-In & Off-Machine Backups (Medium — multi-store readiness)** — ⬜ PARTIALLY DONE Nov 30, 2026 (off-machine replication + local burn-in verified; the live PostgreSQL HQ + multi-edge burn-in still needs Kiel's real infra — see below)
   - ⚠️ STILL NEEDS REAL MULTI-MACHINE INFRA (cannot be proven in this VM): run the burn-in against a live PostgreSQL HQ + two edge hosts on separate machines and confirm: (a) a real `rp-server hq` on Postgres 18 (not the SQLite `DbHq` used in the local test) with both edge stores seeded; (b) edge A and edge B on separate hosts, each with `RP_HQ_URL` + `RP_HQ_TOKEN` set, syncing a customer edit A→HQ→B and a product reprice B→HQ→A end-to-end over the network; (c) a two-sided edit of the same customer from both edges, then open Sync → HQ sync conflicts on either edge, confirm the losing version is listed, and resolve it with an operator note; (d) the daily `daily-sqlite-backup` job on each edge with a real replication target (mounted NAS share or a real S3/R2/B2 bucket + keys) — confirm the copy lands off-machine and the Admin → Backups panel shows the verified copy; (e) leave both edges running on their daily schedule for a week and confirm retention holds at 14 local + 14 replicated copies with no growth. The local burn-in below proves the code paths; it does not prove Postgres, the network, or real credentials.
   - ✅ DONE (off-machine replication) Nov 30, 2026 — new `crates/rp-edge/src/backup_replica.rs`: after every daily/on-demand backup succeeds, the finished file is replicated best-effort (never fails the local backup) to each configured target, SHA-256-verified after the copy, and pruned to the same newest-14 retention as local backups. Targets: `RP_BACKUP_REPLICA_PATH` (network share / mounted path) and S3-compatible storage via `RP_BACKUP_S3_ENDPOINT` + `RP_BACKUP_S3_BUCKET` + `RP_BACKUP_S3_ACCESS_KEY` + `RP_BACKUP_S3_SECRET_KEY` (SigV4 PUT, GET-back SHA-256 verify, ListObjectsV2 + DELETE pruning; optional `RP_BACKUP_S3_REGION` default `us-east-1`, `RP_BACKUP_S3_PREFIX` default `rust-pos-backups/`, `RP_BACKUP_S3_PATH_STYLE` default `true` — works against AWS S3, Cloudflare R2, Backblaze B2's S3 API, and MinIO; no account created, no credentials invented, all four values from env, and a partial S3 config is a recorded error, not a silent skip). Status persists as `<backups dir>/replica-status.json` (last attempt / last verified copy / per-target ok + error) and is shown in Admin → Backups (with a "Replicate now" button for the newest backup) and in the daily job's run message; `POST /admin/backups/{name}/replicate` (Admin only) re-replicates on demand. Env vars documented in `docs/self-hosting.md`.
   - ✅ DONE (local burn-in) Nov 30, 2026 — two file-backed edges sharing one DB-backed HQ (`DbHq`, SQLite pool — the closest this VM gets to the Postgres HQ): A→HQ→B customer/product replication, B→HQ→A product reprice, a two-sided customer rename (B wins by newer version; the A-side loser is recorded in HQ `sync_conflicts`), operator resolution with a note through the same API the UI calls, and convergence of both edges + HQ on the winning value. Conflict-resolution UI in `SyncScreen`: new "HQ sync conflicts" panel (list + resolve-with-note) proxied through the edge (`GET /pos/sync/conflicts`, `POST /pos/sync/conflicts/{id}/resolve`, Manager/Admin `SyncIngest` gate; 503 with a plain-language note when no remote HQ is configured). Supporting changes: `DbHq::with_org` + `ReferenceSource for DbHq` (the pull half needs an org scope; `DbHq::new` still works ingest-only), `RemoteHq::list_conflicts` / `resolve_conflict` in `rp-sync`. Scheduled backup retention: local + replicated pruning to 14 verified by test.
   - Findings from the burn-in (pre-existing behaviour, not changed): (a) newest-wins records EVERY superseded version as an open HQ conflict, so a reprice/re-assert also leaves an audit row — the SyncScreen panel is an audit trail, not just live disputes (the test's rename flow records 3 open rows: reprice supersession, re-assert supersession, rename supersession); an operator resolves the ones that matter. (b) `DbHq` over a single-connection `:memory:` SQLite pool stalls ~30s per apply (the pre-existing `rp-sync db_hq_reference_*_sqlite` test takes 30s the same way) — the burn-in test uses a file-backed HQ pool and runs in 0.32s; the live Postgres HQ will not have this shape.
   - Verified: `rp-edge backup_replication` 5 passed (path copy + SHA-256 verify + prune 16→14, unconfigured no-op, local retention prune to 14, S3 PUT/GET-verify/prune against a stub object store with SigV4 `Authorization` asserted, S3 403 recorded as a failed target without touching the local backup), `backup_replication_env` 1 passed (partial S3 config error, `create_backup` hook replicates + writes status, HTTP replicate endpoint 200 + Admin-only RBAC 403/401/404/400), `two_edge_burn_in` 1 passed (0.32s), `sync_conflicts_http` 2 passed (proxy list/resolve + RBAC + 503 with no remote HQ), `rp-sync remote_hq_conflicts` 2 passed (list/resolve + blank-note 400-path + 404→false); CLI smoke: `rp-server jobs run --job daily-sqlite-backup` on a scratch migrated DB with `RP_BACKUP_REPLICA_PATH` set — summary `backed up to decor-pos-backup-20261130T105026Z.db; replicated decor-pos-backup-20261130T105026Z.db to 1/1 target(s)`, replica copy SHA-256 matches the local backup, status file correct (smoke DBs deleted after); `cargo test --workspace` exit 0 (634 passed, 0 failed, ~18 min); `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `npx tsc --noEmit` clean and `npm run build` clean in apps/pos-desktop (main index 349.08 kB, no chunk warning).
5. **Moneris Terminal Adapter & Offline Mobile Idempotency (Low — Canada-specific / field ops)** — ✅ DONE Nov 30, 2026 (verified; Moneris adapter itself is UNVERIFIED LIVE — no credentials/hardware exist, see below)
   - ⚠️ STILL NEEDS KIEL — Moneris Go / Cloud test credentials + a test terminal to verify the adapter live: `RP_MONERIS_STORE_ID`, `RP_MONERIS_API_TOKEN`, `RP_MONERIS_IST_CONFIG_CODE` (test environment), and a Go terminal paired in cloud mode (its id → optional `RP_MONERIS_TERMINAL_ID`). Then, with `RP_TERMINAL_PROVIDER=moneris`, run one real purchase + void + refund on the test account. That run confirms two facts the code currently assumes from the public docs (flagged `VERIFY LIVE` in `crates/rp-payments/src/moneris.rs`): (a) host `responseCode "000"` means approved; (b) the `refund` request shape, which follows the documented `void` shape because the refund endpoint page 404'd on 2026-11-30. Until then the adapter fails closed to Mock with a loud warning when the credentials are absent, and no live Moneris transaction has ever run through it. The Stripe secret key stays env-only and Moneris credentials likewise are never stored in settings or on disk.
   - ✅ DONE (Moneris adapter) Nov 30, 2026 — new `crates/rp-payments/src/moneris.rs`: live Moneris Go Cloud API v3.0 adapter behind `PaymentProvider` (shape verified against Moneris public docs fetched 2026-11-30; base URLs test `https://ippostest.moneris.com/v3/terminal`, prod `https://ippos.moneris.com/v3/terminal`, `RP_MONERIS_API_BASE_URL` overrides). One JSON POST envelope per call (`apiVersion "3.0"`, `apiToken`, `storeId`, optional `istConfigCode`, `polling "true"`, `dataId`, `dataTimestamp`, `data.request[0]` with `orderId = rp-{idempotency_key}`, `idempotencyKey`, optional `terminalId`, `action`, `totalAmount` minor-units string); two-step flow — synchronous validation response (wrapped in `"receipt"`) with `cloudTicket` + `receiptUrl` + `completed "false"`, then poll the receipt URL via GET (default 2 s interval, 90 attempts). `authorize` = `purchase`; `void` = `void` with original `orderId` + `transactionId`; `refund` = `refund` with same refs + `totalAmount`. In-memory `approved_by_key` + `captured_by_ref` mirroring Stripe; void/refund of an unknown ref fails closed with `ProviderUnavailable` + "void it from the Moneris Go portal". Env: `RP_MONERIS_STORE_ID`, `RP_MONERIS_API_TOKEN`, `RP_MONERIS_ENVIRONMENT` (test default; `prod`/`production`), `RP_MONERIS_TERMINAL_ID` (optional), `RP_MONERIS_IST_CONFIG_CODE`, `RP_MONERIS_API_BASE_URL`. Missing creds → `NotConfigured`, no call attempted. No `Debug` impl (token redaction). `terminal_provider_from_selection` Moneris arm now builds `MonerisTerminal::from_env()` (the old `NotSupported` stub struct/impl and its test are gone). `StubRequest` gained `json_body` for the stub transport (Moneris puts its API token inside the JSON body by API design — recorded bodies can contain a credential, never logged, tests use obviously fake tokens). Env vars documented in `docs/self-hosting.md`.
   - ✅ DONE (mobile idempotency) Nov 30, 2026 — migration `0022_mobile_idempotency.sql` (SQLite + PostgreSQL): `mobile_idempotency_keys` table (`idempotency_key`, `flow`, `resource_id`, `result_json`, `created_at`; PK `(idempotency_key, flow)`; index on `(resource_id, flow)`). Flows: `pod`, `count_scan`, `count_reconcile`, `po_receive`. `crates/rp-db/src/mobile_idempotency.rs` (`insert_mobile_idempotency_result` `ON CONFLICT DO NOTHING`, `get_mobile_idempotency_result`). Server dedups POD submit, count scan, count reconcile, and PO receive by (key, flow) — reuses the portal bill-pay pattern (check table first, insert result after success), same check-then-act race window as bill-pay, documented; the check runs before the status gate AND again on the gate's error path, so a replay arriving after success returns the stored view instead of an error; replay returns the original result JSON verbatim, no re-application. `SubmitPodRequest` / `ScanCountRequest` / `ReceivePurchaseOrderRequest` gained `idempotency_key: Option<String>` (`#[serde(default)]`); new `ReconcileCountRequest` (all-optional, `Default`); the reconcile HTTP handler takes `Option<Json<ReconcileCountRequest>>` so older clients POSTing no body or `{}` still work. Migration-count assertions updated to include 22 (`rp-server` main test + `migrate_schema` test). Client: `mobile-pwa` `newIdempotencyKey()` (UUIDv7 via `crypto.getRandomValues`, 48-bit Unix-ms timestamp, version 7 + variant bits — verified in node: 1000 unique, correct format/version/variant, timestamps within 5 s of now); `api.ts` `mutate()` stamps one key per mutation before both the live attempt and the outbox queue, so the key is stable across attempt and replay. Transfers, quotes, activities, and status changes are NOT deduped yet — the sync-confirm dialog in `App.tsx` now says so instead of the old "server has NO idempotency" warning. The desktop Tauri path calls the edge in-process with no outbox, so it sends `idempotency_key: None` (`apps/pos-desktop/src-tauri/src/lib.rs`).
   - ✅ DONE (POD photo upload/storage) Nov 30, 2026 — `POST/GET /deliveries/{id}/pod/photo` under `delivery_gate` (cookie auth needs the CSRF header like any mutation; Bearer exempt). `Edge::set_pod_photo_dir` / `pod_photo_dir()` (default `./pod-photos` under CWD; `RP_POD_PHOTO_DIR` env read at `rp-server edge` startup, env-only, no new CLI flag). `upload_pod_photo` validates delivery exists, content type (jpeg/png/webp only), non-empty filename, valid base64, non-empty, 5 MB cap; stores as `{delivery_id}/{sha256}.{ext}` (create_dir_all; re-upload of same bytes is a no-op, content-addressed); returns `photo_ref` (`pod-photos/...`), `sha256_hex`, `size_bytes`, `content_type`. `get_pod_photo` re-hashes on read and requires match with the POD row's hash; legacy device-local refs cannot be read back. `submit_pod` verifies a `pod-photos/` ref strictly (shape `{delivery_id}/{64-hex}.{jpg|png|webp}`, file must exist, SHA-256 must equal claimed `photo_sha256`); legacy refs are recorded as claimed, as before. The POD gate (signature + photo both required) is unchanged. Mobile: `Driver.tsx` downscales the camera photo (canvas, max 1600 px side, JPEG 0.85, hashed with the existing `sha256Hex`), uploads it first via `uploadPodPhoto`, and records the returned ref/hash; on `TypeError` (edge unreachable) the POD queues with the photo bytes (`photo_data_url` etc.) and the outbox replay (`offline.ts` `prepareReplayBody`) uploads the photo first, rewrites `photo_ref`/`photo_sha256` from the upload response, and drops the bytes before submitting the POD; a 401 during the photo upload aborts the replay exactly like a 401 on the POD itself. Known tiny race (not fixed): if the photo upload fails with a network error but the immediately following POD POST succeeds, the POD closes with the legacy device-local ref and the photo stays on the device only — the pre-item-5 behaviour; the normal offline path (both fail) queues both correctly.
   - Verified: `cargo test --workspace` exit 0 (**652 passed, 0 failed**, 113 suites; baseline before this item was 634) — targeted: `rp-payments` 47 lib + 4 integration passed (Moneris stub-endpoint request shape + response handling + error paths, missing-creds `NotConfigured`), `rp-db sqlite_mobile_idempotency` 2 passed, `rp-edge mobile_idempotency_pod_photo` 5 passed (photo round-trip + replay, bad-input rejections, tampered/deleted stored photo refused, PO-receive posts stock once, count scan + reconcile apply once) + `phase4_pod_closeout` 1 + `inventory_backoffice` 9 passed, `rp-edge pod_photo_http` 2 passed (photo upload + idempotent POD over real HTTP with Bearer auth, byte-identical photo read-back, unauthenticated 401, cookie-only upload without CSRF 403); `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` exit 0, 0 warnings; `npx tsc --noEmit` clean and `npm run build` clean in `apps/mobile-pwa` (JS 264.99 kB, gzip 81.07 kB). One real bug caught by the full run after the targeted suites passed: `apps/pos-desktop/src-tauri/src/lib.rs` constructed `ReceivePurchaseOrderRequest { lines }` without the new field (E0063) — fixed with `idempotency_key: None` + comment. One runtime restart interrupted a re-run of the full suite mid-flight (log partial, 4 suites); the re-run after it completed clean and is the number quoted here.

## Release v1.4.0 — ✅ PUBLISHED Nov 30, 2026
### Scope
- ✅ Merged `muse/post-v1.3.0-roadmap` (`5a1f838`, deleted remote branch): completes all 5 post-v1.3.0 roadmap items — store hardware settings (`0021_hardware_settings.sql` + `AdminScreen` panel), SMTP email delivery (`rp-mail` + `rp-jobs`) & QuickBooks/Xero accounting journal CSV/IIF export (`rp-accounting` + `ReportsScreen`), stateless double-submit CSRF protection + `RP_COOKIE_SECURE` toggle + OS keychain session persistence (`keyring` 3) + lazy-split `pos-desktop` bundle (`349 kB`), two-edge sync burn-in + `SyncScreen` HQ conflicts UI + S3/NAS off-machine backup replication (`backup_replica.rs`), and live Moneris Cloud terminal adapter + mobile outbox idempotency (`0022_mobile_idempotency.sql`) & POD photo upload/verification.
- ✅ Audit follow-up (`adf626d`): wired `edge.apply_hardware_settings()` on native Tauri startup (`PosApp::open`) when saved hardware settings exist, and implemented manual `Debug` redaction for `S3Config::secret_key` and `SmtpConfig::password`.
- ✅ Version bump `1.3.0 → 1.4.0` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`23004a0`).
### Verification
- ✅ GitHub `CI` green on `23004a0` (run `46439415849`, `check` in **2m23s** + all 4 frontends).
- ✅ Tagged release `v1.4.0` **PUBLISHED** (run `46439966971`: `build-linux` **3m11s**, `build-windows` **11m29s**, `publish` **21s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.4.0:
  - `Decor.POS_1.4.0_x64-setup.exe` (7.8 MB) — Windows NSIS installer
  - `Decor.POS_1.4.0_x64_en-US.msi` (11.3 MB) — Windows MSI installer
  - `df-server-v1.4.0-windows-x86_64.exe` (25.6 MB) — Windows server binary
  - `Decor.POS-1.4.0-1.x86_64.rpm` (12.5 MB) — Linux RPM package
  - `Decor.POS_1.4.0_amd64.AppImage` (86.5 MB) — Linux AppImage
  - `df-server-v1.4.0-linux-x86_64` (30.7 MB) — Linux server binary

## Enterprise Import Master import fix — ✅ DONE Nov 30, 2026 (branch `muse/enterprise-master-import`, unmerged)
### Scope
- GUI product import now accepts the filled Enterprise Import Master (`Enterprise_Import_Master_FILLED.xlsx`, 2,771 rows: 1,227 BM + 196 Bennett + 1,348 Pintar), which the v1.4.0 parser rejected with `header is missing required column "sku"`, 0 rows. Two changes, both in `apps/pos-desktop/src/productImport.ts`: (1) sheet selection now takes the first sheet whose header row carries the required import columns — the Inventory sheet in the multi-sheet master, whose first sheet is Instructions — with "EXCEL" still winning when present (BM price list) and the old first-sheet fallback when no sheet qualifies; (2) HEADER_MAP gains the Enterprise aliases `'item number' → sku` and `'standard cost' → net_price`, placed with the Bennett aliases so a file carrying both keeps the canonical mapping. "Department" was left unmapped in the first commit and added as a follow-up the same day (see below).
- New frontend tests: `apps/pos-desktop/tests/productImport.test.mjs` (`npm test`, node --test, no new dependencies) covering sheet selection, the new aliases + canonical-priority, BM EXCEL-sheet behaviour, the Bennett catalog, the no-qualifying-sheet fallback, and both real master files when present.
- **Follow-up Nov 30, 2026 (same branch, commit on top of 7554506):** `HEADER_MAP` also gains `'department' → category` and `'class' → line` (Department values are the same kind as the BM "Category" header; Class the same kind as "Line"; `products.category` / `line_code` are the real columns the backend persists). Canonical columns still win when a file carries both (insertion-order priority, unchanged). "Fine Line" deliberately NOT mapped — no column for it; it stays in `source_metadata` verbatim. Department is NOT mapped to `department_id` — the backend mints a fresh random UUIDv7 there on every import and there is no departments table.
### Verification (follow-up)
- ✅ `npm test`: 10 passed, 0 failed (7 existing + 3 new: Department/Class alias mapping with blank-Class and Fine Line checks, canonical-priority for Category/Line vs Department/Class, real-file Department/Class spot-checks).
- ✅ Real-parser run against both master files: error null, 1,423 / 2,771 rows parsed, 0 problems; spot-checks: BM `0229B1-004` category `COLORANT BM PREM` / line `00229`; Bennett `YBST HD5 240` category `Cages & Handles` / line `` (blank Class, no problem); Pintar `RF9537` category `Pintar Brushes` / line `RED FROST™`, Fine Line `Angular Sash` in source_metadata only.
- ✅ `npm run build` (tsc + vite) clean. Frontend only — no Rust changes, no migrations.
### Verification
- ✅ `npm test`: 7 passed, 0 failed — including both real master files (uploaded copy 1,423 rows, current master 2,771 rows; error null, 0 rows with problems).
- ✅ Real-parser run against both master files: error null, 1,423 / 2,771 rows parsed, 0 problems; spot-checked a BM colorant (`0229B1-004`, net 39.34 / list 39.64) and a Pintar brush (`RF9537`, net 5.65 / list 7.53).
- ✅ `npm run build` (tsc + vite) clean. Frontend only — no Rust changes, no migrations.

## Release v1.4.1 — ✅ PUBLISHED Nov 30, 2026
### Scope
- ✅ Merged `muse/enterprise-master-import` (`7554506`, `638b7f7`), `muse/pos-window-1920` (`9e5a09c`), and `muse/pos-fulfilment-dropdown` (`97675d8`, merged in `363b63d`); deleted all 3 remote branches:
  - Enterprise Import Master multi-sheet detection (`Inventory` over `Instructions`) + `Item Number`/`Standard Cost`/`Department`/`Class` aliases and `productImport.test.mjs`.
  - POS desktop window opens at `1920×1080` (`tauri.conf.json`).
  - Fulfilment selector moved from above the ticket to a compact `<select>` in `TillPanel` Totals (Sale tab only).
- ✅ Version bump `1.4.0 → 1.4.1` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`3d5890e`).
### Verification
- ✅ GitHub `CI` green on `363b63d` (run `46473088478`, `check` in **2m45s**) and `3d5890e` (run `46474665551`, `check` in **2m25s** + all 4 frontends).
- ✅ Tagged release `v1.4.1` **PUBLISHED** (run `46475199501`: `build-linux` **3m25s**, `build-windows` **10m35s**, `publish` **20s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.4.1:
  - `Decor.POS_1.4.1_x64-setup.exe` (7.8 MB) — Windows NSIS installer
  - `Decor.POS_1.4.1_x64_en-US.msi` (11.3 MB) — Windows MSI installer
  - `df-server-v1.4.1-windows-x86_64.exe` (25.6 MB) — Windows server binary
  - `Decor.POS-1.4.1-1.x86_64.rpm` (12.5 MB) — Linux RPM package
  - `Decor.POS_1.4.1_amd64.AppImage` (86.5 MB) — Linux AppImage
  - `df-server-v1.4.1-linux-x86_64` (30.7 MB) — Linux server binary

## Dashboard margin rounding — ✅ DONE Nov 30, 2026 (branch `muse/dashboard-margin-2dp`, unmerged)
- Sales-view Margin (`DashboardsScreen.tsx`) rendered the Decimal-serialized `margin_pct` raw, so a long fraction ran into the Tax figure. It now shows exactly two decimals via a `pct2()` helper (raw string kept as fallback when unparseable). No layout/space change, no backend change; `margin_pct` is rendered in exactly one place.

## Import progress bar — ✅ DONE Nov 30, 2026 (branch `muse/import-progress-bar`, unmerged)
### Scope
- The GUI product import had no progress UI — confirming a 2,771-row master was one silent POST with only disabled buttons. The confirm upload is now split into batches of 250 rows (`apps/pos-desktop/src/importBatches.ts`: `importRowsInBatches`, batch size 250), each POSTed through the existing `importProducts()`; the backend upserts row by row with no wrapping transaction, so splitting is behavior-preserving. A determinate progress bar (theme-token styled, `role="progressbar"`) renders in the import panel while uploading: "1,250 / 2,771 rows — 400 created, 850 updated, 0 failed". Confirm stays disabled while importing, as before.
- A failing batch stops the upload, keeps the partial counts visible, and reports exactly how far it got ("Import stopped after 1,000 of 2,771 rows: <error> — rows already sent are imported"); rows already sent stay imported. No cancel button (possible follow-up). No backend/Rust changes, no migration. Parse phase needs no bar (fast).
- New tests: `apps/pos-desktop/tests/importBatches.test.mjs` (multi-batch accumulation, progress callbacks, failing batch stops with partial totals, single-batch, empty). `npm test` script is now bare `node --test` so it picks up every file under `tests/` (the `tests/` directory form failed — Node treated the directory as a file).
### Verification
- ✅ `npm test`: 15 passed, 0 failed (10 existing productImport + 5 new importBatches).
- ✅ `npm run build` (tsc + vite) clean, built in 5.26s. Grep confirms `importProducts` has no other caller.

## Release v1.4.2 — ✅ PUBLISHED Nov 30, 2026
### Scope
- ✅ Merged `muse/import-progress-bar` (`8481c54`) and `muse/dashboard-margin-2dp` (`0782e7d`, merged in `be4d5b6`); deleted both remote branches:
  - Batched product import upload (250 rows/batch) with determinate progress bar, live counts, `ImportBatchError` partial-progress reporting, and `importBatches.test.mjs`.
  - Dashboard margin percent formatted to 2 decimal places (`pct2`) in `DashboardsScreen.tsx`.
- ✅ Version bump `1.4.1 → 1.4.2` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`0332894`).
### Verification
- ✅ GitHub `CI` green on `0332894` (run `46482840101`, `check` in **2m22s** + all 4 frontends).
- ✅ Tagged release `v1.4.2` **PUBLISHED** (run `46483349664`: `build-linux` **3m11s**, `build-windows` **9m22s**, `publish` **success**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.4.2:
  - `Decor.POS_1.4.2_x64-setup.exe` (7.8 MB) — Windows NSIS installer
  - `Decor.POS_1.4.2_x64_en-US.msi` (11.3 MB) — Windows MSI installer
  - `df-server-v1.4.2-windows-x86_64.exe` (25.6 MB) — Windows server binary
  - `Decor.POS-1.4.2-1.x86_64.rpm` (12.5 MB) — Linux RPM package
  - `Decor.POS_1.4.2_amd64.AppImage` (86.5 MB) — Linux AppImage
  - `df-server-v1.4.2-linux-x86_64` (30.7 MB) — Linux server binary

## Apply Payment — oldest or specific invoice, with proof — ✅ DONE Dec 1, 2026 (branch `muse/apply-payment-oldest-invoice`, unmerged)
### Scope
- Modelled on the Decor Enterprise Payment Entry form (`frmPaymentEntry`): an invoice list with an oldest-or-specific choice (`cmdApplyOldest` / `cmdApplySpecific`), a proof amount shown before posting, and posting blocked until the payment is fully distributed (proof remainder zero — `cmdProcess_Click` blocks unless `ProofAmount() == 0`).
- One invoice at a time. Partial payments allowed; a payment larger than the chosen invoice's open balance is rejected (the Enterprise grid never lets a Payment cell exceed Remaining). The posted payment reduces that invoice's balance and the customer balance by the same amount. No new payment system: it reuses the existing AR ledger, `post_ar_payment`, and the Cash/Card/E-Transfer/Cheque method labels.
- Backend: `rp-ar::allocate_payment_to` (single allocation capped at that charge's open amount, never spills onto other charges); `Edge::open_invoice_charges` (open invoices oldest first, with the sale each charge came from) + `Edge::post_ar_payment_to_invoice` (errors when the charge isn't open or the amount exceeds its balance); `PostedArPayment` now carries the after-balances (`customer_open_balance`, `charge_open_balance: Option<Money>`) so the UI can show the confirmed result. HTTP: `ArPaymentRequest.charge_entry_id` (optional; absent = the existing FIFO path, unchanged) + `GET /ar/customers/{id}/open-charges`. Tauri: `post_ar_payment` gained optional `charge_entry_id` (JS arg `chargeEntryId`, camelCase per the Nov 27 lesson) + new `open_charges` command. No migration — balances stay derived from `ar_ledger` + `ar_allocations`, as before.
- Frontend (`pos-desktop`, all five themes via the shared modal classes): new `ApplyPaymentModal.tsx` — mode toggle Oldest open invoice / Choose an invoice, invoice list (oldest preselected, invoice numbers via `getCustomerTransactions`, due date + open balance per row), amount defaulting to the selected invoice's full balance, method select, live proof panel (amount to be applied; invoice balance before → after; customer balance before → after, from the same open-charges list; undistributed remainder, 0.00 when postable), Post disabled unless amount > 0 and ≤ the invoice balance, confirmation view with the after-balances from the POST response. `AccountsScreen.tsx`: the old inline "Take a payment" block (FIFO, no proof) is replaced by an "Apply payment" button (disabled when the customer has no open balance) opening the modal; on post it reloads the summary + aging/collections and toasts the confirmed drop.
- No invented/demo invoices or amounts anywhere in the shipped code or UI; verification data comes only from real records created through the normal charge-sale flow.
### Verification
- ✅ `cargo test -p rp-ar`: 16 passed, 0 failed (new `allocate_payment_to_targets_one_charge_and_caps_at_its_balance`: partial lands on the chosen charge only, overpayment caps at its balance, unknown charge / zero amount allocate nothing).
- ✅ `cargo test -p rp-edge --test ar_statement_batch`: 4 passed, 0 failed (new `ar_payment_applies_to_one_specific_invoice`: Oct charge $300, $120 targeted payment → Oct $180, Aug $250 untouched, customer $553.75 → $433.75; $181 overpayment and unknown invoice both rejected, balances unmoved).
- ✅ HTTP end-to-end on a fresh temp DB (edge CAD/CA/BC, `rp-server` built from this branch): setup + login, customer + product created, charge sale TX-000001 grand **112.0000 CAD** → 1 open invoice; **$50.00 payment to the OLDEST invoice → invoice 112.0000 → 62.0000, customer 112.0000 → 62.0000** (response + re-read agree). Charge sale TX-000002 grand **112.0000 CAD** → 2 open invoices (62.0000 + 112.0000, customer 174.0000); **$40.00 payment to the SPECIFIC (non-oldest) invoice → that invoice 112.0000 → 72.0000, customer 174.0000 → 134.0000, oldest untouched at 62.0000** (response + re-read agree). $9,999 overpayment rejected 400. All e2e checks passed.
- ✅ `npm run build` (tsc + vite) clean; `npm test` 15 passed, 0 failed.
- ✅ `cargo fmt --check` clean; `cargo clippy -p rp-ar -p rp-edge --all-targets` clean; `cargo check -p pos-desktop` and `--tests` clean.
- ⚠️ `cargo test --workspace --no-fail-fast`: **652 passed, 2 failed — both failures pre-existing and unrelated to this change** (they fail on main too as of Dec 1; neither touches code this branch changed):
  - `rp-edge --test phase5_portal_exit` (`portal_reorder_pay_and_bopis_exit`, line 369): statement `payments_total` 0 vs 150 — the portal payment is stamped `Utc::now()` (Dec 1) while the test asserts against the Nov 1–30 period, and `build_statement` buckets by `created_at`. Passed Nov 30, fails Dec 1.
  - `rp-reports --lib` (`statement::tests::build_statements_from_the_ledger`, line 910): aging current 1700 vs 900 — the test's allocations are stamped `Utc::now()` (Dec 1) and the aging filter keeps only allocations dated before Dec 1, so both charges read fully open. Same date coupling, same Nov 30 → Dec 1 flip.
  - Left unfixed on this branch: both are test-date bugs in statement code this feature does not touch; fixing them belongs on main, not hidden in a feature branch.
- ⚠️ Tauri invoke path NOT verified in this VM (missing gdk-3.0 — `cargo check --features tauri-shell` cannot run here, as before). The new `post_ar_payment` / `open_charges` commands mirror the existing AR commands exactly; Kiel's rebuild is the live check.
- ⚠️ Disk-quota incident during verification: `target/` had grown to ~141 GiB and the quota filled mid-run (linker SIGBUS, then `Disk quota exceeded` on a recompile). `cargo clean -p rp-edge` freed 141.4 GiB (disk 104G → 65G used); the suite then ran. `target/` regrows with every full test run — worth a periodic `cargo clean` before it bites again.
## HQ easy setup — ✅ DONE Nov 30, 2026 (branch `muse/hq-easy-setup`, unmerged)
### Scope
- `docker-compose.yml` now runs the head office server: new `hq` service (`rp-server hq` against the Postgres service, `DATABASE_URL` built from the existing `POSTGRES_*` vars, `--org-id` from `ORG_ID`, listen `0.0.0.0:3000`, `depends_on` postgres healthy) takes port 3000. The old standalone `api` service (`rp-api` against the edge SQLite file) is removed from the stack — HQ serves the same `rp-api` router against Postgres. No new required vars; edge stays on 8080, Postgres stays loopback-only. The `rp-api` binary still exists for standalone use; the Helm chart still references it (out of scope).
- First-run setup page `GET /setup` served by the `rp-api` router (so `rp-server hq` and standalone `rp-api` both serve it; the edge does not — it has its own `/pos/auth/setup` form). Plain static HTML, no framework, no new dependencies: on load it checks `GET /api/v1/auth/setup-status` and shows the create-admin form (email, display name, password) or "Setup already complete"; the form POSTs to the existing `POST /api/v1/auth/setup` — same per-IP rate limiting, same 409-on-second-setup, no new auth path. `rp-server hq` also prints the setup URL on start.
- Docs: `docs/self-hosting.md` (compose flow is now `./setup.sh` → `docker compose up --build -d` → open `http://localhost:3000/setup` → create the admin; no UUIDs to type, no `migrate schema` / `users create-admin` CLI steps; single-binary HQ kept as the manual alternative) and the two stale `rp-api`-service claims in `docs/index.html`.
- Deliberately NOT done: wiring the edge to HQ (`RP_HQ_URL` / `RP_HQ_TOKEN` service token) — that still needs a token minted after the admin exists; the setup page does not do it.
### Verification
- ✅ `cargo test -p rp-server -p rp-api`: 38 passed, 0 failed (incl. new `hq_setup_page_first_run_flow` in `crates/rp-server/tests/hq_mode.rs`: GET /setup 200 text/html with the form, setup-status true → POST setup 201 with a `rsp_` token → setup-status false → second POST 409 → gated route 200 with the token; a `KillOnDrop` guard stops a failed assertion leaving an orphan server behind). `cargo fmt --check` clean, `cargo clippy -p rp-api -p rp-server --all-targets` clean (0 warnings).
- ✅ Live `rp-server hq` against a scratch SQLite file, curl: /health 200, /setup 200 `text/html; charset=utf-8` (3,774 bytes), setup-status `{"needs_setup":true}` → POST setup 201 with session + CSRF cookies → setup-status `{"needs_setup":false}` → second POST 409 → balances 401 without a token, 200 with the new admin's token (via login) → /setup after setup shows "Setup already complete".
- ✅ `docker-compose.yml` parses (`yaml.safe_load`); services edge/hq/postgres, no port clash (8080/3000, Postgres loopback-only 5432). `docker compose up` was NOT run — no Docker daemon in this VM.

## Release v1.4.3 — ✅ PUBLISHED Dec 1, 2026
### Scope
- ✅ Merged `muse/apply-payment-oldest-invoice` (`21a3698`) and `muse/hq-easy-setup` (`beb435a`, merged in `2534a8c`); deleted both remote branches:
  - Apply payment to oldest or specific open invoice with proof-before-posting (`ApplyPaymentModal.tsx`, `GET /ar/customers/{id}/open-charges`, `POST /ar/payments` with optional `charge_entry_id`).
  - HQ easy setup: `docker-compose.yml` `hq` service (`rp-server hq` against Postgres) + public first-run browser setup page at `GET /setup`.
- ✅ Audit polish & Dec 1 test-date fixes: moved HQ Postgres URL out of CLI argv into `DATABASE_URL` only (`9562921`); fixed hardcoded Nov 30 date rollovers in `phase5_portal_exit.rs` (`e6ccc9a`) and `rp-reports/src/statement.rs` (`910b5ec`).
- ✅ Version bump `1.4.2 → 1.4.3` across workspace `Cargo.toml` (+ `Cargo.lock`), `apps/pos-desktop`, `tauri.conf.json`, `rp-api`, test assertions, `docs/self-hosting.md`, and `docs/index.html` (`0614dfc`).
### Verification
- ✅ GitHub `CI` green on `910b5ec` (run `46667782997`, `check` in **2m23s** — 652/652 tests + all 4 frontends).
- ✅ Tagged release `v1.4.3` **PUBLISHED** (run `46668349760`: `build-linux` **7m2s**, `build-windows` **14m1s**, `publish` **17s**) — all 6 assets verified live at https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.4.3:
  - `Decor.POS_1.4.3_x64-setup.exe` (7.8 MB) — Windows NSIS installer
  - `Decor.POS_1.4.3_x64_en-US.msi` (11.2 MB) — Windows MSI installer
  - `df-server-v1.4.3-windows-x86_64.exe` (25.7 MB) — Windows server binary
  - `Decor.POS-1.4.3-1.x86_64.rpm` (12.5 MB) — Linux RPM package
  - `Decor.POS_1.4.3_amd64.AppImage` (86.5 MB) — Linux AppImage
  - `df-server-v1.4.3-linux-x86_64` (30.8 MB) — Linux server binary


## Physical inventory count — 🔄 IN PROGRESS Dec 1, 2026 (branch `muse/physical-inventory-count`, off main `9570cda` v1.4.4; decompile idea #8, `FrmInventoryPhysical` + `FrmReportingInventoryCountSheets`)
### What already existed (Phase 3) — do not duplicate
- `physical_counts` / `count_lines` (migration 0005), `Edge::start_count` / `scan_count` / `reconcile_count` (`crates/rp-edge/src/inventory/counts.rs`), `POST /inventory/counts[/{id}/scan|/{id}/reconcile]` + `GET /inventory/counts`, and the pos-desktop `CountsScreen.tsx` (start, pick-a-product scan, reconcile). Reconcile already posts `count_adj` ledger entries in one transaction and refuses a second reconcile. The decompile-ideas doc's "no count flow at all" is stale — this branch builds only the gap below.
### Scope (the gap)
- ✅ Count sessions with a scope: optional name + filters (category, line code, vendor/brand) at start; on-hand snapshot per in-scope product at count start (new `count_snapshots`, migration 0024, both dialects). Location = the count's store (counts are already per-store); the old app's Department/Vendor filters map to `products.category` / `primary_vendor_id`, line to `line_code`.
- ✅ Count entry: counted qty per line plus barcode-scan entry — the existing `scan_barcode` Tauri command / `scan.ts` parser + `GET /pos/products/search?barcode=` UPC lookup, wired the same way `App.tsx` resolves a counter scan; scan supports `increment` (each scan adds to the running counted qty) so a scanner walk works. Running variance shown as entries land.
- ✅ Variance report: `GET /inventory/counts/{id}/variance` + a summary on the count view — lines with a difference, over/under qty and value at cost, uncounted snapshot lines listed as outstanding.
- ✅ Post adjustments: existing `count_adj` path, unchanged; a per-line reason (recorded at scan, carried into the adjustment) is new. Posted count still not postable twice (existing status gate + idempotency). A scan that carries no reason keeps the note already on the line (an increment scan mid-walk must not erase it) — caught by the live e2e, fixed, regression-tested.
- ✅ Snapshot vs freeze: variance is reported against the snapshot taken at count start; sales are NOT frozen during a count (no freeze support exists in the codebase). The posted adjustment stays `counted − on-hand at reconcile time`, so post-reconcile on-hand equals the counted quantity and a sale that lands mid-count is not double-counted as shrinkage; when nothing sells mid-count the snapshot variance and the posted adjustment are identical.
- ✅ Frontend: `CountsScreen.tsx` extended (start-with-filters form, count-sheet table with snapshot/counted/variance + summary bar, barcode scan box, per-line reason) using the shared themes; no new dependencies.
### Verification
- ✅ `cargo test --workspace` — **662 passed, 0 failed** (incl. new `crates/rp-edge/tests/physical_inventory_count.rs`, 6 tests: scoped snapshot, snapshot-variance vs live-adjustment with a mid-count sale, increment accumulation + reason preservation, uncounted lines post nothing, variance totals at cost, name/reason length guards). Two hardcoded migration lists updated to 0024 (`rp-server/src/main.rs` unit test, `rp-server/tests/migrate_schema.rs`).
- ✅ `cargo fmt --check` clean, `cargo clippy --workspace --all-targets -- -D warnings` clean (0 warnings; one `too_many_arguments` on the new test helper fixed by bundling into a `SeedSpec` struct)
- ✅ `npm run build` for pos-desktop clean (22.41 s; new strings confirmed in the built `CountsScreen` chunk)
- ✅ Live edge e2e on a seeded DB (`rp-server edge` :18080, CAD/BC): migrate applied 1–24; INTERIOR-scoped count snapshotted 2 products (10 + 4); UPC barcode search found the brush; increment scans 1 → 2; paint counted 8 vs 10; variance under 4 / 112.0000 at cost; reconcile posted −2/−2 (reason "found in back" carried through); balances 8/2/7 (EXTERIOR untouched); second reconcile 400.
### Deliberately not done
- No count-sheet printing (the sheet is the on-screen table; print styling is a follow-up, not in the 5-item scope).
- No sales freeze during a count (see above).
- Scanner/ZPL checks need Kiel's counter PC — unverified in this VM.
## Shared themes — same five themes on every surface, account pick follows the user — ✅ DONE Dec 1, 2026 (merged to `main`)
### Scope
- ✅ One canonical theme source: new `apps/shared-themes/` — `themes.ts` (the five builtin themes + `useTheme` hook, moved verbatim from `apps/pos-desktop/src/themes.ts`, plus the account sync), `themes.css` (the `:root` + six `data-theme` token blocks, byte-identical to the desktop's v1.4.3 blocks), `ThemeSelect.tsx` (shared labelled `<select>` with the five builtins). No theme appearance changed; no screen branches on a theme name.
- ✅ Desktop keeps its existing top-bar dropdown; its `styles.css` drops the token blocks (theme-specific rules stay), `main.tsx` imports the shared CSS first.
- ✅ Mobile PWA (1422), contractor portal (1423), storefront (1424): ThemeSelect in the signed-in header (PWA next to Log out, portal next to Sign out, storefront in the header row); structural surfaces converted to `var(--…)` tokens (header/tab-bar/cards/buttons/inputs); semantic status banners (offline/online/outbox/error/ok) and the hardcoded login cards left as-is by design.
- ✅ Account preference: `users.theme` (migration 0023, sqlite + postgres; NULL = no pick), `GET/PUT /pos/auth/me/theme` on the edge router only (authenticated gate; user id from `Extension<AuthSession>`, never the body; unknown id → 400). On sign-in the account pick wins over the browser-local choice; picks save fire-and-forget, and a failed save is remembered in `rust-pos-theme-pending:<userId>` (scoped per account, cleared on successful save) and retried on the next sign-in. Only the five builtin ids travel with the account — custom themes stay browser-local on the desktop. Storefront has no sign-in, so it keeps the local choice only.
- ✅ Cross-app imports: each app's `tsconfig.json` maps `react`/`react/jsx-runtime` to its own `@types/react` (tsc only type-checks, `noEmit`), and each `vite.config.ts` aliases `react` to its own `node_modules/react` (normalized cross-platform for Windows + Linux) + `server.fs.allow: ['..']` for the shared folder.
- ✅ Removed superseded `apps/pos-desktop/src/themes.ts` on merge.
- Deliberately NOT done: the HQ/rp-api router (`/api/v1/…`) does NOT get the theme endpoints — all four frontends proxy to the edge on :8080.
### Verification
- ✅ `cargo test --workspace`: **656 passed, 0 failed** (incl. new `account_theme_round_trip` in `crates/rp-edge/src/http/tests.rs`: 401 without session; null default; PUT lcars → GET lcars; a second user sees null; unknown id 400 with value unchanged; clear via null → null). `cargo fmt --check` clean, `cargo clippy --workspace --all-targets` clean (0 warnings).
- ✅ `npm run build` (Node 26.13.0) + tsc clean in all four frontends; the six theme blocks land in every built CSS (desktop 104 `data-theme` refs incl. its own rules; PWA/portal/storefront 6 each, 7 `--accent` defs each); the switcher labels are in each served JS bundle.
- ✅ Live HTTP e2e on a fresh temp DB (edge CAD/CA/BC, `rp-server edge` :8080): setup 201 (Admin) → GET theme `null` → PUT `lcars` → GET `lcars` → PUT `bogus` 400, value still `lcars` → same user signs in from a second session → GET `lcars` (the pick followed the user) → PUT `null` from session B → GET `null` on both sessions. One Visa sale still completes and invoices (TX-000001, grand total 57.6685 CAD, invoice renders) — checkout/receipt untouched.
- ✅ Each built frontend serves 200 from `vite preview` (`localhost`, not `127.0.0.1` — Vite binds `[::1]` only in this VM) and the served `index-*.js` contains the switcher labels.
- ✅ `cargo fmt --check` clean, `cargo clippy --workspace --all-targets` clean (0 warnings).
- ⚠️ Drive-by fixes in `crates/rp-server/src/main.rs` (bin tests): `migration_report_is_idempotent` hardcoded the applied list to 0022 — now ends at 0023; the two `resolve_db_url_*` tests raced on the process-global `DATABASE_URL` (flaky `None` failure, seen once in two full runs) — now serialized on a static `Mutex`. Neither is theme behaviour; both are test-only.
- ⚠️ Tauri invoke path NOT verified in this VM (missing gdk-3.0, as before); no new Tauri commands — theme sync is HTTP-only. Visual eyeball on all four surfaces still needs Kiel's rebuild + glance.

## Release `v1.4.4` — ✅ SHIPPED Dec 1, 2026
- Merged `muse/themes-everywhere` (`bc9dd08`) + audit fixes (`d53508e`: restored `:root` block in `apps/shared-themes/themes.css`, normalized Windows/Linux `react` alias in all 4 `vite.config.ts` files, scoped offline pending theme queue by `accountKey` and cleared on successful save in `apps/shared-themes/themes.ts`, removed stale `apps/pos-desktop/src/themes.ts`). Deleted remote branch `muse/themes-everywhere`.
- Tagged `v1.4.4` at `de7447f`:
  - CI run `46804261185`: **all 5 jobs green** (`check` + all 4 frontends).
  - Release run `46804260764`: **all 3 jobs green** (`build-windows`, `build-linux`, `publish`).
- Published GitHub Release: `https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.4.4`
  - `Decor.POS_1.4.4_x64-setup.exe` (7.8 MB) — Windows NSIS installer
  - `Decor.POS_1.4.4_x64_en-US.msi` (11.3 MB) — Windows MSI installer
  - `df-server-v1.4.4-windows-x86_64.exe` (25.8 MB) — Windows server binary
  - `Decor.POS-1.4.4-1.x86_64.rpm` (12.6 MB) — Linux RPM package
  - `Decor.POS_1.4.4_amd64.AppImage` (86.5 MB) — Linux AppImage
  - `df-server-v1.4.4-linux-x86_64` (30.8 MB) — Linux server binary

## Price-list matrix (decompile ideas #17 + #11) — branch `muse/price-list-matrix`, off main 9570cda (v1.4.4)
### Scope
- Matrix view: products × the four seeded price levels, level prices computed by the existing engine (`evaluate_price`) — the matrix never prices anything itself, so till and matrix agree. Server-side paging + filters (text over SKU/name/UPC, exact category / line / brand) via new `rp_db::list_products_page` (SQL `LIKE`, both dialects); usable at 2,771+ rows.
- Inline edit of list price / standard cost per row (reuses `update_single_product`), guarded by the min-margin floor.
- Bulk cost/price updates (idea #11) over a filtered set or explicit ids: `%` or fixed-amount change to cost and/or list, preview step (affected count + up to 5 before/after samples, nothing written), apply skips guardrail/negative rows with reasons instead of failing the batch (mirrors the GUI import; 10,000-row cap).
- Price Basis: derived from the winning rule, not stored — `"List price"` (no rule, Retail), `"20% off list"` (seeded Gold), `"Cost + n%"`, `"Target margin n%"`, `"Fixed n"`. No new table/column: the engine has no stored basis concept, so none was invented. No migration (next number 0024 unused).
- Guardrail semantics (documented in `crates/rp-edge/src/inventory/price_matrix.rs`): a level's *pre-floor* price must not fall below its floor — the winning rule's `min_margin_floor` or the product's own `min_margin_pct` (every level) — judged by the shared `price_below_floor` helper from the bulk-rule guardrail. Exception: a level already below its floor stays editable as long as the edit does not make its margin worse (discounted levels often sit below a floor at baseline; the engine clamps the displayed till price and flags `floor_applied`).
- Backend: `GET /pricing/matrix` (`InventoryView`), `POST /pricing/matrix/products/{id}`, `/pricing/matrix/bulk-preview`, `/pricing/matrix/bulk-update` (`PricingManage`); routes + docs in `crates/rp-edge/src/http/mod.rs`, matrix rows in `docs/auth.md`. New `rp_domain::pricing::winning_rule` (extracted from `evaluate_price`, behaviour unchanged) so the matrix can read the winning rule's basis/floor.
- Frontend: `PriceListMatrixScreen.tsx` in pos-desktop (lazy-loaded, "Price List" under Inventory in Sidebar, Manager/Admin only), API in `backofficeApi.ts`, types in `backofficeTypes.ts`. No new dependencies.
### Verification
- New `crates/rp-edge/tests/price_list_matrix.rs`: 10/10 pass over the real router (auth/RBAC, engine prices + margins, pagination/filters, inline edit recompute, product + rule floor rejections, floor-clamp display, bulk preview/apply + skip, bad-request cases).
- `cargo test --workspace`: **666 passed, 0 failed** (114 suites; includes the 10 new matrix tests). The two Dec-1 date-sensitive statement failures recorded for another branch did not reproduce in this run.
- `cargo fmt --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean; pos-desktop `npm run build` clean (PriceListMatrixScreen chunk 10.51 kB).
- Live DB check: the HTTP tests run against a real seeded SQLite edge (org + store + products + seeded levels/rules); no store hardware, no Docker daemon, no live Postgres in this VM — PG round-trip untested, as everywhere else.
### GitHub
- Branch `muse/price-list-matrix`, pushed via connector; Kiel merges. No PR, nothing to main.

## Barcode labels — ✅ DONE Dec 2, 2026 (branch `muse/barcode-labels`, off main `9570cda` v1.4.4, unmerged)
### Scope
- Barcode labels (decompile idea #10, `FrmInventoryBarCodeLabels`): shelf and bin labels with SKU, product name, list price, and barcode. Label content reuses the existing single-product shelf tag verbatim (`Edge::shelf_tag` + `rp-hw::shelf_label_zpl` — no second ZPL generator): price is the current list price in the store currency, barcode is the product's UPC when stored, falling back to the SKU (Code 128 on ZPL). No price-level price: the level price needs a customer context and the run has none.
- Backend (`crates/rp-edge/src/inventory/labels.rs`, no migration — runs are generated on demand, never stored): `POST /inventory/labels/preview` (`InventoryView`) expands a run (products + copies each) into one `ShelfTagResponse` per label with its ZPL; `POST /inventory/labels/print` (`InventoryAdjust`) sends the concatenated ZPL to the edge's configured ZPL label printer (`Edge::zpl_printer`, now `pub(crate)`). No label printer configured → new `EdgeError::NoLabelPrinter`, 503 with a plain message ("no ZPL label printer configured — set one in Admin → Store hardware") — it never pretends the labels printed. Caps: 50 products per run, 1–99 copies each, 300 labels total (ten full Avery sheets); `start_row` 1–10 / `start_column` 1–3 (the old app's first-label spinners) produce `start_offset` blank cells at the top of the first sheet; the ZPL roll print ignores the start position. `docs/auth.md` matrix rows added.
- Frontend (`apps/pos-desktop`): new `Labels` entry under Inventory in `Sidebar.tsx` + lazy `LabelsScreen.tsx` in `App.tsx`. Searchable product list (`searchProducts`, limit 50) with per-row Add and "Add all N results"; run list with per-product copies steppers (1–99) and remove; first-row/column inputs; Preview renders the Avery 5160 sheet (3×10, 30 per sheet, pages of 30 with the start-offset blanks) with a dependency-free Code 39 barcode (`src/code39.ts`, SVG bars + human-readable text; lowercase uppercased, out-of-set characters fall back to `-`). Print sheet uses `window.print()` with print CSS at full Avery geometry (letter, 0.5in top / 0.1875in side margins via a −0.3125in shift, 2.625in × 1in cells, 0.125in column gaps). Print to ZPL printer calls the print endpoint and surfaces its error inline; a details block shows the first label's ZPL. No new dependencies.
- Deliberately NOT done: label designer / label-size options (only the existing shelf-tag size falls out of the rp-hw template); no per-customer price-level pricing; the sheet barcode is Code 39, not UPC-A (UPC-A needs a font or library; any scanner reads Code 39 and the text under the bars shows the exact value).
### Verification
- ✅ `cargo test -p rp-edge --lib http::tests::barcode_labels` — 3/3 new HTTP tests over the real router: preview expands 2 copies + 1 copy to 3 labels in order (SKU-fallback barcode + `$100.00` list price on the no-UPC product; UPC `012345678905` + `$45.99` on the UPC product; ZPL starts `^XA`, carries name/SKU/price and `^BCN,60,Y,N,N^FD012345678905^FS`); start row 2 / column 2 → `start_offset` 4; 401 unauthenticated, 403 Cashier on preview; 404 unknown product, 400 on empty run / 0 or 100 copies / start row 11 / column 4 / 304-label run; print with no printer → 503 "no ZPL label printer configured", 403 Cashier, and with a capturing printer → 200, `labels_printed` 2, captured bytes contain both SKUs, both prices, and the UPC across two `^XA` blocks.
- ✅ `npm test` in pos-desktop — 20/20 (15 existing + 5 new `code39.test.mjs`: pattern shape, start/stop wrap, case/unknown-char handling, width arithmetic incl. the 12-digit UPC at 223 units).
- ✅ `npm run build` clean in pos-desktop (tsc + Vite; `LabelsScreen` chunk 8.20 kB).
- ✅ `cargo fmt --check` clean, `cargo clippy --workspace --all-targets` exit 0 (8 pre-existing manifest warnings — unused workspace package fields, unused `anyhow` in rp-db, unused `serde_json` in rp-scheduling; none from the label code).
- ✅ Full `cargo test --workspace`: **659 passed, 0 failed** (113 suites, 1 ignored; incl. the 3 new label tests).
- ⚠️ NOT verified in this VM (needs Kiel's counter PC): a real ZPL printer printing a scannable tag, a real scanner reading a printed label (sheet or ZPL), and the sheet's printed geometry on a real Avery 5160 sheet. The Tauri invoke path is untouched (HTTP-only feature) but still unverified in this VM as before; visual eyeball of the Labels screen needs Kiel's rebuild + glance.
### GitHub
- ✅ Pushed Dec 2 via connector in ONE commit (18 files, 4 new; no binary files, no workflow files touched).

## Spiffs and commission — ✅ DONE Dec 2, 2026 (branch `muse/spiffs-and-commission-rebased`, unmerged)
### Scope
- Modelled on the Decor Enterprise spiff/commission forms (`FrmMiscellaneousSpiff`, `FrmSpiffInquiry`, `FrmReportingCommission`, `FrmReportingSalesByRepByCustomer`): decor-pos had no salesperson tracking at all — no rep on a sale, no spiff, no commission report. This adds it end to end.
- Backend: migration `0026_spiffs_commission` (sqlite + postgres): `salespeople` (the rep directory; `user_id` optionally links `users(id)` so the till can default to the signed-in cashier's rep row — a rep is NOT a login account), `spiffs` (one bonus rule: `per_unit` fixed dollars per unit, `pct_extension` fraction of the line extension, `pct_margin` fraction of the line margin floored at zero, mirroring the old app's `spd_spifftype`; `product_id` NULL means every product; applies to sales whose date falls in `[start_date, end_date]`), `spiff_participants` (which reps earn a given rule), `spiff_accruals` (one row per sale line that earned a spiff, unique on `(transaction_line_id, spiff_id, salesperson_id)` so a re-run never double-accrues), `commission_payments` (cash paid to a rep for a period). Postgres also drops the old `transactions.salesperson_id → users(id)` FK from 0001 so the column can point at `salespeople(id)`; the SQLite edge never declared that FK.
- `rp-db::spiffs` repos + `rp-edge::spiffs`: rep CRUD + lookup by linked user, rule CRUD + participants + active-rule lookup, `Edge::resolve_salesperson` (the till's explicit pick, else the signed-in cashier's linked rep row, else none — a sale with no rep earns no spiffs and no commission), `Edge::accrue_spiffs_for_sale` (per-line bonus, written in the same transaction as the sale), `Edge::commission_report` (per rep: net sales less returns, commission due at the rep's rate, spiffs accrued / paid, cash already paid, unpaid balance, plus the per-customer sales breakdown — the old sales-by-rep-by-customer view), `Edge::pay_commission` (a payment never exceeds the period's unpaid balance; payments apply to accrued spiffs first, flipping them to `paid` once the period's payments cover them).
- Checkout stamps the rep on the transaction and accrues in the same transaction; holds/quotes carry the rep through to the completed sale; a return inherits the original sale's rep and claws back the original line's still-open accruals pro-rata to the quantity returned; voiding a hold/quote voids its accruals.
- HTTP (edge router, documented in `docs/auth.md`): `GET /pos/spiffs/salespeople` (+ `POST`, `POST /{id}`), `GET /pos/spiffs/rules` (+ `POST`, `POST /{id}`), `GET /pos/spiffs/accruals`, `GET /pos/commission/report`, `POST /pos/commission/pay`. Gates: rep/rule reads `PosCheckout` / `PricingManage` / `ReportView`, management `PricingManage`, accruals + report `ReportView`, paying commission `ArPayment`.
- Frontend (`pos-desktop`, all five themes via the shared screen classes): TillPanel salesperson picker (active reps only; hidden when there are none — the server still defaults the sale to the cashier's linked rep), and new `CommissionScreen.tsx` under Reports → Commission with four tabs — report (per-rep net sales / rate / commission / spiffs / paid / unpaid + pay flow, amount defaulting to the unpaid balance), salespeople (create / deactivate / link to a login user), spiffs (create / deactivate rules with participants), inquiry (accrual list by rep + status).
- No invented/demo reps, rules, or amounts anywhere in the shipped code or UI; verification data comes only from real records created through the normal sale flow.
### Verification
- ✅ `cargo test --workspace --no-fail-fast`: **662 passed, 0 failed** (incl. new `spiffs_and_commission_end_to_end` in `crates/rp-edge/tests/spiffs_commission.rs`: RBAC 401/403, rate > 100 and bad spiff type → 400, Ada sells 2 Regal + 1 Ben → $4.00 spiff accrues and the rep is stamped, a no-rep sale accrues nothing, report Ada net 240.00 / commission 12.00 / spiffs 4.00 / unpaid 16.00, overpayment → 400, full payment → accruals flip to `paid` and unpaid → 0, a return halves the open accrual pro-rata and drops the goods from net sales, a void voids the accrual and excludes the sale, and a no-rep sale defaults to the signed-in cashier's linked rep; plus 4 new `sqlite_spiffs` repo tests in `crates/rp-db/tests/sqlite_spiffs.rs`).
- ✅ `npm run build` (tsc + vite) clean; `npm test` 12 passed, 0 failed, 3 skipped.
- ✅ `cargo fmt --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean (only pre-existing cargo manifest warnings: unused `anyhow` / `serde_json` deps and workspace.package fields — untouched by this branch).
- Fixes made while finishing this branch (each found by the suite, all green after): (1) `sqlite_spiffs::salesperson_crud_and_user_link` failed on the `salespeople.user_id → users(id)` FK — the test linked a random UUID; it now creates a real org + user first. (2) `CommissionScreen.tsx` imported its types from `../api` (never re-exported there) — now from `../types`, per the codebase pattern; it also read `view.rule.*` while the server flattens `SpiffRuleView` (`#[serde(flatten)]`) — the screen now uses the flat fields. (3) `accrue_spiffs_for_sale` read rules/participants through `self.pool()` while checkout held the only `sqlite::memory:` connection — pool timeout at the first sale; the two reads are now executor-generic in `rp-db` and run on the sale's own transaction. (4) `round_dp(2)` does not rescale in rust_decimal (`4.round_dp(2)` stays `"4"`) — `compute_spiff_amount` and `round2` now `rescale(2)` after rounding, so accruals and report money are always `"4.00"`. (5) `migrate_schema` integration test still hardcoded the applied list to 0023 — now ends at 0026 (the `main.rs` bin test had already been updated). (6) Clippy 1.100 `explicit_auto_deref` / `unnecessary_sort_by`: `&mut *tx` → `&mut tx` at the three `&mut AnyConnection` call sites, `sort_by` → `sort_by_key(Reverse(..))` for the two descending sorts.
- ⚠️ Typst is not installed on the laptop: the two statement-PDF tests in `customer_jobs_statements` failed with "no typst binary found" until typst 0.13.1 was fetched (prebuilt musl binary from GitHub releases) to `~/.local/bin/typst` on the laptop and the suite run with `RP_TYPST_BIN` set — after that the whole workspace is green. The laptop install is outside the repo; a fresh machine still needs typst for those two tests.
- ⚠️ Postgres round-trip still untested live (no Postgres on the laptop; the 0026 postgres migration is verified by inspection only — same five tables/indexes as SQLite plus the `transactions` FK drop). Tauri invoke path NOT verified in this VM (missing gdk-3.0, as before); no new Tauri commands — the Commission screen is HTTP-only. Visual check of the picker + Commission screen still needs Kiel's rebuild + glance.

## Signature capture — ✅ DONE Dec 2, 2026 (branch `muse/signature-capture`, unmerged; Wave 2 #6, decompile `frmSignature`)
### Scope
- A charge sale at the till now prompts for a customer signature before it completes: new `SignaturePad.tsx` (640x220 pointer canvas, white-filled so the stored PNG reads on any theme/sheet, Clear button) as a step in `PaymentModal` after tenders are covered — Accept (needs ink + printed name, max 26 chars, the old form's `MaxLength`) or Skip, which asks "Complete this charge sale without a signature?" first, mirroring the old "Exit without Signature Capture?" prompt. Non-charge sales skip the step entirely; the pad remounts blank each time the step opens, so no stale capture is ever accepted.
- Storage: new `sale_signatures` table (migration `0025`, sqlite + postgres) — one row per transaction (`transaction_id` UNIQUE), base64 PNG + SHA-256 + signer name + captured_at, the same shape as the delivery POD signature (`delivery_pods`). Deliveries already capture a signature in their POD; this is the till-sale half.
- `SaleInput.signature` (optional, `#[serde(default)]`) is validated up front in `checkout` — non-empty, valid base64, decoded bytes under the 1 MB cap, printed name present and ≤ 26 chars — before any pricing, card authorization or write, and stored in the same local transaction as the sale via `rp_delivery::pod::PodSignature` (which computes the SHA-256). A bad signature writes nothing: no transaction, no AR entry, no outbox row. Holds, quotes and layaways ignore it.
- The invoice endpoint returns the signature (`InvoiceSignature`: signer name, captured_at, image_b64) and `InvoiceView.tsx` renders it on the sheet in place of the blank signature line; sales without one keep the blank line. The desktop `api.ts`/`types.ts` mapping carries it through.
- ⚠️ Migration numbering: this branch ships `0025` but no `0024` — `0024` lives on the physical-inventory-count branch (`muse/physical-inventory-count`, Wave 1). The migrator tolerates the gap (verified: fresh DB applies `1–7, 9–23, 25`), but if this branch merges first the numbering still skips 0024; Kiel to confirm the merge order.
- Deliberately NOT done: the signature is stored on the edge only — the `transaction` outbox entry carries no signature payload, so HQ does not receive it (consistent with lines/payments, which also aren't synced). HQ-side display would need a sync change.
### Verification
- ✅ `cargo test --workspace`: **660 passed, 0 failed, 1 ignored** (pre-existing ignored test; new `crates/rp-edge/tests/sale_signature.rs`, 4 tests: charge sale persists + appears on invoice, no-signature sale has no row, cash sale with a signature persists, invalid signature refused and writes nothing).
- ✅ `cargo fmt --check` clean, `cargo clippy --workspace --all-targets` clean (0 warnings; the two unused-dependency warnings in `rp-db`/`rp-scheduling` are pre-existing).
- ✅ `npm run build` (tsc + vite) clean in `apps/pos-desktop`, built in 21.21s.
- Fixes folded in during verification: the new test's charge sale used a random customer id and checkout's credit check refused it with `NotFound` — the fixture now inserts a charge-enabled customer; `crates/rp-server/tests/postgres_hq_round_trip.rs` had a `SaleInput` literal missing the new field, so the full workspace run failed to compile until it got `signature: None`.
- ⚠️ Tauri invoke path NOT verified in this VM (missing gdk-3.0, as before); no new Tauri commands — signature capture is HTTP-only. Visual eyeball of the pad + invoice rendering still needs Kiel's rebuild + glance.

## Real till close-out — ✅ DONE Dec 2, 2026 (branch `muse/till-close-out`, unmerged)
### Scope
- Modelled on the Decor Enterprise end-of-day forms (`frmDailyTillFloatCount`, `frmDailyTillCashOut`, `frmPayOut`, `FrmMiscellaneousPayoutCodes`, `FrmReportingPettyCash`, `FrmReportingDailyBankDeposit`): decor-pos had only till open/close + a Z-report — the Nov 28 cash-count mockup totalled denominations and closed nothing. This makes the close-out real, end to end.
- Backend: migration `0028_till_closeout` (sqlite + postgres): `payout_codes` (code unique per store, active flag), `till_payouts` (payout from an open till: code, amount, payee, note, recorded-by), `petty_cash_entries` (`in` top-up from the safe / `out` spend), `till_closeouts` (one row per closed till: expected / counted / over-short, payout + petty-cash totals, retained float, bank deposit, denomination breakdown as JSON, notes). NOTE: the branch shipped migration `0024`, renumbered to `0028` at merge time (0024 taken by physical-inventory-count, 0025 signature, 0026 spiffs, 0027 finance charges).
- `rp-db::till_closeout` repos + `rp-edge::till_closeout`: payout-code directory (first list for a store seeds the six standard codes — POSTAGE, SUPPLIES, BANK, FUEL, REFUND, MISC), `Edge::record_payout` / `record_petty_cash` (till must be open, code active, amount positive, and never more than the cash actually in the drawer — opening float + cash sales + cash returns + petty ins, less payouts + petty outs), `Edge::cash_on_hand`, `Edge::close_till_detailed` (denomination breakdown must total the counted cash; expected cash nets payouts, petty cash, and cash refunds — a cash refund now reduces expected cash, where the old close ignored returns; retained float defaults to the opening float capped at the counted cash; bank deposit = counted − retained; the till-session close and the closeout row commit in one transaction), `Edge::bank_deposit_report` (deposit broken down by payout code), `Edge::get_closeout_view` / `list_closeout_views`. The plain `Edge::close_till` keeps its old signature and delegates to the detailed close. `close_till_session` is now executor-generic so the close can run inside the transaction.
- HTTP (edge router, documented in `docs/auth.md`): `GET /pos/tills/current`, `GET /pos/tills/payout-codes` (+ `POST`, `POST /{id}/active`), `GET /pos/tills/{id}/cash-on-hand`, `GET /pos/tills/{id}/payouts` (+ `POST`), `GET /pos/tills/{id}/petty-cash` (+ `POST`) — all `PosTillManage`; `GET /pos/tills/{id}/closeout`, `/pos/tills/closeouts`, `/pos/tills/{id}/deposit-report` — `ReportView`. `POST /pos/tills/{id}/close` now accepts optional `denominations`, `retained_float`, `notes` and returns the full close-out view (the Z-report fields flattened, so the existing close response shape is unchanged).
- Frontend (`pos-desktop`, all five themes via the shared screen classes): new `TillCloseoutScreen.tsx` under Point of sale → Till close-out — open-till status + cash on hand, float count by Canadian denomination (bills $100–$5, coins $2–$0.05; the counted total is the sum, so the count is the counted cash), payouts (code / amount / payee / note) + petty cash (in/out) with live lists, close button showing the deposit, the close-out report (tenders, payouts, petty, expected / counted / over-short, retained, deposit), close-out history with per-till deposit reports, and payout-code management (add / activate / deactivate). The counter TillPanel close flow is unchanged and still works.
- No invented/demo codes, payouts, or amounts anywhere in the shipped code or UI; verification data comes only from real records created through the normal sale flow.
### Verification
- ✅ `cargo test --workspace --no-fail-fast`: **663 passed, 0 failed** (incl. new `till_closeout` edge tests — payout/petty caps, full close-out math, deposit report, rejection paths — 2 new `sqlite_till_closeout` repo tests, and `till_closeout_over_http`).
- ✅ `npm run build` (tsc + vite) clean; TillCloseoutScreen chunk emitted.
- ✅ `cargo fmt --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean (only pre-existing cargo manifest warnings: unused `anyhow` / `serde_json` deps and workspace.package fields — untouched by this branch).
- ⚠️ Postgres round-trip still untested live (no Postgres on the laptop; the 0028 postgres migration is verified by inspection only — same four tables/indexes as SQLite plus the FK graph). Tauri invoke path NOT verified in this VM (missing gdk-3.0, as before); no new Tauri commands — the close-out screen is HTTP-only. Visual check of the Till close-out screen still needs Kiel's rebuild + glance.

## Order deposits — ✅ DONE Dec 2, 2026 (branch `muse/order-deposits`, unmerged)
### Scope
- Decompile feature idea #3 (`FrmReportingOrderDeposit`, `FrmReportingOrderDepositReconciliation`): take a deposit on a special order (`transactions` with `doc_type = 'order'`), track it against the order, and reconcile deposits vs orders. Migration `0029_order_deposits` (sqlite + postgres). NOTE: the branch shipped migration `0024`, renumbered to `0029` at merge time (0024 physical count, 0025 signature, 0026 spiffs, 0027 finance charges, 0028 till close-out).
- `rp-db`: `order_deposits` table + `OrderDeposit` model + repos (`crates/rp-db/src/order_deposits.rs`); `transactions.deposit_paid` kept in sync as held + applied (`set_transaction_deposit_paid`). The ledger is append-only: a refund flips `status` to `refunded` and writes a negative `payments` row (same shape as return refunds).
- `rp-ar`: pure deposit math (`crates/rp-ar/src/deposits.rs`) — held/applied/refunded totals, balance due, the over-deposit guard, and the deposits-vs-orders reconciliation (orders with no deposit still appear, owing everything).
- `rp-edge`: `Edge` methods (`crates/rp-edge/src/edge/order_deposits.rs`) — open orders with deposit position, per-order ledger, take / refund / apply, store ledger list, reconciliation. Card deposits authorize through the edge provider first (auto-void on failed commit, mirroring layaways); no surcharge is added — the deposit is a straight amount against the order total, so collected / `payments` row / credit toward the order are the same number, and any card surcharge is settled at the final sale. `charge_account` tender rejected (a deposit is money taken now). Card refunds go back through the provider first (mirroring returns). Every write enqueues an `order_deposit` outbox entry.
- HTTP (`crates/rp-edge/src/http/order_deposits.rs`, `checkout_routes` group + `report_routes` for the two report reads): `GET /pos/order-deposits/orders`, `GET /pos/orders/{id}/deposits`, `POST /pos/orders/{id}/deposits`, `POST …/refund`, `POST …/apply`, `GET /reports/order-deposits`, `GET /reports/order-deposit-reconciliation`.
- `apps/pos-desktop`: `OrderDepositsScreen.tsx` (Special orders tab — open orders, per-order ledger, take-deposit form, refund/apply on held deposits; Reconciliation tab — store totals + per-order rows), `Deposits` item in the Point of sale sidebar group, API helpers in `api.ts`. HTTP-only, no new Tauri commands.
- Deliberately NOT done: converting an order to a sale at the till and auto-applying its deposits there (no such flow exists yet); voided orders are out of the reconciliation's scope (their deposits must be refunded at void time — follow-up).
### Verification
- ✅ `cargo test --workspace`: **667 passed, 0 failed** (incl. new `crates/rp-edge/tests/order_deposits.rs` — cash deposit tracking, all deposit guards, refund/apply lifecycle, card authorize + refund through the mock provider, reconciliation totals — plus `order_deposits_over_http` in `crates/rp-edge/src/http/tests.rs`: 401 without session, take 200, over-deposit 400, open-orders balance due, refund, reconciliation). `rp-ar` unit tests for totals/validation/reconciliation.
- ✅ `cargo fmt --check` clean, `cargo clippy --workspace --all-targets` clean (0 warnings).
- ✅ `npm run build` (tsc + vite) clean in `apps/pos-desktop`.
- ⚠️ Tauri invoke path NOT verified in this VM (missing gdk-3.0, as before); no new Tauri commands — deposits are HTTP-only. Visual eyeball of the Deposits screen still needs Kiel's rebuild + glance.

## Slow-moving stock and inventory turns — ✅ DONE Dec 2, 2026 (branch `muse/slow-moving-stock`, unmerged)
### Scope
- Decompile idea #13 (Wave 3, cloud job): dead-stock report + per-line inventory turns. Old app `FrmReportingSlowMovingStock` / `FrmReportingInventoryTurns`.
- Backend: new `crates/rp-reports/src/slow_stock.rs` — `slow_stock_report(pool, org, store, as_of, slow_months, dead_months, currency)`. Slow = last completed sale ≥ slow months ago (default 6), dead = ≥ dead months (default 12); a never-sold line counts from first stocking; returns do not reset the clock (only sales do); only lines with stock on hand appear. Turns = trailing-12-month COGS / average on-hand value (same value-at-dates definition as the KPI overall turns, per line), sorted slowest first; a stocked never-sold line turns 0. Summary counts/values + overall turns. Plain-text `render_text` + `render_slow_stock_csv` (slow-stock section only). All derived from the append-only inventory ledger + completed sale/return transactions — no migration, no new tables.
- Edge: `Edge::slow_stock_report` (`crates/rp-edge/src/bi.rs`); `GET /bi/slow-stock?store_id=&as_of=&slow_months=&dead_months=&format=json|csv` on the reports gate (`crates/rp-edge/src/http/bi.rs`, route in `http/mod.rs`). Bad months / inverted thresholds are 400s (validated in the handler; the report's own validation is the backstop).
- Frontend: new "Slow-moving stock" tab in Reports (`ReportsScreen.tsx` + `backofficeApi.ts`/`backofficeTypes.ts`): as-of date + slow/dead month inputs, summary line, dead & slow table, all-stocked-lines turns table (slowest first), CSV download.
- Deliberately NOT done: the daily price exception report (#18) — not started, no branch, no files.
### Verification
- ✅ `cargo test --workspace --no-fail-fast`: **660 passed, 0 failed** (656 on main + 4 new: 3 in `rp-reports/src/slow_stock.rs`, 1 HTTP `bi_slow_stock_over_http` in `crates/rp-edge/src/http/tests.rs` — real router: dead line classified, turns 0.5x on the sold line, CSV download, 400s on bad params, 401 unauthenticated). Run with `CARGO_INCREMENTAL=0` (see quota note).
- ✅ `npm run build` (tsc + vite) clean in `apps/pos-desktop`.
- ✅ `cargo fmt --check` clean. `cargo clippy -p rp-reports --all-targets` and `-p rp-edge --lib` clean (one `too_many_arguments` on a test helper fixed with the codebase-standard `#[allow]`; the only remaining warnings are the 3 pre-existing workspace manifest unused-dependency warnings). Workspace-wide `clippy --all-targets` was NOT run — see quota note.
- ⚠️ Disk-quota incident during verification: the full suite first failed with `Disk quota exceeded (os error 122)` / lld SIGBUS on 4 test binaries (device shows 47G free — it is a user quota, not a full disk). Freed 15.4 GiB with `cargo clean` in this tree only + 0.9 GiB by deleting `~/.cargo/registry/src` (re-extracted from cache on demand); the suite then passed with `CARGO_INCREMENTAL=0`. The main tree `~/workspace/decor-pos/target/` is ~209G by `du` (overcounts hardlinks; ~66G real per the earlier note) and the Wave 2 signature tree holds 20G — both untouched per instructions, but they are the quota pressure. No live-server smoke test was run (the HTTP test covers the real router end to end).

## Release `v1.5.0` — ✅ SHIPPED Dec 3, 2026
- Merged all nine Wave 1–3 features since v1.4.4: PR #2 price-list matrix, PR #3 physical inventory count, PR #5 barcode labels (rebased; #4 closed as superseded), PR #6 spiffs and commission, PR #7 finance charges, PR #8 signature capture, PR #9 real till close-out, PR #10 order deposits, PR #11 slow-moving stock. Migration renumbering at merge: physical count kept 0024, signature 0025, spiffs 0026, finance charges 0027, till close-out 0028, order deposits 0029; next free 0030.
- Version bump `muse/release-v1.5.0` (`bcc51324`, 11 files, 713 workspace tests green), merged as PR #12 (main `9c6a052`).
- Tagged `v1.5.0` at `9c6a052`:
  - CI on 9c6a052: **9/9 checks green** before tagging (test, coverage-gate, lint & typecheck, build-frontend, build-windows, build-linux, integration tests, end-to-end tests, build-artifacts).
  - Release run #24: build-windows, build-linux, publish — all 6 assets uploaded 1:13 PM MST by github-actions[bot].
- Published GitHub Release: `https://github.com/kielforeman-collab/rust-pos/releases/tag/v1.5.0`
  - `Decor.POS_1.5.0_x64-setup.exe` (8.1 MB) — Windows NSIS installer
  - `Decor.POS_1.5.0_x64_en-US.msi` (11.8 MB) — Windows MSI installer
  - `df-server-v1.5.0-windows-x86_64.exe` (27.4 MB) — Windows server binary
  - `Decor.POS-1.5.0-1.x86_64.rpm` (13.1 MB) — Linux RPM package
  - `Decor.POS_1.5.0_amd64.AppImage` (87.0 MB) — Linux AppImage
  - `df-server-v1.5.0-linux-x86_64` (32.6 MB) — Linux server binary

## Wave 4 — promotional pricing, invoice history search + technical notes, credit-hold report — ✅ DONE Dec 11, 2026 (local, unpushed)

Scope (decompile ideas #5, #7, #16), built on the renamed tree (main `1af97fa`, PR #14 merge):

- **Promotional pricing (#5)** — migration `0030_promotions` (SQLite + Postgres). A promotion has a name, exactly one scope (a product, or a free-text product category), exactly one value (promo price, or % off), start/end dates (inclusive), and an active flag. Applied at the pricing choke point (`price_lines`), so checkout, preview, quotes, layaways, and portal reorder all see it; returns keep the original price. Final unit price is `min(matrix/level price, promo candidate)` — a promo never raises a price above the customer's level price, and % off is computed off list (no stacking on Gold/WS/Platinum). Lowest matching candidate wins. CRUD under the `PricingManage` gate (`GET/POST /pricing/promotions`, `POST /pricing/promotions/{id}`, `POST /pricing/promotions/{id}/end`); Promotions tab in Products next to Pricing rules, with Active/Upcoming/Expired/Ended status and an End button.
- **Invoice history search + technical notes (#7)** — migration `0031_invoice_notes` (SQLite + Postgres) plus `transactions(store_id, customer_id)` / `(store_id, doc_number)` search indexes. Store-wide search (`GET /pos/transactions/search`, PosCheckout gate): free-form text across doc number, job, PO, customer fields, line descriptions, product SKU/name/UPC; filters for customer, date range, amount range, doc type, status (defaults sale+return/completed, `any` overrides); paginated with total. Technical notes are append-only rows on the invoice (`GET|POST /pos/transactions/{id}/notes`, author from the session, never the body), embedded in the invoice payload; they never change totals and never print on the customer copy (print-hidden section only). New Invoice history screen (sidebar, Point of sale) with filter bar, pagination, Reprint, and Notes.
- **Credit-hold report (#16 gap)** — the hold flag, till warning, charge block, and Manager/Admin edit already existed and were re-verified, not rebuilt. Added the missing report: `rp-reports` credit-hold report starting from held customers (zero/no-entry/credit-balance holds included), ledger-sum balance (Accounts-screen semantics) plus allocation-aware overdue/aging/oldest-due, `GET /bi/credit-hold` (+CSV) under `ReportView`, Credit hold tab in Reports. No hold-since/reason (no such columns; none added).

### Verification
- `cargo fmt --check` clean; `cargo check --workspace` clean; clippy `--workspace --all-targets -D warnings` clean (see run log in the Wave 4 report).
- New tests: promotions DB 3/3, promotions edge/HTTP 6/6 (active/expired/future, category, lowest-wins, promo-vs-Gold both ways, RBAC); invoice search DB 6/6, search+notes HTTP 1/1 (filters, pagination, note round-trip, totals unchanged, RBAC); credit-hold report 2/2 + HTTP 1/1 (inclusion/exclusion, allocated payment, RBAC). Neighbours: edge_checkout 10/10, price_list_matrix 10/10, sale_signature 4/4, migrate_schema + migration idempotence 1/1 each, rp-ar account 7/7, hold charge rejection 1/1, customer-setup RBAC 1/1.
- pos-desktop `npm run build` clean.
- Not verified: PostgreSQL migrations/search SQL not run against a live PG instance (mirrors SQLite patterns); new UI not exercised in a live browser/Tauri session (build + types only); full workspace suite not run in this VM (quota — per-crate batches instead; the 2 pos-desktop keychain tests remain VM-only environmental failures).
- Next free migration: `0032`. Push/PR not done — branch suggestion `muse/wave-4`, Kiel merges.
