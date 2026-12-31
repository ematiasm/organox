# organox

Single-tenant business management for an SMB: catalog, stock, POS sales, purchases and purchase orders, expenses, payroll, customer and supplier accounts, and wallets.

Built as a **Rust** backend (Axum + SQLx + PostgreSQL) serving a static **SvelteKit 3 / Svelte 5 / TypeScript 6 / Tailwind v4** SPA from a single origin — no separate frontend server, no CORS.

See [CONTRIBUTING.md](CONTRIBUTING.md) for issue/PR workflow and [AGENTS.md](AGENTS.md) for repository conventions. The architecture, the behaviour of every feature, the decisions behind them and the operational runbooks are documented from [docs/README.md](docs/README.md).

## Quick start

**Requirements:** Rust (pinned by `rust-toolchain.toml`), Node.js + npm (CI/Docker use Node 26), Docker + Docker Compose. `sqlx-cli` is only needed when adding new migrations or updating `.sqlx/`.

```bash
cp .env.example .env          # adjust if needed
npm --prefix frontend install # first time only
make dev                      # Postgres + migrations + backend (:3000) + Vite HMR (:5173)
```

Open **http://localhost:5173** (Vite proxies `/api` to `:3000` so `SameSite=Strict` cookies work on one origin). On an empty database, the app redirects to `/setup` to create the initial `owner` account. For a repeatable local account, set `DEV_PASSWORD` (12+ chars) in `.env` and run `make dev-user` (see [docs/auth.md](docs/auth.md)).

The business profile (trade name, legal name, address, phone, contact email, tax ID, optional PDF document footer, and bank name, account/CBU or alias, account holder and note) is collected optionally at first-run `/setup` and can be edited later in **System → Business**; see [docs/business-profile.md](docs/business-profile.md). It is owner-only: bank data is never shown to managers. The one exception is the logo: the owner uploads or removes it in the same tab (`PUT`/`DELETE /api/v1/business-profile/logo`, `multipart/form-data`), any authenticated user may `GET` it (bytes with a strong `ETag` and `Cache-Control: private`, `304` when current, `204` empty when none is stored), and the profile JSON reports only `has_logo`, never the bytes. The image lives as `bytea` in `business_profile` (512 KiB cap, PNG/JPEG/WebP detected from magic bytes, SVG rejected), so it rides the existing `pg_dump` backup with no filesystem volume.

To test the single-server production build locally:

```bash
npm --prefix frontend run build && cargo run   # http://localhost:3000
```

## Daily commands

Run `make help` to list all development shortcuts:

| Command | What it does |
|---|---|
| `make dev` | Starts Postgres, applies pending migrations, and runs backend (`:3000`) + Vite (`:5173`) in one terminal |
| `make check` | Fast pre-commit gate matching CI (no browser): fmt check, offline clippy + Rust tests, frontend unit tests, `svelte-check`, and `vite build` |
| `make e2e` | Runs the full browser E2E suite in an ephemeral Postgres DB (`PROBE=smoke` or `PROBE=drawer` for a single target) |
| `make fmt` | Formats Rust code (`cargo fmt --all`) |
| `make migrate` | Applies pending migrations via `src/bin/migrate.rs` |
| `make db-reset` | Wipes and recreates the dev database (asks for confirmation) |
| `make dev-user` | Creates or resets the dev user from `DEV_PASSWORD` in `.env` |
| `make prepare` | Regenerates `.sqlx/` offline query cache (commit after changing SQL) |
| `make fe-schema` | Regenerates `openapi.json` and `frontend/src/lib/api/schema.d.ts` |

## Testing

- **Fast gate (`make check`):** runs Rust unit + real-Postgres integration tests (`#[sqlx::test]`, compiled with `SQLX_OFFLINE=true`), frontend unit tests (`node --test`), `svelte-check`, and `vite build`. Requires Postgres running (`docker compose up -d --wait`).
- **Browser E2E (`make e2e`):** download Chromium once, then run the full suite or a single target:

```bash
npx --prefix frontend playwright install chromium
make e2e                  # all @playwright/test specs (*.spec.ts) + legacy probes (*.cjs)
make e2e PROBE=smoke      # single Playwright Test spec
make e2e PROBE=drawer     # single legacy probe
```

`scripts/e2e.sh` creates a throwaway database on the running Postgres instance, seeds an ephemeral owner, serves the built app on `:3001` (so it can run alongside `make dev`), and drops the database on exit — no manual credentials and no dev DB pollution. The same script runs on demand in GitHub Actions via `.github/workflows/e2e.yml` (`gh workflow run e2e.yml [-f probe=drawer]`).

## What it includes

- **Auth & security:** revocable DB sessions, `HttpOnly` + `SameSite=Strict` cookies, Argon2id, `owner`/`manager` RBAC, and per-account + per-IP login rate limiting (`429` + `Retry-After`).
- **Catalog & stock:** products and services, categories, product groups/variants with optional shared cost, shared price and shared category, SKU and barcode lookup, an append-only stock ledger (stock is always derived from the movement ledger, never stored), and auditable reversible stock adjustments (`ADJ-` / `AJ-`) for damage, expiration, loss and count corrections with frozen cost snapshots.
- **Sales & POS:** server-persisted cart with barcode scanning, split till payments, on-account checkout with credit limits and FIFO credit application, partial/full credit notes, and owner-configurable unpaid-sale price updates recorded as append-only debit notes (`DN-` / `ND-`).
- **Purchases & returns:** draft-to-complete purchase workspace, upfront wallet and on-account payments, partial/full purchase returns settling debt first and refunding wallets or supplier credit, and purchase orders (Pedidos) generated from stock min/max with preferred supplier, configurable fallback, confirmation/cancellation and 1:1 conversion into a linked purchase draft.
- **Accounts & wallets:** append-only customer receivables and supplier payables ledgers with unpaid-sale price updates and debit notes, `0–30` / `31–60` / `61–90` / `90+` aging reports, wallets, and payment methods.
- **Payroll (owner-only):** employee payroll profiles linked 1:1 to users, `PAY-XXXXXX` settlements with base pay plus manual additions/deductions, FIFO advance credit, split-tender employee payments, accrual-only voids, payment reversals, manager-redacted shared payment/wallet reads, and the consolidated outflows payroll block.
- **PDF documents:** on-demand embedded-Typst A4 and 80 mm thermal PDFs for all eleven documents (including debit notes and receipt price-update breakdowns) with public letterhead, English/Spanish localization, draft blocking, void/reversal watermarks, and browser Print/Download actions.

## API & schema

- Base path: `/api/v1` (plus `/healthz` for liveness and `/readyz` for DB readiness).
- Errors follow RFC 7807 (`application/problem+json`). Decimals serialize as strings (`"1500.50"`), never floats.
- Interactive OpenAPI 3.1 docs are served at **http://localhost:3000/api/v1/docs** when `APP_ENABLE_DOCS=true` (on in `.env.example`, off in production). The committed spec lives in [openapi.json](openapi.json).
- After changing any API type, run `make fe-schema` — never hand-edit `openapi.json` or `frontend/src/lib/api/schema.d.ts`.

```bash
curl -c jar.txt -X POST http://localhost:3000/api/v1/auth/login \
  -H 'content-type: application/json' \
  -d '{"username":"owner","password":"..."}'
curl -b jar.txt http://localhost:3000/api/v1/auth/me
```

## Architecture & conventions

| Path | Role |
|---|---|
| `src/` | Axum API modules (`auth`, `catalog`, `stock_adjustments`, `sales`, `credit_notes`, `debit_notes`, `purchases`, `purchase_orders`, `purchase_returns`, `customers`, `customer_accounts`, `suppliers`, `supplier_accounts`, `payments`, `payroll`, `ratelimit`, `accounts`) |
| `src/bin/` | Standalone CLIs: `migrate`, `create-user`, `openapi` |
| `migrations/` | Immutable versioned SQL migrations (embedded into `migrate` at build time) |
| `tests/` | Real-Postgres integration tests (`#[sqlx::test]` + in-memory Axum router) and compose/workflow guards |
| `frontend/` | SvelteKit static SPA (`src/routes/`, `src/lib/`, `playwright.config.ts`, `e2e/`) |
| `scripts/` | Local/CI helpers (`dev.sh`, `e2e.sh`) and production backup scripts (`backup.sh`, `restore-check.sh`, `install-timer.sh`) |
| `docs/` | Domain rules, architecture decisions, and runbooks |
| `.sqlx/` | Committed offline query cache (`SQLX_OFFLINE=true`) |

Key invariants:

- **No migrations on server startup:** `organox` never migrates on boot; `migrate` runs explicitly as a one-shot step (`scripts/dev.sh` locally, the `migrate` service in `compose.prod.yaml`).
- **Append-only ledgers:** stock, wallet movements, and account entries are never mutated in place — corrections are recorded as stock adjustments, returns, or reversals.
- **Single-origin SPA:** Axum serves `/api/v1/*`, `/healthz`, and `/readyz` first, then falls back to `frontend/build/index.html`.
- **Offline Rust builds:** CI builds with `SQLX_OFFLINE=true`; run `make prepare` whenever SQL macros change.

## Production deployment & backups

Development and production use separate compose files (`compose.yaml` runs Postgres only; `compose.prod.yaml` builds and runs `db`, one-shot `migrate`, and `app` with no published DB port) and separate env files: **`.env`** for development, **`.env.prod`** for production (both gitignored). Production publishes `:3003` by default (`APP_PORT`), so dev (`:3000`) and prod (`:3003`) can run side by side out of the box.

```bash
cp .env.prod.example .env.prod
# Set a URL-safe POSTGRES_PASSWORD (e.g. openssl rand -base64 32 | tr -d '/+=' | head -c 32)
# Keep APP_COOKIE_SECURE=false while serving over plain HTTP (LAN / Tailscale).

docker compose -f compose.prod.yaml --env-file .env.prod build
docker compose -f compose.prod.yaml --env-file .env.prod up -d
```

Verify with `docker compose -f compose.prod.yaml --env-file .env.prod ps -a` and `curl -i http://localhost:3003/readyz` (`204`), then open `http://<host-ip>:3003` to finish `/setup`. For updates, re-run the same `build` + `up -d` commands.

If the sole `owner` loses their password, reset it out of band:

```bash
docker compose -f compose.prod.yaml --env-file .env.prod exec app \
  create-user --username owner --display-name "Store Owner" --role owner --upsert
```

### Backups

```bash
scripts/install-timer.sh    # Linux: daily systemd user timer at 03:00
scripts/backup.sh           # dump and rotate now
scripts/restore-check.sh    # restore the latest dump into a scratch DB and verify invariants
```

See [docs/backup.md](docs/backup.md) for restore procedures, Postgres major-version upgrades, and offsite backup caveats.

## Design docs

- **Security:** [auth](docs/auth.md) · [ratelimit](docs/ratelimit.md)
- **Catalog & sales:** [catalog](docs/catalog.md) · [sales](docs/sales.md) · [credit-notes](docs/credit-notes.md)
- **Purchases:** [purchases & purchase orders](docs/purchases.md) · [purchase-returns](docs/purchase-returns.md)
- **Expenses:** [expenses](docs/expenses.md)
- **Payroll:** [payroll](docs/payroll.md)
- **Accounts & payments:** [customers](docs/customers.md) · [customer-accounts](docs/customer-accounts.md) · [suppliers](docs/suppliers.md) · [supplier-accounts](docs/supplier-accounts.md) · [payments](docs/payments.md)
- **Documents:** [pdf-documents](docs/pdf-documents.md)
- **Settings:** [business-profile](docs/business-profile.md)
- **Operations:** [backup](docs/backup.md)
