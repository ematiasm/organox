# Due Dates, Payment Terms & System Settings

Branch: `feat/system-settings` (Part 1: T1–T2; Part 2: T3–T6)
Base: `main` (`ec8ddc0`)
Delivery strategy: `ask-on-risk` | Chain strategy: `stacked-to-main` (PR 1 `feat/system-settings-01-backend`: `a3a1db9`; PR 2 `feat/system-settings`: `2bee958..d2283d9`)
Test runner: `make check`

## Specs

- **S1**: Add singleton `public.app_settings` table via `migrations/0010_add_app_settings.{up,down}.sql` (`id boolean NOT NULL DEFAULT true PRIMARY KEY CHECK (id)`, `timezone text NOT NULL DEFAULT 'UTC'`, `locale text NOT NULL DEFAULT 'en' CHECK (locale IN ('en', 'es'))`, `updated_at timestamptz NOT NULL DEFAULT now()`), `app_settings_set_updated_at` trigger using `public.set_updated_at()`, table/column comments, and seeded default row `('UTC', 'en')`.
- **S2**: Add `src/settings/` module exposing `GET /api/v1/settings` (any authenticated user: `owner` or `manager`) and `PATCH /api/v1/settings` (`owner`-only via `Role::can_manage_settings` / `AuthUser::require_settings_management`, returning `403` for `manager`). Validate `timezone` against Postgres `pg_timezone_names` (`422` if invalid/blank) and `locale` against `"en" | "es"` (`422` if invalid). Provide `settings::repository::business_today` computing `(NOW() AT TIME ZONE (SELECT timezone FROM app_settings WHERE id = true))::date`.
- **S3**: Extend `POST /api/v1/setup` (`SetupRequest`) with optional `timezone` and `locale` (backwards-compatible when omitted). Validate before Argon2id hashing (`422` without creating the owner on invalid input) and persist into `app_settings` atomically inside the `organox:setup` advisory-locked transaction.
- **S4**: Register routes and schemas in `src/routes.rs` and `src/openapi.rs` (tag `settings`), regenerate `.sqlx/` (`make prepare`), `openapi.json`, and `frontend/src/lib/api/schema.d.ts` (`make fe-schema`), and add integration (`tests/settings.rs`), DB-invariant (`tests/db_invariants.rs`), and OpenAPI (`tests/openapi.rs`) tests.
- **S5**: Frontend general settings store (`settings.svelte.ts`) loaded in `(app)/+layout.ts`, timezone-aware `formatDateTime` and `todayInTimezone()` helper (`frontend/src/lib/dates.ts`), and `timezone` + `locale` selectors on `/setup`.
- **S6**: Reorganize sidebar navigation (`Administration` group keeping `/settings/payments`; `System` group pointing to `/system` for `owner` with `General` and `Users` tabs; `/users` redirecting to `/system?tab=users`) with full `en`/`es` i18n parity.
- **S7**: Add `migrations/0011_add_due_dates_and_payment_terms.{up,down}.sql` adding `payment_term_days integer CHECK (payment_term_days >= 0 AND payment_term_days <= 3650)` to `customers` and `suppliers`, and nullable `due_date date` with partial indexes to `purchases` and `sales`. Extend customers/suppliers CRUD with tri-state `PATCH` and validation.
- **S8**: Extend `purchases` and `sales` with optional `due_date`, `PUT /purchases/{id}/due-date`, `PUT /sales/{id}/due-date`, `business_today` default in `open_draft` and `set_customer`, auto-fill in `set_supplier`, smart recalculation in `set_purchase_date`, and tri-state override on `complete`.
- **S9**: Expose `due_date` on `OutstandingSaleResponse` and `OutstandingPurchaseResponse` without changing existing `completed_at`-based aging buckets.
- **S10**: Frontend UI for `payment_term_days` on customer/supplier drawers, `due_date` on purchases/POS/sales, and due date + `Overdue` badge on open account documents (`account-panel.svelte`, `account-document-dialog.svelte`), with full `en`/`es` parity and `tp()` pluralization.

## Tasks

- [x] **T1** (`S1-S4`, route: inline, Risk: item 1 DB migration & item 2 auth/setup): Migration `0010_add_app_settings`, `src/settings/` module, `POST /api/v1/setup` timezone/locale support, OpenAPI + `.sqlx/` + `schema.d.ts` regen, tests, and independent verification (`cargo fmt --all --check`, `SQLX_OFFLINE=true cargo clippy --all-targets -- -D warnings`, `SQLX_OFFLINE=true cargo test`, `npm --prefix frontend test` [59/59], `svelte-check` [0 errors], `frontend build`, independent verifier: `S1-S4` MET, 0 blockers). Commit: `a3a1db9`.
- [x] **T2** (`S5-S6`, route: inline, Risk: none): Frontend `dates.ts` + `settings.svelte.ts` store, timezone-aware `formatDateTime`, default locale sync, `/setup` timezone/locale selectors (with searchable `TimezoneCombobox`), `Administration` / `System` (`General` + `Users` tabs) navigation preserving `/users` compatibility, `en`/`es` i18n, unit tests (`65/65`, `svelte-check` 0 errors, `frontend build` OK), and E2E specs (`setup.spec.ts`, `system.spec.ts`, `smoke.spec.ts`, `nav-shell.cjs` 26/26, `users.cjs` 17/17, `payments.cjs` 15/15, `i18n.cjs` 13/13). Commits: `2bee958`, `fdca29d`.
- [x] **T3** (`S7`, route: inline, Risk: item 1 DB migration): Migration `0011_add_due_dates_and_payment_terms`, backend `payment_term_days` (`0..=3650`, tri-state PATCH) on `src/customers/` and `src/suppliers/`, OpenAPI + `.sqlx/` + `schema.d.ts` regen, tests (`cargo fmt`, `clippy -D warnings`, full `cargo test` offline, `frontend test` 65/65, `svelte-check` 0 errors, `frontend build`), and independent verifier (`S7` MET, 0 blockers). Commit: `6fa76f0`.
- [x] **T4** (`S8-S9`, route: inline, Risk: item 3 shared close/read paths & public API): Backend `due_date` on `src/purchases/` (`business_today` draft default, supplier auto-fill, smart date shift, `PUT /due-date`, tri-state `complete`), `src/sales/` (customer `business_today` auto-fill, `PUT /due-date`, tri-state `complete`), `src/customer_accounts/` & `src/supplier_accounts/` open documents (aging untouched), OpenAPI + `.sqlx/` + `schema.d.ts` regen, docs (`docs/purchases.md`, `docs/customer-accounts.md`, `docs/supplier-accounts.md`), tests (`cargo fmt`, `clippy -D warnings`, `purchases` 28/28, `sales` 65/65, `customer_accounts` 68/68, `supplier_accounts` 25/25, `openapi` 6/6, `frontend test` 65/65, `svelte-check` 0 errors, `frontend build`), and independent verifier (`S8-S9` MET, 0 blockers). Commit: `a35e7db`.
- [x] **T5** (`S10`, route: inline, Risk: none): Pure `payment-terms.ts` helper + unit tests, frontend API client extensions (`payment_term_days` on customers/suppliers, `setPurchaseDueDate`, `setSaleDueDate`, tri-state `dueDate` on `completePurchase`/`completeSale`), `en`/`es` i18n keys with `tp()` pluralization, and `payment_term_days` form/display in `customer-drawer.svelte` & `supplier-drawer.svelte`. Verified: `npm --prefix frontend test` (68/68), `svelte-check` (0 errors, 0 warnings), `frontend build` OK, `cargo fmt --all --check` OK.
- [ ] **T6** (`S10`, route: pending, Risk: none): Frontend purchases, POS/sales, and open account document `due_date` + overdue badge, and final verification.

## Log

- **L1** (user request):
  > quiero agregar fecha de vencimiento en compras y ventas y un default para clientes y proveedores. Armame el plan de implementacion
- **L2** (user product decisions):
  > 1. ¿Qué impacto querés que tenga la fecha de vencimiento en Cuentas Corrientes (Receivables / Payables)? — (Recomendado) Mostrar vencimiento e indicador de vencido en documentos abiertos, sin cambiar el aging actual (por fecha de cierre)
  > 2. ¿Cómo debe comportarse la fecha de vencimiento entre operaciones al contado y en cuenta corriente? — (Recomendado) Opcional siempre: se pre-completa desde el default del cliente/proveedor y se puede editar o dejar vacía
  > 3. Compras ya tiene purchase_date, pero Ventas solo tiene created_at/completed_at. ¿Qué fecha base usamos para calcular el vencimiento default en Ventas? — (Recomendado) Calcularla desde la fecha actual / cierre (completed_at), sin agregar sale_date a ventas
- **L3** (user timezone & settings direction):
  > vamos con la opcion 2. Tambien estaría bueno agregar la seleccion desde el setup inicial. Ademas de una pantalla en settings, pasar cobros y pagos a una pestaña y agregar otra pestaña para configuracion general en la que se encuentre el timezone y locale
- **L4** (user navigation correction):
  > me corrijo, pagos y cobros quedarian en Administracion, la pestaña de config general iria en Sistema, junto con otra pestaña para users
- **L5** (user authorization):
  > si me gusta tu plan, arranca con el slice 1
