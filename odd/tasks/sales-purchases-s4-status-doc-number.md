# Sales & Purchases Redesign — Slice 4: Status TEXT/CHECK, Physical Draft Delete & Document Numbers (`stacked-to-main`)

Default branch (verified): `main` (`1badc56`)
Delivery strategy: `auto-chain` / `chain_strategy=stacked-to-main` (4 stacked PRs)
Test runner: `make check`

## Specs

- **S1 (PR #1 — `feat/s4a-status-text-physical-delete` -> `main`)**:
  - Migrate `public.sale_status` and `public.purchase_status` in `migrations/0001_init.sql` from Postgres `ENUM` types to `text DEFAULT 'draft'::text NOT NULL` with explicit CHECK constraints:
    - `sales_status_valid`: `CHECK (status IN ('draft', 'completed'))`
    - `purchases_status_valid`: `CHECK (status IN ('draft', 'completed'))`
    - Drop `CREATE TYPE public.sale_status` and `CREATE TYPE public.purchase_status`, remove all `::public.sale_status` / `::public.purchase_status` casts from table CHECK constraints, partial indexes (`purchases_one_open_draft_per_user_idx`, `sales_completed_at_id_idx`, `sales_one_open_draft_per_user_idx`), and PL/pgSQL trigger functions (`purchase_items_closed_purchase_are_immutable`, `sale_items_closed_sale_are_immutable`, `credit_notes_fit_sale_total`, `purchase_returns_fit_purchase_total` — declare `v_status text`).
    - Update `sale_items_sale_id_fkey` and `purchase_items_purchase_id_fkey` from `ON DELETE RESTRICT` to `ON DELETE CASCADE` so physically deleting a `draft` sale/purchase cleanly removes its line items while `sales_prevent_closed_mutation` and `purchases_prevent_closed_mutation` (`BEFORE DELETE OR UPDATE`) continue to reject deleting any `completed` sale/purchase before FK cascade runs.
    - Remove references to `'cancelled'` from schema comments (e.g. `idempotency_key` comments).
  - Backend (`src/sales/`, `src/purchases/`, `src/credit_notes/`, `src/purchase_returns/`):
    - Remove `Cancelled` from `SaleStatus` and `PurchaseStatus` (`Draft`, `Completed` only); map cleanly to Postgres `TEXT` columns in SQLx (no Postgres ENUM casts like `$1::purchase_status`).
    - Change `sales::repository::cancel` and `purchases::repository::cancel` to physically `DELETE FROM sales WHERE id = $1 AND status = 'draft'` / `DELETE FROM purchases WHERE id = $1 AND status = 'draft'`: deleting a draft returns `Ok(())` (`204 No Content`), attempting to cancel a `completed` document returns `Err(NotEditable)` (`409 Conflict`), and a missing UUID returns `Err(NotFound)` (`404 Not Found`). Keep existing HTTP routes `POST /api/v1/sales/{id}/cancel` and `POST /api/v1/purchases/{id}/cancel` returning `204` so clients and E2E probes remain compatible.
  - Frontend (`frontend/src/`):
    - Remove `'cancelled'` from status parsing/filter tabs/labels in `purchases/+page.ts`, `purchases/+page.svelte`, `sales/+page.svelte`, `purchases-ledger.ts`, `purchases-ledger.test.ts`, and prune unused `'cancelled'` status labels in `i18n/en.ts` and `i18n/es.ts` (keep draft discard/cancel button and toast copy).
  - Regenerate `.sqlx/` against an ephemeral Postgres DB (never wipe the dev DB), regenerate `openapi.json` and `frontend/src/lib/api/schema.d.ts`, update tests (`schema_baseline`, `db_invariants`, `sales`, `purchases`, `credit_notes`, `supplier_costs`) to assert ENUM removal, `TEXT CHECK`, `ON DELETE CASCADE` on draft items, completed-delete blocking, and `404` after draft discard, and sync affected docs (`docs/data-model.md`, `docs/sales.md`, `docs/purchases.md`, `docs/glossary.md`, `docs/customers.md`, `docs/credit-notes.md`, `docs/purchase-returns.md`, `docs/README.md`).

- **S2 (PR #2 — `feat/s4b-doc-number-sales-purchases` -> `feat/s4a-status-text-physical-delete`)**:
  - Add per-type sequences and nullable `doc_number bigint` to `public.sales` and `public.purchases` in `migrations/0001_init.sql`:
    - Sequences `public.sales_doc_number_seq` and `public.purchases_doc_number_seq` (`AS bigint START WITH 1 INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1`).
    - `sales.doc_number bigint` with:
      - `sales_doc_number_positive`: `CHECK ((doc_number IS NULL) OR (doc_number > 0))`
      - `sales_doc_number_matches_status`: `CHECK (((status = 'completed') AND (doc_number IS NOT NULL)) OR ((status = 'draft') AND (doc_number IS NULL)))`
      - Partial unique index `sales_doc_number_unique ON public.sales (doc_number) WHERE (doc_number IS NOT NULL)`
    - `purchases.doc_number bigint` with:
      - `purchases_doc_number_positive`: `CHECK ((doc_number IS NULL) OR (doc_number > 0))`
      - `purchases_doc_number_matches_status`: `CHECK (((status = 'completed') AND (doc_number IS NOT NULL)) OR ((status = 'draft') AND (doc_number IS NULL)))`
      - Partial unique index `purchases_doc_number_unique ON public.purchases (doc_number) WHERE (doc_number IS NOT NULL)`
  - Backend (`src/sales/`, `src/purchases/`):
    - Assign `doc_number = nextval('public.sales_doc_number_seq')` / `nextval('public.purchases_doc_number_seq')` inside `close_sale` / `close_purchase` ONLY when transitioning `draft -> completed` (drafts remain `doc_number = NULL`; discarded drafts never consume numbers).
    - Expose `doc_number: Option<i64>` on `Sale`, `SaleResponse`, `Purchase`, `PurchaseResponse`, and `doc_number: i64` on `CompletedSale`, `CompletedSaleResponse`, `CompletedPurchase`, `CompletedPurchaseResponse` (including idempotent replay reconstruction returning the persisted `doc_number`).
  - Regenerate `.sqlx/` (ephemeral DB), `openapi.json`, `frontend/src/lib/api/schema.d.ts`, update raw SQL fixtures, add schema/invariant/HTTP/idempotency tests, and sync affected docs (`docs/data-model.md`, `docs/sales.md`, `docs/purchases.md`).

- **S3 (PR #3 — `feat/s4c-doc-number-returns-accounts` -> `feat/s4b-doc-number-sales-purchases`)**:
  - Add per-type sequences and non-null `doc_number bigint` to `public.credit_notes` and `public.purchase_returns` in `migrations/0001_init.sql`:
    - Sequences `public.credit_notes_doc_number_seq` and `public.purchase_returns_doc_number_seq` (`AS bigint START WITH 1 INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1`).
    - `credit_notes.doc_number bigint DEFAULT nextval('public.credit_notes_doc_number_seq') NOT NULL` with `credit_notes_doc_number_positive CHECK (doc_number > 0)` and `credit_notes_doc_number_unique UNIQUE (doc_number)`.
    - `purchase_returns.doc_number bigint DEFAULT nextval('public.purchase_returns_doc_number_seq') NOT NULL` with `purchase_returns_doc_number_positive CHECK (doc_number > 0)` and `purchase_returns_doc_number_unique UNIQUE (doc_number)`.
  - Backend (`src/credit_notes/`, `src/purchase_returns/`, `src/customer_accounts/`, `src/supplier_accounts/`):
    - Expose `doc_number: i64` on `CreditNote`, `CreditNoteResponse`, `PurchaseReturn`, `PurchaseReturnResponse` (preserved on idempotent replay), plus `sale_doc_number: Option<i64>` / `purchase_doc_number: Option<i64>` (or `i64` where guaranteed completed) on `SaleCreditSummary`/`SaleCreditNotesResponse` and `PurchaseReturnsSummary`/`PurchaseReturnsSummaryResponse`.
    - Propagate `doc_number: Option<i64>` onto account statements, open documents, and receipt/payment allocation DTOs in `src/customer_accounts/` and `src/supplier_accounts/` for sales, credit notes, purchases, and purchase returns.
  - Regenerate `.sqlx/` (ephemeral DB), `openapi.json`, `frontend/src/lib/api/schema.d.ts`, add schema/invariant/HTTP tests (`schema_baseline`, `db_invariants`, `credit_notes`, `purchase_returns`, `customer_accounts`, `supplier_accounts`), and sync affected docs (`docs/data-model.md`, `docs/credit-notes.md`, `docs/purchase-returns.md`, `docs/customers.md`, `docs/suppliers.md`).

- **S4 (PR #4 — `feat/s4d-doc-number-ui-formatting` -> `feat/s4c-doc-number-returns-accounts`)**:
  - Frontend (`frontend/src/`):
    - Add pure `formatDocNumber(kind: DocNumberKind, docNumber: number | null | undefined, locale: Locale): string | null` in `frontend/src/lib/i18n/core.ts` and reactive wrapper in `frontend/src/lib/i18n/index.svelte.ts` supporting all 5 operational document kinds with exact localized prefixes:
      - `en`: `sale -> "S-"`, `purchase -> "P-"`, `credit_note -> "CN-"`, `purchase_return -> "PR-"`, `payment -> "PAY-"`
      - `es`: `sale -> "V-"`, `purchase -> "C-"`, `credit_note -> "NC-"`, `purchase_return -> "DP-"`, `payment -> "PAG-"`
    - Add unit tests in `frontend/src/lib/i18n/core.test.ts` covering all 5 document kinds in `en` and `es` plus `null`/`undefined`.
    - Render formatted `doc_number` across operational screens (Sales list & detail drawer, POS completion banner, Credit Notes page & table, Purchases ledger cards, detail drawer & nested returns, Purchase Returns page, origin card & detail dialog, Customer/Supplier Account panel & document dialog for sales/purchases/credit notes/purchase returns; `payment` prefix ready for Slice 5 `payments.doc_number`).
  - Sync any UI copy / glossary docs if needed, run full seam check (`make check`), and commit this logbook.

## Tasks

- [x] **T1** (`S1`, PR #1 `feat/s4a-status-text-physical-delete`) — Migrate `sale_status`/`purchase_status` ENUM -> `TEXT + CHECK ('draft','completed')`, switch draft discard to physical `DELETE` with `ON DELETE CASCADE` on line items, update backend/frontend/OpenAPI/`.sqlx/`/tests/docs | route: `gentle-ai-worker` (context backstop) | commit: `13312d9` | RDD: `review-35d3c938793a3655` approved & burned
- [x] **T2** (`S2`, PR #2 `feat/s4b-doc-number-sales-purchases`) — Add `doc_number BIGINT` sequences, constraints, assignment on completion, DTOs/replay, `.sqlx/`, OpenAPI/TS, tests, and docs for `sales` and `purchases` | route: `gentle-ai-worker` (context backstop) | commit: `1204525` | RDD: `review-3920d9079d34c17f` approved & burned
- [x] **T3a** (`S3`, PR #3 `feat/s4c-doc-number-returns`) — Add `doc_number BIGINT` sequences, constraints, and DTOs for `credit_notes` and `purchase_returns` (plus parent `sale_doc_number`/`purchase_doc_number` on summaries), `.sqlx/`, OpenAPI/TS, tests, and docs | route: `gentle-ai-worker` (context backstop) | commit: `948342b` | RDD: `review-9f1444ddafa85448` approved & burned
- [x] **T3b** (`S3`, PR #4 `feat/s4d-doc-number-accounts`) — Propagate `doc_number` (`sale_doc_number`/`purchase_doc_number` on allocations) into `customer_accounts` and `supplier_accounts` read DTOs, `.sqlx/`, OpenAPI/TS, tests, and docs | route: `gentle-ai-worker` (context backstop) | commit: `323acd5` | Risk: none (read-only additive DTOs covered by 90 integration tests)
- [x] **T4** (`S4`, PR #5 `feat/s4e-doc-number-ui-formatting`) — Add localized `formatDocNumber` helper (`en`: `S-`/`P-`/`CN-`/`PR-`/`PAY-`; `es`: `V-`/`C-`/`NC-`/`DP-`/`PAG-`) + unit tests, render formatted document numbers across operational UI screens, docs, and commit this logbook | route: `gentle-ai-worker` (context backstop) | commit: this PR | Risk: none

## Log

- **L1** (user, 2026-12-19): "Ya estaría, revisa y si está todo ok continua con el slice 4"
- **L2** (parent, 2026-12-19): Verified Slice 3 PRs #307–#310 merged cleanly in order into `main` (`1badc56`), 0-byte diff vs verified tip `dbdc45c`, 10/10 PR #310 checks + `main` CodeQL green; synced local `main` and deleted `feat/s3*`. Read-only explorer (`2df047ae158a8abdc6d58d97fc8d5ea8`) mapped Slice 4 touchpoints. Key findings: `sale_items_sale_id_fkey` and `purchase_items_purchase_id_fkey` are currently `ON DELETE RESTRICT` and must become `ON DELETE CASCADE` (safe because `BEFORE DELETE` triggers on `sales`/`purchases` block deleting completed docs first); multiple Playwright E2E probes call `POST /api/v1/{sales,purchases}/{id}/cancel` expecting `204` (none assert `'cancelled'`), so keeping those routes while switching them to physical draft deletion preserves E2E compatibility; `frontend/src/lib/i18n/core.ts` + `index.svelte.ts` is the natural pure/reactive home for `formatDocNumber`; `payments` table is Slice 5 so `formatDocNumber` defines `PAY-`/`PAG-` ready for Slice 5 without conflating `journal_entries.seq`. Splitting Slice 4 into stacked PRs to keep each PR cohesive, independently green, and within RDD lens budgets.
- **L3** (parent, 2026-12-19): PR #1 (`feat/s4a-status-text-physical-delete`, commit `13312d9`) passed all checks and native RDD review (`review-35d3c938793a3655`, `risk` + `reliability`, 0 findings/advisories, approved & burned). Branched `feat/s4b-doc-number-sales-purchases` from `13312d9` and launched T2 worker.
- **L4** (parent, 2026-12-19): PR #2 (`feat/s4b-doc-number-sales-purchases`, commit `1204525`) passed all checks and native RDD review (`review-3920d9079d34c17f`, `risk` + `reliability`, 0 findings/advisories, approved & burned). Branched `feat/s4c-doc-number-returns-accounts` from `1204525` and launched T3 worker.
- **L5** (parent, 2026-12-19): Combined T3 hit `lens_context_budget_exceeded` (45 files), so split cleanly into PR #3 (`feat/s4c-doc-number-returns`, commit `948342b` — passed all checks and native RDD `review-9f1444ddafa85448`, `risk` + `reliability`, 0 findings/advisories, approved & burned) and PR #4 (`feat/s4d-doc-number-accounts`, commit `323acd5` — read-only additive account read DTOs, `Risk: none`, passed `fmt`, `clippy`, 90 integration tests, `svelte-check`). Branched `feat/s4e-doc-number-ui-formatting` from `323acd5` and launched T4 worker.
- **L6** (parent, 2026-12-19): PR #5 (`feat/s4e-doc-number-ui-formatting`) implemented localized `formatDocNumber` (`en`: `S-`/`P-`/`CN-`/`PR-`/`PAY-`; `es`: `V-`/`C-`/`NC-`/`DP-`/`PAG-`) with unit tests, wired formatted numbers across Sales, POS, Credit Notes, Purchases, Purchase Returns, and Customer/Supplier Accounts screens, documented prefixes in `docs/data-model.md` and `docs/glossary.md`, and ran the full Slice 4 seam check.
