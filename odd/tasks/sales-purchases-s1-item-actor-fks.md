# Sales & Purchases Redesign — Slice 1: Stacked PR Chain (`stacked-to-main`)

Default branch (verified): `main` (`362a8d2cef4e372c2762f82b0812a87314ea20f7`)
Delivery strategy: `auto-chain` / `chain_strategy=stacked-to-main` (3 stacked PRs)
Test runner: `make check`

## Specs

- **S1 (PR #1 — `feat/s1a-init-actor-fks` -> `main`)**:
  - Absorb `migrations/0002_add_product_group_share_price.up.sql` (`product_groups.share_price boolean NOT NULL DEFAULT false` + verbatim `COMMENT ON COLUMN`) into `migrations/0001_init.sql` and remove `migrations/0002_add_product_group_share_price.{up,down}.sql`.
  - Add `FOREIGN KEY (...) REFERENCES public.users(id) ON DELETE RESTRICT` on all 8 operational/ledger actor columns: `sales.created_by`, `sales.completed_by`, `purchases.created_by`, `purchases.completed_by`, `credit_notes.created_by`, `purchase_returns.created_by`, `stock_movements.created_by`, `journal_entries.created_by`.
  - Update test fixtures inserting raw non-existent user UUIDs (`tests/common/mod.rs`, `tests/db_invariants.rs`, `tests/receipts.rs`, `tests/customer_accounts.rs`, `tests/account_operations.rs`, `tests/supplier_accounts_ledger.rs`, `tests/supplier_accounts.rs`, `tests/catalog.rs`, `tests/purchases.rs`) and add catalog/invariant tests for `product_groups.share_price` and all 8 actor FKs (`tests/schema_baseline.rs`, `tests/db_invariants.rs`).
  - Sync docs/ADRs for the consolidated `0001_init.sql` baseline and actor FKs (`docs/catalog.md`, `docs/customer-accounts.md`, `docs/supplier-accounts.md`, `docs/data-model.md`, `docs/glossary.md`, `docs/adr/0006-ledgers-are-append-only.md`, `docs/adr/0015-unified-double-entry-sub-ledger.md`, `docs/architecture/deployment.md`, `docs/security/data-classification.md`, `docs/operations/local-setup.md`, `docs/operations/deploy-and-rollback.md`).
- **S2 (PR #2 — `feat/s1b-credit-note-item-fks` -> `feat/s1a-init-actor-fks`)**:
  - Add `UNIQUE (sale_id, id, product_id)` on `sale_items`, `UNIQUE (id, sale_id)` on `credit_notes`, and on `credit_note_items`: `sale_id uuid NOT NULL`, `sale_item_id uuid NOT NULL`, `UNIQUE (credit_note_id, sale_item_id)` replacing `UNIQUE (credit_note_id, product_id)`, index on `(sale_item_id)`, composite FKs `(credit_note_id, sale_id) -> credit_notes(id, sale_id) ON DELETE RESTRICT` and `(sale_id, sale_item_id, product_id) -> sale_items(sale_id, id, product_id) ON DELETE RESTRICT`, and deferred constraint trigger `credit_note_items_fit_sale_line_check` enforcing `unit_price = sale_items.unit_price` and `SUM(quantity) <= sale_items.quantity`.
  - Wire `src/credit_notes/{model,repository}.rs`, regenerate `.sqlx/`, add schema/invariant tests (including deferred COMMIT check and index probe), and sync `docs/credit-notes.md`, `docs/data-model.md`, `docs/glossary.md`.
- **S3 (PR #3 — `feat/s1c-purchase-return-item-fks` -> `feat/s1b-credit-note-item-fks`)**:
  - Mirror S2 on `purchase_items`, `purchase_returns`, and `purchase_return_items`: `UNIQUE (purchase_id, id, product_id)`, `UNIQUE (id, purchase_id)`, `purchase_id uuid NOT NULL`, `purchase_item_id uuid NOT NULL`, `UNIQUE (purchase_return_id, purchase_item_id)`, index on `(purchase_item_id)`, composite FKs `ON DELETE RESTRICT`, deferred constraint trigger `purchase_return_items_fit_purchase_line_check` enforcing `unit_cost = purchase_items.unit_cost` and `SUM(quantity) <= purchase_items.quantity`.
  - Wire `src/purchase_returns/{model,repository}.rs`, regenerate `.sqlx/`, add schema/invariant tests (including index probe), and sync `docs/purchase-returns.md`, `docs/data-model.md`, `docs/glossary.md`.

## Tasks

- [x] **T1** (`S1`, PR #1 `feat/s1a-init-actor-fks`) — Consolidate `0002` into `0001_init.sql`, add 8 `users(id)` actor FKs, update/add tests & docs, run checks & RDD review | route: `gentle-ai-worker` | commit: `8014a9b` | RDD: `review-d2c2f72884763b6a` approved & burned
- [x] **T2** (`S2`, PR #2 `feat/s1b-credit-note-item-fks`) — Add `credit_note_items` composite FKs & deferred ceiling trigger, wire `src/credit_notes/`, `.sqlx/`, tests & docs, run checks & RDD review | route: `gentle-ai-worker` | commit: `cfa4a4c` | RDD: `review-a309c4b8c0a77207` approved & burned
- [x] **T3** (`S3`, PR #3 `feat/s1c-purchase-return-item-fks`) — Add `purchase_return_items` composite FKs & deferred ceiling trigger (`FOR NO KEY UPDATE`), wire `src/purchase_returns/`, `.sqlx/`, tests & docs, run checks & RDD review | route: `gentle-ai-worker` | commit: pending (this PR)

## Log

- **L1** (user, 2026-12-18): Requested senior review of sales & purchases data model, selected 6-slice ODD redesign with consolidated `migrations/0001_init.sql` (dev wipe via `down -v`), ran `docker compose down -v`, and authorized starting Slice 1.
- **L2** (parent, 2026-12-19): Combined Slice 1 prototype (`feat/sales-purchases-s1-item-actor-fks` @ `3c9a1a0`) passed full `make check` and independent high-risk verification (`mxtu6ffs-1-93ps`, 0 blockers), but hit native RDD `lens_context_budget_exceeded` as one 39-file candidate.
- **L3** (user, 2026-12-19): "partilo en 2-3 PRs encadenados" + selected `chain_strategy=stacked-to-main` (verified default branch `main`). Splitting cleanly into 3 independently reviewable stacked PRs (`s1a`, `s1b`, `s1c`).
- **L4** (parent, 2026-12-19): PR #1 (`feat/s1a-init-actor-fks`, commit `8014a9b`) passed all checks and native RDD review (`review-d2c2f72884763b6a`, lenses `review-risk` + `review-reliability`, approved & burned; 1 informational advisory `R1-inert-fixture-hash-literal` at `tests/common/mod.rs:17-19`). Branched `feat/s1b-credit-note-item-fks` from `8014a9b` and launched T2 worker.
- **L5** (parent, 2026-12-19): PR #2 (`feat/s1b-credit-note-item-fks`, commit `cfa4a4c`) passed all checks and native RDD review (`review-a309c4b8c0a77207`, lenses `review-risk` + `review-reliability`, approved & burned; 3 informational advisories: `R1-credit-line-ceiling-concurrency`, `R3-001` on raw-SQL concurrency lock `FOR NO KEY UPDATE`, `R3-002` on service-layer multi-line test). Branched `feat/s1c-purchase-return-item-fks` from `cfa4a4c` and launched T3 worker (proactively adding `FOR NO KEY UPDATE` on `purchase_items` inside `purchase_return_items_fit_purchase_line()`).
- **L6** (parent, 2026-12-19): PR #3 (`feat/s1c-purchase-return-item-fks`) implemented S3 (`purchase_return_items` composite FKs, deferred ceiling trigger with `FOR NO KEY UPDATE`, `src/purchase_returns/` wiring, `.sqlx/` refresh, `schema_baseline` 2/2, `db_invariants` 31/31 incl. `purchase_return_ceiling_is_checked_at_commit_not_insert`, `purchase_returns` 18/18, `credit_notes` 49/49, and synced docs). Committing PR #3 and running native RDD review.
