# organox

Business management for an SMB: stock and supplies.
Backend in Rust/Axum + PostgreSQL + sqlx. Single-tenant.

Work arrives as an issue, then a PR that links it. See
[CONTRIBUTING.md](CONTRIBUTING.md) for labels, commit shape and what a PR is
expected to prove.

## Requirements

- Stable Rust (pinned by `rust-toolchain.toml`)
- Docker + Docker Compose
- `sqlx-cli`: `cargo install sqlx-cli --no-default-features --features postgres,rustls`

## Getting started

```bash
cp .env.example .env      # adjust if needed
make db-up                # Postgres in Docker
make migrate              # apply migrations
make run                  # http://localhost:3000 (opens /setup on an empty DB)
```

On an empty database, opening `http://localhost:3000` redirects to `/setup` to
create the initial `owner` account from the browser. For manual testing,
`make dev-user` creates that account once and later resets its password instead
of forcing a new user per session; it reads `DEV_PASSWORD` (12 characters
minimum) from the same file, so the literal never enters the repository. See
`docs/auth.md`.

Quick check:

```bash
curl -i localhost:3000/healthz   # 204 - the process is alive
curl -i localhost:3000/readyz    # 204 - the DB responds
```

## Commands

`make help` lists everything. The important ones:

| Command | What it does |
|---|---|
| `make db-up` / `db-down` | Starts / stops Postgres (preserves data) |
| `make db-reset` | Recreates the DB from scratch (deletes data, asks for confirmation) |
| `make migrate` | Applies pending migrations |
| `make new-migration NAME=...` | Creates a reversible migration |
| `make create-user EMAIL=... ROLE=...` | Creates a user (prompts for a password without echo) |
| `make dev-user` | Creates or resets the development user from `DEV_PASSWORD` |
| `make prepare` | Regenerates `.sqlx/` (required when queries change) |
| `make fe-install` | Installs frontend dependencies |
| `make fe-dev` | Frontend with HMR on `:5173` (proxy `/api` → `:3000`) |
| `make fe-build` | Builds the frontend to `frontend/build` |
| `make fe-check` | Type-checks the frontend |
| `make fe-schema` | Regenerates TS types from OpenAPI |
| `make check` | `fmt` + `clippy -D warnings` + `test` + `fe-check` |
| `make backup` / `backup-check` | Dumps the deployment DB / proves the last dump restores |
| `make backup-install` | Installs the daily systemd timer (Linux) |

## Project structure

```
src/
  main.rs        startup: config, logging, DB, router, serve
  lib.rs         AppState and modules
  config.rs      typed configuration from the environment
  error.rs       AppError -> application/problem+json
  telemetry.rs   tracing (pretty in dev, json in prod)
  db.rs          connection pool and ping
  routes.rs      HTTP router (/healthz, /readyz, /api/v1)
  auth/
    model.rs      User, Role, PasswordHash, session TTLs
    validation.rs email and password rules
    password.rs   argon2id
    token.rs      session token and its SHA-256
    repository.rs auth SQL (the only place with queries)
    service.rs    use cases and policy
    extract.rs    AuthUser (the only way to identify the actor)
  catalog/
    model.rs      Product (cost, price, derived markup), ProductKind, MovementReason, movement sign
    validation.rs name, SKU, cost, price, markup, quantity
    repository.rs catalog SQL and stock calculation
    service.rs    rules: negative stock, service without stock, transaction
    handlers.rs   catalog endpoints
  customers/
    model.rs      Customer, is_active, credit_limit
    validation.rs name, document, email, phone, credit limit
    repository.rs customer SQL (with derived balance and available credit)
    service.rs    rules: unique document, open-position deactivation guard, honest page totals
    handlers.rs   customer endpoints
  customer_accounts/
    model.rs      CustomerAccountEntry, AccountPosition, AgingBuckets
    repository.rs append-only debt ledger, per-sale allocations, advisory locks, aging reads
    service.rs    rules: credit authorization, FIFO credit application, collections, refunds, adjustments
    handlers.rs   statement, receipts, credit refunds, adjustments and receivables endpoints
  payments/
    model.rs      Wallet, PaymentMethod, WalletMovementKind
    repository.rs wallet ledger SQL and derived balances
    service.rs    rules: manual movements, active methods and wallets
    handlers.rs   wallets and payment methods endpoints
  sales/
    model.rs      Sale, SaleItem, SaleStatus
    repository.rs sales SQL and transactional checkout (cash + on-account)
    service.rs    rules: one draft per cashier, non-saleable service, credit checkout
    handlers.rs   sales endpoints
  suppliers/
    model.rs      Supplier, is_active, credit_limit
    validation.rs name, document, email, phone, credit limit
    repository.rs supplier SQL (with derived balance and available credit)
    service.rs    rules: unique document, open-position deactivation guard, honest page totals
    handlers.rs   supplier endpoints
  supplier_accounts/
    model.rs      SupplierAccountEntry, SupplierAccountPosition, AgingBuckets
    repository.rs append-only payables ledger, per-purchase allocations, advisory locks, aging reads
    service.rs    rules: credit authorization, FIFO advance application, payments, refunds, adjustments
    handlers.rs   statement, payments, credit refunds, adjustments and payables endpoints
  purchases/
    model.rs      Purchase, PurchaseItem, PurchaseStatus
    repository.rs purchases SQL and transactional completion (stock + wallet + on-account)
    service.rs    rules: one draft per operator, active goods/supplier, cash + on-account completion
    handlers.rs   purchases endpoints
  purchase_returns/
    model.rs      PurchaseReturn, SurplusMode, frozen lines, remaining-capacity refund split
    repository.rs purchase returns SQL, stock check, debt cancellation, credit/wallet settlement
    service.rs    rules: linked-purchase ceiling, stock availability, idempotency
    handlers.rs   purchase-return endpoints
  credit_notes/
    model.rs      CreditNote, frozen lines, debt-first cash refund split
    repository.rs credit notes SQL and transactional writes
    service.rs    rules: returnable quantity, debt cancellation and atomicity
    handlers.rs   credit-note endpoints
  ratelimit/
    account.rs    failed attempts per account (Postgres)
    ip.rs         requests per IP (memory)
    middleware.rs applies the IP limit only to /auth/login
migrations/      versioned SQL migrations
src/bin/         CLI binaries (create-user, openapi, migrate)
src/openapi.rs   OpenAPI 3.1 spec generated from code
tests/           integration tests (in-memory Router + real DB)
scripts/         host operations: backup, restore check, timer install
docs/            design decisions
.sqlx/           query cache (committed: builds without a DB)

frontend/
  src/routes/
    +layout.svelte      root layout: ModeWatcher (system theme, manual toggle)
    +layout.ts          ssr = false, prerender = false (SPA)
    (app)/              every private screen, behind the session guard
      +layout.svelte    the single navigation rail
      +layout.ts        session guard: api.me(), 401 -> /login
      products/         product list, search, stock, create/edit drawer
      customers/        customer registry: search, balance column, edit & account drawer
      suppliers/        supplier registry: search, balance & credit limit columns, edit & account drawer
      receivables/      receivables aging report (0–30, 31–60, 61–90, 90+ days)
      payables/         payables aging report (0–30, 31–60, 61–90, 90+ days)
      operations/pos/   point of sale with barcode scanner and on-account checkout
      operations/purchases/  purchases draft workspace, cash + on-account completion and history
      operations/movements/  stock ledger history
      settings/payments/     wallets, payment methods and wallet movements
      users/            users (owner only)
    (app)/pos/          redirect -> /operations/pos
    login/              the first screen
  src/lib/
    money.ts             exact BigInt cent arithmetic and formatting
    api/client.ts        typed fetch wrapper, 401 -> /login, Retry-After
    api/schema.d.ts      generated from openapi.json (never hand-edited)
    components/app-shell.svelte  the rail: groups, expand, user menu
    components/ui/       shadcn-svelte primitives (vega, olive)
  vite.config.ts     Tailwind v4 plugin, adapter-static, /api dev proxy
```

## Project conventions

- Documentation and code are written in English; see `AGENTS.md` for the convention.
- Applied migrations are **immutable**. A schema change requires a new migration,
  never an edit to an earlier one.
- Every business route lives under `/api/v1`.
- One error type (`AppError`); internal details are logged, not serialized to
  the client.
- Timestamps: `TIMESTAMPTZ` in UTC. IDs: `uuid` (v7). Money: never `f64`.
- The app does **not** run migrations on startup: `make migrate` runs them.
- `/healthz` = liveness (process alive, does not touch the DB). `/readyz` =
  readiness (the DB responds).
- Building without a DB: `SQLX_OFFLINE=true cargo build` uses `.sqlx/`. If you
  change a query, run `make prepare`.
- **Stock is not stored; it is calculated** (the sum of `stock_movements`). The
  ledger is append-only: correct it with an adjustment, never by editing history.
- Decimals travel as **strings** in JSON, never as numbers: `"1500.50"`.
- **Rate limiting does not prohibit abuse; it bounds it.** 5 failures per account
  → a 5-minute lockout that expires on its own. A permanent lockout would let
  anyone lock out the owner by entering the wrong password.
- `X-Forwarded-For` is ignored: the TCP connection IP is used. Honoring it
  without a trusted proxy nullifies the IP limit.

## API

Base: `/api/v1`. Errors use `application/problem+json` (RFC 7807).

| Method | Route | Auth | Description |
|---|---|---|---|
| GET | `/setup/status` | — | `{needs_setup}` — whether the database has no users yet |
| POST | `/setup` | — | `{email, password}` → 201 initial `owner` + session cookie (`409` once any user exists) |
| POST | `/auth/login` | — | `{email, password}` → user + session cookie |
| POST | `/auth/logout` | session | Deletes the session in the DB |
| GET | `/auth/me` | session | Current user |
| POST | `/auth/password` | session | `{current_password, new_password}`; ends the other sessions |
| POST | `/users` | `owner` | `{email, password, role}` → 201 with id |
| GET | `/users` | `owner` | Every user, ordered by email |
| PUT | `/users/{id}/password` | `owner` | `{new_password}`; ends every session of that user |
| GET | `/products` | session | List with calculated stock (`?kind=&search=&include_inactive=`) |
| POST | `/products` | session | Create a product or service |
| GET | `/products/{id}` | session | Details with stock |
| PATCH | `/products/{id}` | session | Updates only the fields supplied |
| POST | `/products/{id}/deactivate` | session | Soft-deactivate, idempotent |
| GET | `/products/{id}/movements` | session | History, newest first |
| POST | `/products/{id}/movements` | session | Records a stock movement |
| GET | `/customers` | session | List (`?search=&include_inactive=&limit=&offset=`), ordered by name, with balance and available credit |
| POST | `/customers` | session | Create a customer (optional `credit_limit`) |
| GET | `/customers/{id}` | session | One customer with derived balance and available credit |
| PATCH | `/customers/{id}` | session | Updates only the fields supplied (`credit_limit: null` clears limit) |
| POST | `/customers/{id}/deactivate` | session | Soft-deactivate (refuses `409` while balance or unapplied credit is non-zero) |
| GET | `/customers/{id}/account` | session | Account statement (entries oldest first with running balance, position, open sales) |
| GET | `/customers/{id}/receipts` | session | Collection write log, newest first (`?limit=`) |
| POST | `/customers/{id}/receipts` | session | Collect money against the account with explicit per-sale allocations (`idempotency_key` optional) |
| POST | `/customers/{id}/credit-refunds` | session | Refund unapplied credit back through a wallet (`idempotency_key` optional) |
| GET | `/customers/{id}/adjustments` | session | Manual debt adjustments, newest first (`?limit=`) |
| POST | `/customers/{id}/adjustments` | session | Record a manual debt adjustment (`in` / `out`, never crosses below zero) |
| GET | `/accounts/receivables` | session | Open customer accounts with portfolio totals and aging buckets (`0-30`, `31-60`, `61-90`, `90+`) |
| POST | `/sales/draft` | session | Opens (or reuses) the cart |
| GET | `/sales/{id}` | session | Sale with server-calculated total |
| POST | `/sales/{id}/items` | session | Adds an item |
| PUT | `/sales/{id}/items/{product_id}` | session | Sets quantity (0 = remove) |
| DELETE | `/sales/{id}/items/{product_id}` | session | Removes an item |
| POST | `/sales/{id}/complete` | session | Completes checkout (payments + optional `on_account`), deducts stock, applies credit |
| POST | `/sales/{id}/cancel` | session | Cancels the draft |
| PUT | `/sales/{id}/customer` | session | Attaches or clears the draft's customer (`customer_id` or `null`) |
| GET | `/sales` | session | Completed sales |
| POST | `/sales/{id}/credit-notes` | session | Returns part or all of a charged sale; cancels debt first, then refunds cash |
| GET | `/sales/{id}/credit-notes` | session | Credits of a sale, with what is still returnable |
| GET | `/suppliers` | session | List (`?search=&include_inactive=&limit=&offset=`), ordered by name, with balance and available credit |
| POST | `/suppliers` | session | Create a supplier (optional `credit_limit`) |
| GET | `/suppliers/{id}` | session | One supplier with derived balance and available credit |
| PATCH | `/suppliers/{id}` | session | Updates only the fields supplied (`credit_limit: null` clears limit) |
| POST | `/suppliers/{id}/deactivate` | session | Soft-deactivate (refuses `409` while balance or unapplied credit is non-zero) |
| GET | `/suppliers/{id}/account` | session | Account statement (entries oldest first with running balance, position, open purchases) |
| GET | `/suppliers/{id}/payments` | session | Supplier payment write log, newest first (`?limit=`) |
| POST | `/suppliers/{id}/payments` | session | Pay against the supplier account with explicit per-purchase allocations (`idempotency_key` optional) |
| POST | `/suppliers/{id}/credit-refunds` | session | Receive refunded advance credit back into a wallet (`idempotency_key` optional) |
| GET | `/suppliers/{id}/adjustments` | session | Manual payable adjustments, newest first (`?limit=`) |
| POST | `/suppliers/{id}/adjustments` | session | Record a manual payable adjustment (`in` / `out`, never crosses below zero) |
| GET | `/accounts/payables` | session | Open supplier accounts with portfolio totals and aging buckets (`0-30`, `31-60`, `61-90`, `90+`) |
| POST | `/purchases/draft` | session | Opens (or reuses) the operator's purchase draft |
| GET | `/purchases` | session | Paginated purchases (`?status=&supplier_id=&limit=&offset=`) |
| GET | `/purchases/{id}` | session | Purchase with items, supplier and server-calculated/frozen total |
| PUT | `/purchases/{id}/supplier` | session | Attaches or clears the draft's supplier (`supplier_id` or `null`) |
| POST | `/purchases/{id}/items` | session | Adds a line (`product_id`, `quantity`, `unit_cost`) |
| PUT | `/purchases/{id}/items/{product_id}` | session | Sets `quantity` (`> 0`) and `unit_cost` |
| DELETE | `/purchases/{id}/items/{product_id}` | session | Removes a line |
| POST | `/purchases/{id}/complete` | session | Completes the purchase (payments + optional `on_account`), writes stock/wallet/payable entries, applies advance credit |
| POST | `/purchases/{id}/cancel` | session | Cancels the draft |
| GET | `/purchases/{id}/returns` | session | Returnable lines, open payable, wallet refund capacity and issued returns for a purchase |
| POST | `/purchases/{id}/returns` | session | Returns goods from a completed purchase; cancels debt first, then refunds wallets or grants supplier credit |
| GET | `/wallets` | session | Wallets with their balance |
| POST | `/wallets` | session | Create a wallet |
| GET | `/wallets/{id}` | session | One wallet |
| PATCH | `/wallets/{id}` | session | Updates only the fields supplied |
| GET | `/wallets/{id}/movements` | session | Wallet movements, newest first |
| POST | `/wallets/{id}/movements` | session | Records a manual movement |
| GET | `/payment-methods` | session | Payment methods and the wallet each one credits |
| POST | `/payment-methods` | session | Create a payment method |
| PATCH | `/payment-methods/{id}` | session | Updates only the fields supplied |

```bash
# log in and save the cookie
curl -c jar.txt -X POST localhost:3000/api/v1/auth/login \
  -H 'content-type: application/json' \
  -d '{"email":"owner@pyme.com","password":"..."}'

curl -b jar.txt localhost:3000/api/v1/auth/me
```

## Current state

The whole feature set as of this branch: skeleton, authentication, catalog,
a stock ledger, sales, payments, credit notes, customers, customer accounts,
suppliers, supplier accounts and purchases.

- **Auth**: login/logout/`me`, revocable DB sessions, `HttpOnly`+`SameSite=Strict`
  cookie, argon2id. Binary RBAC (`owner`, `manager`).
- **Catalog**: products and services, unique SKU, search, soft deactivation,
  manual cost with the sale price and the markup percent kept consistent.
- **Stock**: append-only ledger. Stock **is not a column**; it is the signed sum
  of movements. You cannot sell what is not available.
- **Login rate limiting**: per-account lockout (survives restarts) and per-IP
  limit (blocks before spending time on argon2), with `429` + `Retry-After`.
- **Sales**: server-persisted cart with transactional checkout supporting till
  payments, optional `on_account` charges, hard credit-limit enforcement and
  automatic FIFO application of available customer credit.
- **Credit notes**: a completed sale can be returned in several notes without
  editing it; returned goods rejoin stock, open account debt is cancelled first,
  and only the remaining cash surplus is refunded proportionally across the
  tenders (till payments and allocated receipts) that collected it.
- **Payments**: payment methods that point at a wallet, an append-only money
  ledger (including `account_payment`, `account_payment_refund`,
  `purchase_payment`, `supplier_account_payment` and `supplier_account_refund`),
  and a balance read from it rather than stored.
- **Customers**: a registry with an optional unique document, optional
  `credit_limit` (`NULL` unlimited, `0` cash only), soft deactivation guarded
  against open account positions, and search; a sale may point at one, and the
  name is frozen at checkout.
- **Customer accounts**: an append-only debt ledger with per-sale allocations,
  derived balances and unapplied credit, idempotent collections and credit
  refunds, non-negative manual adjustments, per-customer statements and a
  portfolio receivables aging report (`0-30`, `31-60`, `61-90`, `90+`).
- **Suppliers**: a registry with an optional unique case-insensitive `tax_id`,
  optional `credit_limit` (`NULL` unlimited, `0` cash only), soft deactivation
  guarded against open account positions, and search; completed purchases
  snapshot the supplier name.
- **Supplier accounts**: an append-only payables ledger with per-purchase
  allocations, derived balances and unapplied advance credit, idempotent
  supplier payments and credit refunds, non-negative manual adjustments,
  per-supplier statements and a portfolio payables aging report (`0-30`,
  `31-60`, `61-90`, `90+`).
- **Purchases**: server-persisted draft-to-confirm purchases (one open draft
  per operator) supporting upfront wallet payments (`purchase_payment`
  outflows), optional `on_account` charges, hard credit-limit enforcement and
  automatic FIFO application of available supplier advance credit, recording
  line `unit_cost` into `stock_movements` in a single transaction.
- **Purchase returns**: partial and full merchandise returns against completed
  purchases using frozen line `unit_cost`, verifying available stock before
  writing `purchase_return` outflows, cancelling open purchase payable debt
  first, and settling any already-paid surplus as either proportional
  `purchase_refund` wallet inflows or `purchase_return_credit` unapplied
  supplier advance credit.
- **445 tests** (unit + integration against real Postgres).
- **UI**: SvelteKit (SPA) served by the same Axum server. Login, **a single
  navigation rail** (expandable, with groups and user menu), product list and
  drawer, stock movements, **point of sale with barcode scanner and on-account
  checkout** at `/operations/pos`, purchases draft workspace (cash + on-account
  completion) and history at `/operations/purchases`, wallets and payment
  methods at `/settings/payments`, users, customers (balance column, credit
  limit, account statement and receipt form), suppliers at `/suppliers`
  (balance and credit limit columns, account statement and pay-supplier form),
  `/receivables` aging report, and `/payables` aging report.
- **OpenAPI 3.1** generated from code; frontend types are generated from that
  spec (`make fe-schema`).

See `docs/auth.md`, `docs/catalog.md`, `docs/customers.md`,
`docs/customer-accounts.md`, `docs/suppliers.md`, `docs/supplier-accounts.md`,
`docs/purchases.md`, `docs/purchase-returns.md`, `docs/ratelimit.md`,
`docs/sales.md`, `docs/credit-notes.md`, `docs/payments.md` and `docs/backup.md`
for the reasoning and what is missing.

## Frontend

The UI is a **SvelteKit SPA** served by the same Axum process. Adding a UI meant
adding three decisions, not just a framework:

**SvelteKit over a hand-rolled SPA.** A single-page app still needs routing,
lazy chunks and a dev server with a proxy. SvelteKit gives all three plus type
generation from routes; building those three by hand is the part of a frontend
that rots first.

**`adapter-static` with `fallback: 'index.html'`.** The frontend has no server of
its own, so it builds to static files and Axum serves `frontend/build/` with a
fallback to `index.html`. One container, one origin, no CORS. The one contract:
Axum answers `/api/v1/*`, `/healthz` and `/readyz` first and only then falls back
to the SPA — otherwise an unknown API route would return `index.html` with `200`
instead of a `404`.

**Server-rendered data, client-rendered screens.** Every screen loads through a
`+page.ts` against the API, so the total, the stock and the permissions are
always the server's answer. The client renders; it never sums or authorizes.

**Tailwind v4 + shadcn-svelte** (preset `vega`, base color `olive`) for
styling, with tokens documented in `design/system.md`. Dark mode follows the
system theme (`mode-watcher`) with a manual toggle. The design directions
considered before implementing are in `design/admin-ui/`.

Stack: **Vite 8 + Svelte 5 (runes) + TypeScript 6**, `@sveltejs/kit` 3.

## Frontend development

Two options:

**With HMR** (recommended while working on the UI):

```bash
make db-up && make migrate
make run          # terminal 1: backend on :3000
make fe-dev       # terminal 2: frontend on :5173
```

The Vite proxy forwards `/api` to `:3000`, so the browser sees **a single
origin** and the `SameSite=Strict` cookie works. Without the proxy, everything
returns 401.

**Local production** (one server):

```bash
make fe-build     # generates frontend/build
make run          # Axum serves the SPA with a fallback to index.html
```

Open `http://localhost:3000`. Interactive API documentation is at
`http://localhost:3000/api/v1/docs` when `APP_ENABLE_DOCS=true` (enabled in
`.env.example`, disabled by default in production).

`make fe-check` runs `svelte-kit sync` + `svelte-check`; it is part of
`make check`, so a type error in a component fails the same gate as a clippy
warning. Behavior that needs a real browser lives in the Playwright probes under
`frontend/e2e/`, one per screen: `nav-shell.cjs` (navigation and the rail
geometry), `drawer.cjs` (the product drawer and the sheet every drawer shares),
`customers.cjs`, `suppliers` through `accounts-164.cjs` and `account-actions.cjs`
(registry screens and the account panel), `products` and `product-groups.cjs`
(the catalog), `payments.cjs` (wallets, methods and a charged sale), `sales.cjs`
(checkout and credit notes), `pos-customer.cjs` and `pos-equivalents.cjs` (the
counter, its customer and its group equivalents), `purchases` through
`purchase-searchers.cjs`, `purchase-payments.cjs` and `purchase-returns.cjs`,
`report-search.cjs` (the reports), `i18n.cjs` (the two locales) and `users.cjs`
(users and credential rotation).

They are not part of `make check`, which stays fast and needs no browser. The
whole directory runs on demand in the **Browser probes** workflow
(`.github/workflows/e2e.yml`): dispatch it with `gh workflow run e2e.yml` (or from
the Actions tab), optionally naming one probe with `-f probe=drawer`. It boots a
Postgres service container, applies the migrations, creates the operator below,
serves the built frontend and runs every `*.cjs` in the directory, so a probe that
is added and not wired is visible. Its logs, the server output and the probes'
failure screenshots are kept as the `probe-logs` artifact.

Every probe must seed what it reads and cancel what it opens: the suite runs
against a fresh database and a probe cannot rely on another one having run.

`playwright` is a dev dependency, so `npm ci` provides the module. The browser
binary is a separate one-time download that `npm` does not run:

```bash
cd frontend
npm ci
npx playwright install chromium
E2E_BASE=http://localhost:3000 E2E_EMAIL=you@example.com E2E_PASSWORD=... \
  node e2e/drawer.cjs
```

Each probe needs a running app, the credentials above and writes to the
database it points at (a wallet, a sale, a deactivated method, depending on the
probe). `E2E_BASE` defaults to `http://localhost:3000`, the built app that
`make run` serves; pass `E2E_BASE=http://localhost:5173` when the probe should
hit the Vite dev server instead.

To reproduce a CI failure locally, run the same probe with the same environment:
`E2E_EMAIL=... E2E_PASSWORD=... E2E_BASE=http://localhost:3000 node
e2e/<name>.cjs`. The artifact's `probe-logs/<name>.log` is the probe's own
output, so the rule that failed and the step that broke are the same lines you
see locally.

`users.cjs` rotates the password of the account it signs in with and restores it
before it finishes (R), so it no longer has to run last. `sales.cjs` and
`pos-customer.cjs` cancel the open POS draft a previous run may have left behind,
so the cart they measure is their own.

When an API type changes, regenerate instead of editing: `make fe-schema`
runs the OpenAPI generator and then `openapi-typescript`. `schema.d.ts` is
generated; never edit it by hand.

## Deploy

Two containers: Postgres and one app container that serves both the API and the
SPA. One origin, so the `SameSite=Strict` cookie works without CORS.

**Development and deployment do not share a compose file.** `compose.yaml` runs
only Postgres so the backend and the frontend run natively on the host, where
the feedback loop is seconds instead of minutes. `compose.prod.yaml` builds the
image and runs the deployment. Separating them is not cosmetic: the production
file must not publish the database port, must restart services, must gate on
health, and must run migrations before the server starts.

**One `.env` per machine, two templates.** `.env.example` documents the
development values and `.env.prod.example` the deployment ones; each machine
copies the template that applies to it to a single `.env`. There is no
`.env` + `.env.prod` pair living side by side, because two files with a
database password is two places for it to disagree with itself.

A machine that both develops and deploys has one `.env` and both blocks
compiled into it: the development keys are simply unused by the deployment,
because `compose.prod.yaml` overrides `DATABASE_URL` for its containers.
Copying `.env.prod.example` over an existing development `.env` replaces it —
merge the two blocks instead.

### First deployment

```bash
cp .env.prod.example .env
# Fill in POSTGRES_PASSWORD. Generate it with:
#   openssl rand -base64 24 | tr -d '/+=' | head -c 32
# It must be URL-safe: it is interpolated into DATABASE_URL.
# Keep APP_COOKIE_SECURE=false while the app is served over plain HTTP.
#
# If this host also develops, merge the block into the existing `.env`
# instead of overwriting it: `make` targets read the same file.

docker compose -f compose.prod.yaml build
docker compose -f compose.prod.yaml up -d
```

The `migrate` service applies the embedded migrations and exits; the `app`
service waits for it to complete successfully before starting. The server itself
never migrates on startup: a restarting process would migrate against itself.

Check it is up:

```bash
docker compose -f compose.prod.yaml ps -a           # db healthy, migrate exited 0, app healthy
curl -i http://localhost:3000/healthz             # 204
curl -i http://localhost:3000/readyz              # 204
curl -i http://localhost:3000/api/v1/does-not-exist # 404 problem+json, not index.html
```

Then open `http://<host-lan-ip>:3000` in the browser. On an empty database, the
app redirects to `/setup` to create the initial `owner` account once and signs
you in immediately. Subsequent users (`owner` or `manager`) are created from the
**Users** screen.

> **Emergency recovery (resetting a lost owner password):** the `create-user`
> CLI stays in the container image for out-of-band recovery when no owner can
> sign in:
>
> ```bash
> docker compose -f compose.prod.yaml exec app \
>   create-user --email owner@pyme.com --role owner --upsert
> ```

### Access from the LAN and the tailnet

Plain HTTP on both. **`APP_COOKIE_SECURE` must stay `false`**: a cookie marked
`Secure` is silently dropped by the browser over `http://`, so login would appear
to succeed and every later request would return `401`. Tailscale encrypts
tailnet traffic end to end, so HTTP inside the tailnet is not readable on the
wire; only the LAN hop is plain.

Reaching the app by its tailnet IP needs nothing else. `tailscale serve` would
add HTTPS, but then a TLS proxy sits in front of the app and the per-IP login
limit would see one client, not many — the app deliberately ignores
`X-Forwarded-For`. That is a decision for later, together with `APP_COOKIE_SECURE=true`.

### Updating a running deployment

```bash
docker compose -f compose.prod.yaml build
docker compose -f compose.prod.yaml up -d
```

`up -d` recreates only what changed, and the `migrate` service runs again before
the server starts.

### Tests

`tests/deploy.rs` renders `compose.prod.yaml` through `docker compose config`
and asserts the contract: `DATABASE_URL` derived from `POSTGRES_PASSWORD`, the
`migrate` gate, `APP_COOKIE_SECURE=false`, `APP_ENABLE_DOCS=false`, the database port unpublished, and
every key documented in `.env.prod.example` actually forwarded. A documented
knob that compose never forwards is silently ignored, so the two files are
checked against each other rather than against intent. Docker is a requirement,
not an optional extra: without it the file fails with instructions instead of
reporting a green suite that asserted nothing.

### Backups

```bash
make backup-install    # Linux: daily systemd user timer at 03:00
make backup           # one now
make backup-check     # restore the last dump into a throwaway DB and verify it
```

`scripts/backup.sh` dumps the database from inside its container (no password on
a command line), verifies the archive, and only then rotates. `make backup-check`
is the part that matters: an archive nobody restored is not a backup. Full
reasoning, what it does **not** cover, and how to restore in a real emergency:
`docs/backup.md`.

The database image tag is not a version bump: Postgres keeps its data in a
directory named after the major version, and `postgres:19` will not start on a
volume that still holds an 18 cluster — it refuses loudly instead of
re-initialising over real data. Upgrade with the dump/restore procedure in
`docs/backup.md` ("Upgrading across a Postgres major version") before moving the
tag.

**Not covered yet:** an offsite copy. A dead disk loses the backups with the
data. `docs/backup.md` says so explicitly, and also carries the emergency
restore procedure and how to change the destination.
