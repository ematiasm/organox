# Sales & Purchases Redesign — Slice 3: Historical Snapshots & Completion Idempotency (`stacked-to-main`)

Default branch (verified): `main` (`fb66990`)
Delivery strategy: `auto-chain` / `chain_strategy=stacked-to-main` (4 stacked PRs)
Test runner: `make check`

## Specs

- **S1 (PR #1 — `feat/s3a-sale-snapshots` -> `main`)**:
  - Add historical snapshot columns and constraints to `public.sales` and `public.sale_items` in `migrations/0001_init.sql`:
    - `sales.customer_tax_id text` (nullable), with:
      - `sales_customer_tax_id_needs_its_customer`: `CHECK ((customer_id IS NOT NULL) OR (customer_tax_id IS NULL))`
      - `sales_customer_tax_id_not_blank`: `CHECK ((customer_tax_id IS NULL) OR (btrim(customer_tax_id) <> ''))`
    - `sale_items.product_name text NOT NULL`, `sale_items.sku text` (nullable), `sale_items.unit_code text NOT NULL`, with:
      - `sale_items_product_name_not_blank`: `CHECK (btrim(product_name) <> '')`
      - `sale_items_sku_not_blank`: `CHECK ((sku IS NULL) OR (btrim(sku) <> ''))`
      - `sale_items_unit_code_not_blank`: `CHECK (btrim(unit_code) <> '')`
  - Backend (`src/sales/`):
    - On draft `add_item`: populate `sale_items.(product_name, sku, unit_code)` from live `products` + `product_units`.
    - On `close_sale` (inside the completion transaction, BEFORE setting `sales.status = 'completed'` so `sales_closed_are_immutable` / item immutability triggers remain intact):
      - Refresh `sale_items.(product_name, sku, unit_code)` from the locked live `products` + `product_units` rows so completed lines capture the exact catalog snapshot at completion time.
      - Freeze `sales.customer_tax_id` from `customers.tax_id` alongside `sales.customer_name` when `customer_id IS NOT NULL` (NULL for anonymous sales or customers without a `tax_id`).
    - On reads (`find_sale`, `list_sales`):
      - While `status = 'draft'`, return live `customers.tax_id`, `products.name`, `products.sku`, `product_units.code`.
      - Once closed (`status <> 'draft'`), return the frozen columns `s.customer_tax_id`, `si.product_name`, `si.sku`, `si.unit_code` using `CASE WHEN s.status = 'draft' THEN ... ELSE ... END` (never `COALESCE` for nullable `tax_id`/`sku`, so a later-added `tax_id` or `sku` never leaks onto historical completed sales). Keep `SaleItemResponse.unit` populated for draft editing while setting `unit.code` (or exposing `unit_code`) consistently.
    - Expose additive DTO fields: `SaleResponse.customer_tax_id: Option<String>`, `SaleItemResponse.product_sku: Option<String>`, `SaleItemResponse.unit_code: String`.
  - Regenerate `.sqlx/` against an ephemeral Postgres DB (never wipe the dev DB), regenerate `openapi.json` and `frontend/src/lib/api/schema.d.ts` (`SQLX_OFFLINE=true cargo run --quiet --bin openapi > openapi.json && npm --prefix frontend run prepare-schema`), update raw SQL test inserts in affected tests (`tests/db_invariants.rs`, `tests/sales.rs`, `tests/credit_notes.rs`, etc.), add schema/invariant/immutability tests (including renaming product/sku/unit/customer `tax_id` and adding a `tax_id`/`sku` after completion), and sync affected docs (`docs/data-model.md`, `docs/sales.md`, `docs/customers.md`, `docs/glossary.md`, `docs/security/data-classification.md`).

- **S2 (PR #2 — `feat/s3b-purchase-snapshots` -> `feat/s3a-sale-snapshots`)**:
  - Add historical snapshot columns and constraints to `public.purchases` and `public.purchase_items` in `migrations/0001_init.sql`:
    - `purchases.supplier_tax_id text` (nullable), with:
      - `purchases_supplier_tax_id_needs_its_supplier`: `CHECK ((supplier_id IS NOT NULL) OR (supplier_tax_id IS NULL))`
      - `purchases_supplier_tax_id_not_blank`: `CHECK ((supplier_tax_id IS NULL) OR (btrim(supplier_tax_id) <> ''))`
    - `purchase_items.product_name text NOT NULL`, `purchase_items.sku text` (nullable), `purchase_items.unit_code text NOT NULL`, with:
      - `purchase_items_product_name_not_blank`: `CHECK (btrim(product_name) <> '')`
      - `purchase_items_sku_not_blank`: `CHECK ((sku IS NULL) OR (btrim(sku) <> ''))`
      - `purchase_items_unit_code_not_blank`: `CHECK (btrim(unit_code) <> '')`
  - Backend (`src/purchases/`):
    - On draft `add_item`: populate `purchase_items.(product_name, sku, unit_code)` from live `products` + `product_units`.
    - On `close_purchase` (inside completion transaction, BEFORE setting `purchases.status = 'completed'`):
      - Refresh `purchase_items.(product_name, sku, unit_code)` from locked live `products` + `product_units`.
      - Freeze `purchases.supplier_tax_id` from the locked supplier row alongside `purchases.supplier_name`.
    - On reads (`find_purchase`, `list_purchases`):
      - While `status = 'draft'`, return live `suppliers.tax_id`, `products.name`, `products.sku`, `product_units.code`.
      - Once closed (`status <> 'draft'`), return the frozen columns `p.supplier_tax_id`, `pi.product_name`, `pi.sku`, `pi.unit_code` using `CASE WHEN p.status = 'draft' THEN ... ELSE ... END` (never `COALESCE` for nullable `tax_id`/`sku`).
    - Expose additive DTO fields: `PurchaseResponse.supplier_tax_id: Option<String>`, `PurchaseItemResponse.unit_code: String` (keep existing `PurchaseItemResponse.product_sku: Option<String>` backed by frozen `pi.sku` once closed).
  - Regenerate `.sqlx/` (ephemeral DB), regenerate `openapi.json` + `frontend/src/lib/api/schema.d.ts`, update raw SQL test inserts (`tests/db_invariants.rs`, `tests/purchases.rs`, `tests/catalog.rs`, etc.), add schema/invariant/immutability tests, and sync affected docs (`docs/data-model.md`, `docs/purchases.md`, `docs/suppliers.md`, `docs/glossary.md`, `docs/security/data-classification.md`).

- **S3 (PR #3 — `feat/s3c-return-snapshots` -> `feat/s3b-purchase-snapshots`)**:
  - Add historical snapshot columns and constraints to `public.credit_note_items` and `public.purchase_return_items` in `migrations/0001_init.sql`:
    - `credit_note_items.product_name text NOT NULL`, `sku text` (nullable), `unit_code text NOT NULL` + not-blank CHECKs.
    - `purchase_return_items.product_name text NOT NULL`, `sku text` (nullable), `unit_code text NOT NULL` + not-blank CHECKs.
  - Backend (`src/credit_notes/`, `src/purchase_returns/`):
    - Copy `(product_name, sku, unit_code)` from parent frozen `sale_items` / `purchase_items` when listing creditable/returnable lines and when inserting `credit_note_items` / `purchase_return_items` (never from live `products`/`product_units` for display snapshots; keep live `product_units.allows_fractional` only where needed for fractional quantity validation).
    - Read return item rows directly from `credit_note_items.(product_name, sku, unit_code)` / `purchase_return_items.(product_name, sku, unit_code)` without relying on live product renames.
    - Expose additive DTO fields:
      - `CreditNoteItemResponse` / creditable line DTO: `product_sku: Option<String>`, `unit_code: String` (and `customer_tax_id: Option<String>` on credit note summary from frozen `sales.customer_tax_id`).
      - `PurchaseReturnItemResponse` / returnable line DTO: `product_sku: Option<String>`, `unit_code: String` (and `supplier_tax_id: Option<String>` on purchase return summary from frozen `purchases.supplier_tax_id`).
  - Regenerate `.sqlx/` (ephemeral DB), regenerate `openapi.json` + `frontend/src/lib/api/schema.d.ts`, update raw SQL test inserts (`tests/db_invariants.rs`, etc.), add schema/invariant/immutability tests proving return items preserve the parent sale/purchase frozen snapshots even after catalog renames, and sync affected docs (`docs/data-model.md`, `docs/credit-notes.md`, `docs/purchase-returns.md`, `docs/glossary.md`).

- **S4 (PR #4 — `feat/s3d-completion-idempotency` -> `feat/s3c-return-snapshots`)**:
  - Add `idempotency_key text` (nullable) to `public.sales` and `public.purchases` in `migrations/0001_init.sql`:
    - `sales_idempotency_key_not_blank`: `CHECK ((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''))`
    - `sales_idempotency_key_only_when_completed`: `CHECK ((idempotency_key IS NULL) OR (status = 'completed'::public.sale_status))`
    - Partial unique index `sales_idempotency_key_unique ON public.sales (idempotency_key) WHERE (idempotency_key IS NOT NULL)`
    - `purchases_idempotency_key_not_blank`: `CHECK ((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''))`
    - `purchases_idempotency_key_only_when_completed`: `CHECK ((idempotency_key IS NULL) OR (status = 'completed'::public.purchase_status))`
    - Partial unique index `purchases_idempotency_key_unique ON public.purchases (idempotency_key) WHERE (idempotency_key IS NOT NULL)`
  - Backend (`src/sales/`, `src/purchases/`):
    - Add optional `idempotency_key: Option<String>` to `CompleteSaleRequest` and `CompletePurchaseRequest`, normalized/validated with the shared `normalize_idempotency_key` rules (trim, reject blank, max 100 chars -> `422`).
    - Inside the completion transaction after locking the `sales` / `purchases` row `FOR UPDATE`:
      - If `status == 'completed'` and the request carries an `idempotency_key` matching the row's stored `idempotency_key`, roll back the lock transaction (no second write) and reconstruct + return `200 OK` with `CompletedSaleResponse` / `CompletedPurchaseResponse` using the row's persisted fields and Slice 2's typed FKs (`stock_movements.{sale_id,purchase_id}`, `journal_entries.{sale_id,purchase_id}` cash movement lines & credit allocations; for purchases, compute current pending `cost_changes`).
      - If `status == 'completed'` without a matching key (absent or different key), return `409 Conflict` (`NotEditable`) as before.
      - If `status == 'draft'` and the `idempotency_key` is already used by a different completed sale/purchase, map the unique constraint violation (`sales_idempotency_key_unique` / `purchases_idempotency_key_unique`) cleanly to `409 Conflict`.
      - Store `idempotency_key` on `close_sale` / `close_purchase`.
  - Frontend (`frontend/src/`):
    - Update `api.completeSale` / `api.completePurchase` and the POS / Purchases checkout submission flows to generate a stable UUID `idempotency_key` per checkout attempt (reused across retries of the same attempt, reset once completed or cart/payments change), matching the existing credit-note / purchase-return pattern.
  - Regenerate `.sqlx/` (ephemeral DB), regenerate `openapi.json` + `frontend/src/lib/api/schema.d.ts`, add schema, invariant, and HTTP idempotency tests (first completion, same-key replay returning identical IDs/totals without double-charging stock/ledger, different-key/no-key on completed returning 409, cross-document key reuse returning 409, blank/oversized key returning 422), sync affected docs (`docs/data-model.md`, `docs/sales.md`, `docs/purchases.md`), and commit this logbook.

## Tasks

- [x] **T1** (`S1`, PR #1 `feat/s3a-sale-snapshots`) — Add `sales.customer_tax_id` and `sale_items.(product_name, sku, unit_code)` snapshots, wire repositories/DTOs/OpenAPI, `.sqlx/`, tests, and docs | route: `gentle-ai-worker` (context backstop) | commit: `8f0a5ed` | RDD: `review-8d90540140b98fe5` approved & burned
- [x] **T2** (`S2`, PR #2 `feat/s3b-purchase-snapshots`) — Add `purchases.supplier_tax_id` and `purchase_items.(product_name, sku, unit_code)` snapshots, wire repositories/DTOs/OpenAPI, `.sqlx/`, tests, and docs | route: `gentle-ai-worker` (context backstop) | commit: `4e1dd9e` | RDD: `review-122b2dc19c3a213c` approved & burned
- [x] **T3** (`S3`, PR #3 `feat/s3c-return-snapshots`) — Add `credit_note_items` and `purchase_return_items` snapshots copied from parent sale/purchase snapshots + summary `tax_id`, wire repositories/DTOs/OpenAPI, `.sqlx/`, tests, and docs | route: `gentle-ai-worker` (context backstop) | commit: `b2f1f75` | RDD: `review-6d76b93e566b96c3` approved & burned
- [x] **T4** (`S4`, PR #4 `feat/s3d-completion-idempotency`) — Add `idempotency_key` on `sales` and `purchases` completion (DB, backend replay reconstruction, frontend retry safety, OpenAPI, `.sqlx/`, tests, docs, logbook) | route: `gentle-ai-worker` (context backstop) | commit: pending (this PR)

## Log

- **L1** (user, 2026-12-19): "Revisa si quedo bien el merge y si está todo ok segui con el slice 3"
- **L2** (parent, 2026-12-19): Verified Slice 2 PRs #303–#306 merged cleanly into `main` (`fb66990`), 0-byte diff vs verified tip `b7456d7`, all PR #306 checks green; synced local `main` and deleted `feat/s2*`. Explorer (`mxup3ob1-1-1btq`) mapped Slice 3 touchpoints. Key findings: only `sales.customer_name` and `purchases.supplier_name` exist today; `CASE WHEN status = 'draft' THEN live ELSE snapshot END` is required for nullable `tax_id`/`sku` so later edits never leak onto completed documents; `credit_notes`/`purchase_returns` already use JSON body `idempotency_key` via `normalize_idempotency_key`; Slice 2's typed FKs on `stock_movements` and `journal_entries` allow clean completion replay reconstruction without a JSONB cache. Splitting Slice 3 into 4 stacked PRs (`s3a` sale snapshots, `s3b` purchase snapshots, `s3c` return snapshots, `s3d` completion idempotency) to keep every PR independently green and within RDD lens budgets.
- **L3** (parent, 2026-12-19): PR #1 (`feat/s3a-sale-snapshots`, commit `8f0a5ed`) passed all checks and native RDD review (`review-8d90540140b98fe5`, recovered from `review-42932b034bf0c27b` after fixing `R3-001` by adding `s.status = 'draft'` guard to `freeze_item_snapshots`; lenses `review-risk` + `review-reliability`, approved & burned; 1 informational advisory `R1-sale-tax-id-pi-surface` at `src/sales/handlers.rs:93-96`). Branched `feat/s3b-purchase-snapshots` from `8f0a5ed` and launched T2 worker.
- **L4** (parent, 2026-12-19): PR #2 (`feat/s3b-purchase-snapshots`, commit `4e1dd9e`) passed all checks and native RDD review (`review-122b2dc19c3a213c`, lenses `review-risk` + `review-reliability`, approved & burned; 2 informational advisories: `R1-purchase-tax-id-pi-surface` at `src/purchases/handlers.rs:86-89` and `R3-001` at `src/purchases/repository.rs:803` noting search-after-rename test coverage). Branched `feat/s3c-return-snapshots` from `4e1dd9e` and launched T3 worker.
- **L5** (parent, 2026-12-19): PR #3 (`feat/s3c-return-snapshots`, commit `b2f1f75`) passed all checks and native RDD review (`review-6d76b93e566b96c3`, lenses `review-risk` + `review-reliability`, approved & burned; 2 informational advisories: `R1-credit-note-tax-id-pi-surface` at `src/credit_notes/handlers.rs:137-139` and `R1-purchase-return-tax-id-pi-surface` at `src/purchase_returns/handlers.rs:131-133`). Branched `feat/s3d-completion-idempotency` from `b2f1f75` and launched T4 worker.
- **L6** (parent, 2026-12-19): PR #4 (`feat/s3d-completion-idempotency`) implemented S4 (`sales.idempotency_key` and `purchases.idempotency_key` with completed-only CHECKs + partial unique indexes, locked-row replay reconstruction using Slice 2 typed FKs, cross-document conflict mapping to 409, frontend checkout retry safety with reactive `paymentRows` tracking, `.sqlx/`, OpenAPI/TS, tests, docs, and this logbook). Running full seam check + native RDD review.
