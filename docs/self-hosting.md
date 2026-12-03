# Self-Hosting decor-pos (v1.5.0)

One-command stack, single-binary mode, and Kubernetes. Read
`docs/security-review-v1.0.md` first, and `docs/auth.md` for the
Phase 7 auth gate: since v1.1 every `df-api` / `df-server hq` route
except `/health`, `/api-docs/openapi.json`, `GET /setup` and the auth
login endpoints requires a `Bearer dfp_...` session token (no default
password exists; create the first admin on the head office setup
page at `http://localhost:3000/setup` after `docker compose up`, or
in the POS GUI on first run — open the POS at
`http://localhost:1420` and fill in the "Create your admin account"
form — or, as the alternative, `df-server users create-admin`). This
stack is for a trusted local network or a VPN, never the open
internet without a reverse proxy in front.

## What runs in v1.2

| Component | Status in v1.2 |
|---|---|
| `edge` — `df-server edge` (SQLite) | Working: counter POS, portal, BOPIS, sync outbox |
| `hq` — `df-server hq` (PostgreSQL) | Working: connects to the Postgres service named by `--db` / `DATABASE_URL`, applies pending migrations on start, then serves the `df-api` router — with the same Phase 7 auth gate — on `--listen` (default `127.0.0.1:3000`, `0.0.0.0:3000` in compose). First run: open `http://localhost:3000/setup` and create the admin in the browser. The old standalone `api` service (`df-api` against the edge SQLite file) is gone from this stack — port 3000 now belongs to HQ; the `df-api` binary still exists for standalone use. `df-server migrate schema` applies migrations standalone (idempotent; a second run reports `already_up_to_date`). PostgreSQL round-trip: see Validation status below. |
| `postgres` — PostgreSQL 16 | Working as the HQ database (see `hq` above). |
| `standalone` / `worker` | Not implemented (`df-server <mode>` exits 2) |

## What's new in v1.2.8 / v1.5.0

- **Customer Setup (v1.2.6):** create & edit customers in the POS with
  full address (street, city, province, postal code) and notes, plus
  quick customer creation right from the register.
- **Lossless vendor import (v1.2.8):** the GUI product import reads
  Benjamin Moore price lists and the Bennett sundries catalog (`.xls`,
  `.xlsx`, or `.csv`) in the browser — nothing is uploaded. Bennett
  rows with no list price get one derived as dealer cost × 2.4 in
  integer cents; roller names, UPCs, sizes, and every extra source
  column (surface type, length, pile, box qty, case cost, MSRP, MAP,
  French text) are preserved. The import screen now also lets you set
  the markup per file and optionally refresh product type / UOM from
  the file's Size column on re-import, and single products can be
  created or edited one at a time.
- **Live Admin store currency (v1.2.7):** the store row in Admin →
  Store & tax is the currency source of truth — checkout, AR, portal,
  BI, pricing, tinting, CRM, and surcharges all price in it, and
  switching CAD ↔ USD takes effect immediately with no restart. A
  first-run store setup prompt (name, country/province tax preset,
  currency) appears for an Admin on a fresh install.
- **Head office easy setup:** `docker compose up` now starts the
  head office server too (`hq` service on port 3000, against the
  Postgres service; the old standalone `api` service is gone from
  the stack). First run: open `http://localhost:3000/setup` and
  create the admin account in the browser — no UUIDs to type, no
  `migrate schema` / `users create-admin` CLI steps. The setup page
  only offers the form while no user exists yet; afterwards it says
  setup is already complete.
- **Gennex tinting at 32 shots/fl oz (v1.5.0):** colorant shots
  corrected from 48 to 32 per fl oz across the catalog, the tint
  modal, ticket lines, and printed invoices.

## 1-command Docker Compose

Requirements: Docker Engine + Compose v2, 2 GB RAM, ports 8080 and
3000 free.

```sh
# Windows PowerShell (run from the repo root):
.\setup.ps1
# Linux / macOS:
./setup.sh
# Both generate .env from .env.example with fresh STORE_ID / ORG_ID
# UUIDs and a random POSTGRES_PASSWORD, and print the password once —
# save it. They refuse to overwrite an existing .env. Copying
# .env.example by hand and editing the UUIDs yourself also works.
# Never commit a real .env.
docker compose up --build -d
curl -s http://localhost:8080/health   # edge
curl -s http://localhost:3000/health   # hq
curl -s http://localhost:3000/api-docs/openapi.json | head -c 400
```

Then create the head office admin — open
`http://localhost:3000/setup` in a browser and fill in the form
(email, display name, password). That is the whole HQ setup: the
stack already generated the UUIDs and the Postgres password, HQ
already applied the migrations on start, and the setup page only
works while no user exists yet — once an admin is created it says
so instead of offering the form. No UUIDs to type, no `migrate
schema` / `users create-admin` CLI steps.

### Create the first admin (GUI, first run)

The counter POS has the same first-run form for the **store**
database. With the stack up, start the counter POS and open it in
a browser:

```sh
cd apps/pos-desktop
npm install   # first time only
npm run dev   # serves the POS on http://localhost:1420
```

Open `http://localhost:1420`. On a fresh install (no users yet) the
sign-in screen is replaced by a **"Create your admin account"**
form — email, display name, password — and the new admin is signed
straight in, no second step. Once any user exists the normal
sign-in screen appears instead. An Admin signing into a store that
still has no name or tax jurisdiction also gets a **"Set up your
store"** prompt (store name, country/province tax preset, currency)
— the same fields live in Admin → Store & tax afterwards.

Alternative (CLI, e.g. headless): create the admin with
`df-server users create-admin` — see the HQ section below for the
exact command. `create-admin` refuses when an admin already exists
for the org (unless `--force` is passed and confirmed). The same
refusal applies to the setup page: a second setup is a 409 and
creates nothing.

Stop with `docker compose down` (volumes kept) or
`docker compose down -v` (deletes the SQLite database and Postgres
data).

### What you get

- Edge POS API on `http://localhost:8080` — checkout, tills, holds,
  portal, BOPIS, sync. Try a price preview:
  `POST /pos/carts/price-preview` (see the OpenAPI doc on the API
  service for the full route list).
- HQ server on `http://localhost:3000` — `/health`,
  `/api-docs/openapi.json`, the Phase 2–4 admin reads
  (`/api/v1/crm/activities`, `/api/v1/deliveries/dispatch`,
  `/api/v1/edi/documents`, …), and the first-run setup page at
  `/setup`.
- The edge database is a SQLite file in the `edgedata` volume
  (`/data/edge.db` in the container). Back it up by copying the
  volume or running `docker compose cp edge:/data/edge.db ./` — or
  from the desktop app in Admin → Database backups (on-demand backup
  & restore, plus a daily 03:00 UTC scheduled backup; the newest 14
  are kept). Each finished backup is also copied off-machine when a
  replication target is configured (see `DF_BACKUP_REPLICA_PATH` /
  `DF_BACKUP_S3_*` below) — the copy is SHA-256-verified and pruned
  to the same 14, and the last attempt is shown in Admin → Backups.

## Environment variables

| Variable | Service | Default | Notes |
|---|---|---|---|
| `STORE_ID` | edge, api | *(required)* | UUID of the store the edge serves |
| `ORG_ID` | edge, api | *(required)* | UUID of the organization |
| `STORE_NAME` | edge | `Decor POS Store` | Shown on receipts |
| `CURRENCY` | edge | `CAD` | `USD` or `CAD` — the Admin → Store & tax currency is the source of truth; the counter UI sends amounts in the store currency, and switching CAD ↔ USD takes effect immediately |
| `COUNTRY` | edge | `CA` | `US` or `CA` — the store's country, seeded into the store row on first boot; tax prices from it |
| `REGION` | edge | `BC` | Province/state code, e.g. `BC` — seeded with `COUNTRY`; `CA`/`BC` = GST 5% + PST 7% |
| `DATABASE_URL` | hq, migrate schema | *(none — `--db` or this is required)* | sqlx URL for the HQ database: `postgres://<user>:<password>@<host>:<port>/<database>` or `sqlite:<path>`. `--db` wins when both are set. In the compose stack this is built from `POSTGRES_USER` / `POSTGRES_PASSWORD` / `POSTGRES_DB` — no separate value to set. Never commit a real URL; never log one (startup logs show the redacted form `postgres://***@host:5432/db`). |
| `POSTGRES_USER` / `POSTGRES_PASSWORD` / `POSTGRES_DB` | postgres | `decor` / *(required)* / `decorpos` | The HQ database credentials; `DATABASE_URL` is built from these. |
| `DF_TERMINAL_PROVIDER`, `DF_STRIPE_SECRET_KEY` / `STRIPE_API_KEY`, `STRIPE_TERMINAL_LOCATION_ID`, `DF_TERMINAL_READER_ID` | edge | *(empty)* | Env-only; empty provider = mock terminal. Set `DF_TERMINAL_PROVIDER=stripe` with a secret key + location for live Stripe Terminal (create PaymentIntent → reader processes it → capture); set `DF_TERMINAL_PROVIDER=moneris` for live Moneris Go / Cloud (see the `DF_MONERIS_*` row below) |
| `DF_MONERIS_STORE_ID`, `DF_MONERIS_API_TOKEN`, `DF_MONERIS_ENVIRONMENT`, `DF_MONERIS_TERMINAL_ID`, `DF_MONERIS_IST_CONFIG_CODE`, `DF_MONERIS_API_BASE_URL` | edge | *(empty)* | Env-only; Moneris Go / Cloud adapter (post-v1.5.0 roadmap item 5). `DF_MONERIS_ENVIRONMENT` is `test` (default) or `prod`; `DF_MONERIS_TERMINAL_ID` optional (cloud terminal id); `DF_MONERIS_IST_CONFIG_CODE` is the ist config code the Moneris Go API requires; `DF_MONERIS_API_BASE_URL` overrides the test/prod base URL. Missing store id or API token = `NotConfigured` and the provider falls back to mock with a loud warning. **UNVERIFIED LIVE** — no Moneris credentials or hardware exist yet, so no real transaction has run through it; see plan.md item 5 for what Kiel must provide. |
| `DF_POD_PHOTO_DIR` | edge | `./pod-photos` | Directory POD photos are stored in (content-addressed files, `<delivery-id>/<sha256>.<ext>`). Mobile PODs upload the photo here first, then record the stored reference. |
| `DF_TYPST_BIN` | edge | *(empty)* | Path to a `typst` binary for monthly-statement PDFs. The image does not bundle Typst — mount one or run `statements` on the host |
| `DF_HQ_URL` / `DF_HQ_TOKEN` | edge | *(empty)* | Remote HQ base URL (e.g. `https://hq.example.com`) and store-scoped `dfs_` service token (minted via `df-server tokens create`). When set, `df-server edge` pushes deltas to HQ instead of in-memory `MemoryHq`. |
| `DF_SYNC_INTERVAL_SECS` | edge | `30` | Background HQ sync interval in seconds when `DF_HQ_URL` is configured (`0` disables timer). |
| `DF_CORS_ORIGINS` | edge, hq | *(empty — fail closed)* | Comma-separated exact allowed browser origins (e.g. `https://pos.example.com`). Wildcard `*` is rejected. |
| `DF_AUTH_RATE_LIMIT_MAX` / `DF_AUTH_RATE_LIMIT_WINDOW_SECS` | edge, hq | `20` / `60` | Per-client-IP auth endpoint rate limit (`0` disables). Returns `429` + `Retry-After` before Argon2id runs. |
| `DF_MAX_BODY_BYTES` | edge, hq | `4194304` (4 MiB) | Maximum HTTP request body size. |
| `DF_TRUST_PROXY_HEADERS` | edge, hq | `false` | Set `true` only behind a trusted TLS/mTLS reverse proxy that overwrites `X-Forwarded-For`. |
| `DF_COOKIE_SECURE` | edge, hq | `false` | Set `true` ONLY behind a TLS reverse proxy serving the POS over HTTPS: adds the `Secure` flag to the session + CSRF cookies. Over plain HTTP the cookies are never sent back — login looks successful and every later request 401s. |
| `DF_BACKUP_REPLICA_PATH` | edge | *(empty)* | Directory to copy each finished backup to (a mounted NAS share / network path, e.g. `\\nas\decor-pos-backups` or `/mnt/nas/decor-pos-backups`). The copy is SHA-256-verified and pruned to the newest 14, like local backups. Replication is best-effort and never fails the local backup; the last attempt is shown in Admin → Backups and in the daily job's run message. |
| `DF_BACKUP_S3_ENDPOINT` / `DF_BACKUP_S3_BUCKET` / `DF_BACKUP_S3_ACCESS_KEY` / `DF_BACKUP_S3_SECRET_KEY` | edge | *(empty)* | S3-compatible off-machine target (AWS S3, Cloudflare R2, Backblaze B2 S3 API, MinIO): all four must be set or none — a partial set is a recorded config error, not a silent skip. The object is PUT with a SigV4 signature, GET back and SHA-256-verified, and stale objects are pruned to the newest 14. Optional: `DF_BACKUP_S3_REGION` (default `us-east-1`), `DF_BACKUP_S3_PREFIX` (default `decor-pos-backups/`), `DF_BACKUP_S3_PATH_STYLE` (default `true`; `false` = virtual-host style). No account is created by the POS — bring your own bucket + keys. |

## Volumes & ports

| Volume / port | Purpose |
|---|---|
| `edgedata` → `/data` | Edge SQLite database (`edge.db`) — the store's durable state. |
| `pgdata` → `/var/lib/postgresql/data` | Postgres data — the HQ database. |
| `8080` (edge), `3000` (hq) | Host-mapped HTTP. Postgres is bound to `127.0.0.1:5432` only. |

## Single binary (no Docker)

```sh
cargo build --release --locked -p df-server -p df-api
./target/release/df-server edge --db sqlite:edge.db \
  --store-id <uuid> --org-id <uuid> --listen 127.0.0.1:8080 \
  --currency CAD --country CA --region BC
./target/release/df-api --db sqlite:edge.db \
  --org-id <uuid> --store-id <uuid> --listen 127.0.0.1:3000
```

`df-server edge` creates and migrates the SQLite database on open.
`df-api` runs no migrations — the database must already exist.

`--currency` / `--country` / `--region` are the values seeded into
the store row on first boot (`--country CA --region BC` = GST 5% +
PST 7% for this store); the seed never overwrites an existing row,
so changing them later means fixing the store row, not re-running
the edge. Omit `--country` / `--region` and the seed leaves the
jurisdiction blank — tax then prices as 0 (the edge prints a
warning on first boot in that case).

### Local PostgreSQL (dev)

On Ubuntu, the dev VM provisions PostgreSQL 16 from apt (verified
Nov 26, 2026 — no workaround was needed despite an earlier apt
issue):

```sh
apt-get update
DEBIAN_FRONTEND=noninteractive apt-get install -y postgresql-16
pg_ctlcluster 16 main start
# as the postgres superuser:
CREATE ROLE decorpos LOGIN PASSWORD '<password>' CREATEDB;
CREATE DATABASE decorpos_hq OWNER decorpos;
```

Connection URL shape: `postgres://decorpos:<password>@127.0.0.1:5432/decorpos_hq`
(never commit a real password; the round-trip tests read the URL
from an env/file outside the repo and skip cleanly when no live
Postgres is reachable).

### HQ against PostgreSQL

**Compose path (recommended):** the `hq` service is already in
`docker-compose.yml` — `./setup.sh` (or `setup.ps1`), then
`docker compose up --build -d`, then open
`http://localhost:3000/setup` and create the admin in the browser.
No UUIDs to type, no CLI steps: migrations run on HQ start.

**Manual alternative (single binary):**

```sh
# 1. Apply the schema (first run only; a second run is a no-op).
export DATABASE_URL='postgres://decor:<password>@127.0.0.1:5432/decorpos'
./target/release/df-server migrate schema
# → {"database": "postgres://***@127.0.0.1:5432/decorpos", "dialect": "postgres",
#    "status": "migrated", "newly_applied": [1, 2, ...], "applied": [1, 2, ...]}

# 2. Create the first admin (migrations run first, so this also works
#    on a fresh database; password from DF_USERS_PASSWORD or stdin).
export DF_USERS_PASSWORD='correct horse battery staple'
./target/release/df-server users create-admin --db "$DATABASE_URL" \
  --org-id <uuid> --email admin@example.invalid --display-name "Admin"

# 3. Start HQ. --db wins over DATABASE_URL when both are set.
./target/release/df-server hq --db "$DATABASE_URL" \
  --org-id <uuid> --listen 127.0.0.1:3000
curl -s http://127.0.0.1:3000/health   # {"status":"ok","version":"1.5.0"}
```

`df-server hq` logs the redacted database URL, how many migrations
are applied (and how many this start applied), then the listen
address — plus the first-run setup URL. Instead of step 2 above,
the admin can be created in the browser at
`http://127.0.0.1:3000/setup` once HQ is running. Admin routes require a `Bearer dfp_...` token from
`POST /api/v1/auth/login` — see `docs/auth.md` §7 for the full
bootstrap and the role → route matrix.

## Helm (Kubernetes)

A skeleton chart is in `deploy/helm/decor-pos/` (edge + API
Deployments/Services, shared PVC, optional PostgreSQL
StatefulSet). It is a skeleton: values are placeholders and the
Services are `ClusterIP` only — no Ingress is defined, deliberately,
because v1.0 had no authentication — since v1.1 the Phase 7 gate
(see `docs/auth.md`) applies, so an Ingress still needs TLS plus
the Bearer-token flow, not open access.

```sh
# Build and push the image first (the chart references it by
# image.repository / image.tag in values.yaml):
docker build -t my-registry/decor-pos:1.0.0 .
docker push my-registry/decor-pos:1.0.0

helm install decor-pos deploy/helm/decor-pos \
  --set image.repository=my-registry/decor-pos \
  --set image.tag=1.0.0 \
  --set store.id=<store-uuid> \
  --set store.orgId=<org-uuid> \
  --set postgres.password=<long-random-password>

kubectl -n default port-forward svc/decor-pos-edge 8080:8080
curl -s http://localhost:8080/health
```

Caveats:

- Edge and API share one `ReadWriteOnce` PVC. Both pods must land
  on the same node; for multi-node clusters use a `ReadWriteMany`
  storage class or pin the pods with affinity.
- One edge replica only — the SQLite file is local to the pod.
- Set `postgres.enabled=false` to skip the PostgreSQL StatefulSet
  (only when HQ is not used).

## Validation status (honest)

What was actually run in the v1.0 VM, and what was not:

- ✅ `cargo build --release --locked -p df-server -p df-api`
  succeeds; both binaries run and answer `GET /health` (the dev
  path `df-server edge` + HTTP checks are exercised by the workspace
  test suite).
- ✅ `docker-compose.yml`, Helm `Chart.yaml`/`values.yaml` parse as
  YAML (checked with Python `yaml.safe_load`). Helm templates were
  reviewed by hand; `helm template` was **not** run (no Helm binary
  in the VM) and `helm lint` was **not** run.
- ❌ `docker build` was **not** run — no Docker daemon exists in
  this VM (`docker: command not found`). The Dockerfile's build
  commands are exactly the `cargo build --release --locked` command
  validated above, but the image itself (base-image tags
  `rust:1.99-bookworm`, `debian:bookworm-slim`, the `curl` install,
  the non-root user, the healthcheck) is **unverified until run on
  a machine with Docker**.
- ❌ `docker compose up` was **not** run (no daemon). The stack is
  validated by review + YAML parse only.
- ⚠️ Base-image tag `rust:1.99-bookworm` assumes that tag exists on
  Docker Hub; if it does not, use the closest newer
  `rust:<version>-bookworm` tag (the code needs ≥ 1.88 for
  let-chains).

### v1.2 additions (HQ mode)

- ✅ `df-server migrate schema` verified against SQLite: first run
  applies migrations 1–12 (0008 does not exist) and reports them;
  second run exits 0 with `"status": "already_up_to_date"` and no
  changes. Covered by `crates/df-server/tests/migrate_schema.rs`
  (also covers the `DATABASE_URL` fallback).
- ✅ `df-server hq` verified against SQLite: starts, migrates,
  answers `/health` with `{"status":"ok","version":"1.5.0"}`,
  returns 401 on an admin route without a token (the Phase 7 gate
  is live on HQ), and 200 with a real admin session
  (`POST /api/v1/auth/login` → `Bearer dfp_...`). Covered by
  `crates/df-server/tests/hq_mode.rs`.
- ✅ Live-Postgres round-trip (PostgreSQL 16.15, local apt install —
  see "Local PostgreSQL (dev)" below): `df-server migrate schema`
  applies 12 migrations `[1,2,3,4,5,6,7,9,10,11,12,13]` (0008 does
  not exist), second run `already_up_to_date`; `df-server hq`
  answers `/health` 200 `{"status":"ok","version":"1.5.0"}` and
  401s protected routes without a token; edge (SQLite) cash sale
  2 gal (grand 173.2088) + charge sale 1 gal (grand 86.6044) pushed
  via HTTP ingest `POST /api/v1/sync/ingest` (`applied=5
  duplicates=0`) → HQ inventory −3 (edge −3), HQ AR 86.6044 (edge
  86.6044); replay `applied=0 duplicates=5`, figures unchanged.
  Covered by `crates/df-server/tests/postgres_hq_round_trip.rs`
  (4/4, skips cleanly with a printed reason when no live Postgres
  is reachable). The blocker found during this phase is fixed:
  `payments.authorization` is a reserved word in PostgreSQL, so
  the column is quoted (`"authorization"`) in the Postgres
  migration and the repo INSERT.
- ✅ Postgres parity (Phase 8): sqlx 0.8.6's `Any` driver does NOT
  rewrite `?` → `$N` (it reaches Postgres literally, where `?` is
  the JSONB operator) and cannot bind/decode native PG types — so
  all queries now use `$N` placeholders and the Postgres
  migrations use TEXT columns with the same encoding SQLite
  already uses (ids hyphenated, money exact decimal strings,
  timestamps RFC 3339, JSON verbatim). Native PG types
  (UUID/NUMERIC/TIMESTAMPTZ) remain a future data-layer phase, not
  a silent regression: the logical schema is identical.
- ✅ Full workspace suite: 565 passed, 0 failed; fmt + clippy clean.
