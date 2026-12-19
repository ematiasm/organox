# Sales & Purchases Redesign — Slice 2: Typed Document FKs (`stacked-to-main`)

Default branch (verified): `main` (`c3fa04d`)
Delivery strategy: `auto-chain` / `chain_strategy=stacked-to-main` (4 stacked PRs)
Test runner: `make check`

## Specs

- **S1 (PR #1 — `feat/s2a-stock-movement-fks` -> `main`)**:
  - Add four typed nullable foreign keys to `public.stock_movements` in `migrations/0001_init.sql`, all with `ON DELETE RESTRICT`:
    - `sale_id uuid REFERENCES public.sales(id) ON DELETE RESTRICT`
    - `purchase_id uuid REFERENCES public.purchases(id) ON DELETE RESTRICT`
    - `credit_note_id uuid REFERENCES public.credit_notes(id) ON DELETE RESTRICT`
    - `purchase_return_id uuid REFERENCES public.purchase_returns(id) ON DELETE RESTRICT`
  - Add constraints on `public.stock_movements`:
    - `stock_movements_single_source`: `CHECK (num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) <= 1)`
    - `stock_movements_source_matches_reason`: `reason = 'sale'` permits `sale_id` (nullable for manual movements) with the other 3 NULL; `reason = 'purchase'` permits `purchase_id` (nullable for manual movements) with the other 3 NULL; `reason = 'return'` requires `credit_note_id IS NOT NULL`; `reason = 'purchase_return'` requires `purchase_return_id IS NOT NULL`; `reason IN ('adjustment', 'loss')` requires all 4 FKs NULL.
  - Add four partial indexes (`stock_movements_sale_id_idx`, `stock_movements_purchase_id_idx`, `stock_movements_credit_note_id_idx`, `stock_movements_purchase_return_id_idx`) with `WHERE <col> IS NOT NULL`.
  - Wire typed source FKs in `src/catalog/`, `src/sales/repository.rs`, `src/purchases/repository.rs`, `src/credit_notes/repository.rs`, and `src/purchase_returns/repository.rs` (manual `record_movement` continues writing all 4 FKs as `NULL`).
  - Regenerate `.sqlx/` offline cache against an ephemeral database (do NOT wipe the local dev DB) and add/update schema, invariant, and integration tests (`tests/schema_baseline.rs`, `tests/db_invariants.rs`, and affected integration tests).
  - Sync affected docs (`docs/data-model.md`, `docs/catalog.md`, `docs/sales.md`, `docs/purchases.md`, `docs/credit-notes.md`, `docs/purchase-returns.md`, `docs/glossary.md`, `docs/adr/0006-ledgers-are-append-only.md`).
- **S2 (PR #2 — `feat/s2b-journal-entry-fks` -> `feat/s2a-stock-movement-fks`)**:
  - Replace `source_type` and `source_id` on `public.journal_entries` in `migrations/0001_init.sql` (dropping `journal_entries_source_pair`, `journal_entries_source_type_valid`, and `journal_entries_one_per_source`) with four typed nullable FKs (`sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`, each `REFERENCES ... ON DELETE RESTRICT`).
  - Add constraints on `public.journal_entries`:
    - `journal_entries_single_source`: `CHECK (num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) <= 1)`
    - `journal_entries_source_matches_type`: `sale_completion` requires `sale_id IS NOT NULL`, `purchase_completion` requires `purchase_id IS NOT NULL`, `credit_note` requires `credit_note_id IS NOT NULL`, `purchase_return` requires `purchase_return_id IS NOT NULL`, and all other `journal_entry_type` values (`receipt`, `payment`, `credit_refund`, `expense`, `wallet_adjustment`, `reversal`) require all 4 FKs NULL.
  - Add four partial unique indexes (`journal_entries_one_per_sale`, `journal_entries_one_per_purchase`, `journal_entries_one_per_credit_note`, `journal_entries_one_per_purchase_return`) with `WHERE <col> IS NOT NULL`.
  - Replace `(source_type, source_id)` with typed source handling in `src/ledger/{model,repository}.rs` and all journal-entry writers/readers (`sales`, `purchases`, `credit_notes`, `purchase_returns`, `customer_accounts`, `supplier_accounts`, `payments`), keeping HTTP/OpenAPI DTOs unchanged.
  - Regenerate `.sqlx/` offline cache against an ephemeral database, update/add schema, invariant, and integration tests, and sync affected docs/ADRs.
- **S3 (PR #3 — `feat/s2c-migrate-account-document-queries` -> `feat/s2b-journal-entry-fks`)**:
  - Add typed `charge_line_for_sale` and `charge_line_for_purchase` helpers in `src/ledger/{mod,repository}.rs` (retaining `journal_lines.document_id` and `charge_line_for_document` until S4).
  - Migrate all `customer_accounts` and `supplier_accounts` queries (`src/customer_accounts/repository/{reads,writes}.rs`, `src/supplier_accounts/repository/{reads,writes}.rs`) off `journal_lines.document_id` onto `journal_entries` typed FKs (`je.sale_id`, `je.purchase_id`).
  - Regenerate `.sqlx/` offline cache against an ephemeral database and sync `docs/customer-accounts.md` and `docs/supplier-accounts.md`.
- **S4 (PR #4 — `feat/s2d-drop-journal-line-document-id` -> `feat/s2c-migrate-account-document-queries`)**:
  - Remove untyped `document_id` and `journal_lines_document_id_idx` from `public.journal_lines` in `migrations/0001_init.sql`, eliminating the last untyped polymorphic UUID column in the ledger.
  - Remove `document_id`, `with_document`, and `charge_line_for_document` from `src/ledger/{mod,model,repository}.rs`; migrate `sales`, `purchases`, `credit_notes`, `purchase_returns`, and ledger return-refund helpers (`ReturnDocumentKind`) to `journal_entries` typed FKs.
  - Regenerate `.sqlx/` offline cache against an ephemeral database, update/add schema, invariant, and integration tests, and sync remaining docs/ADRs (`docs/adr/0015-unified-double-entry-sub-ledger.md`, `docs/data-model.md`, `docs/glossary.md`) and this logbook.

## Tasks

- [x] **T1** (`S1`, PR #1 `feat/s2a-stock-movement-fks`) — Add typed nullable document FKs, CHECK constraints, and partial indexes on `stock_movements`; wire repositories, `.sqlx/`, tests, and docs | route: `gentle-ai-worker` | commit: `0cfc1b3` | RDD: `review-f8f3410d80f4b520` approved & burned
- [x] **T2** (`S2`, PR #2 `feat/s2b-journal-entry-fks`) — Replace `journal_entries.(source_type, source_id)` with typed nullable document FKs, CHECK constraints, and partial unique indexes; wire repositories, `.sqlx/`, tests, and docs | route: `gentle-ai-worker` | commit: `e847be6` | RDD: `review-ff1587782e8fb9fd` approved & burned
- [x] **T3** (`S3`, PR #3 `feat/s2c-migrate-account-document-queries`) — Add typed charge lookup helpers and migrate `customer_accounts`/`supplier_accounts` queries off `journal_lines.document_id` onto `journal_entries` FKs; update `.sqlx/` and account docs | route: `gentle-ai-worker` | commit: `1931430` | RDD: `review-f22e926bf42f0207` approved & burned
- [x] **T4** (`S4`, PR #4 `feat/s2d-drop-journal-line-document-id`) — Drop `journal_lines.document_id` and migrate remaining ledger/sales/purchases/returns callers, `.sqlx/`, tests, docs, and logbook | route: `gentle-ai-worker` | commit: pending (this PR)

## Log

- **L1** (user, 2026-12-19): "Ya está todo mergeado en main. Ahora arranca con el slice 2"
- **L2** (parent, 2026-12-19): Read-only explorer (`mxuddo73-1-zo3b`) mapped all Slice 2 touchpoints. Key findings: `stock_movements` has no document link yet and allows manual `purchase`/`sale` movements; `journal_entries` uses `(source_type, source_id)`; `journal_lines.document_id` is the untyped polymorphic `document_id` and is 100% redundant once `journal_entries` holds typed document FKs. Splitting Slice 2 into stacked PRs to stay safely within RDD lens budgets and keep every PR independently reviewable and green.
- **L3** (parent, 2026-12-19): PR #1 (`feat/s2a-stock-movement-fks`, commit `0cfc1b3`) passed all checks and native RDD review (`review-f8f3410d80f4b520`, lenses `review-risk` + `review-reliability`, approved & burned, 0 advisories). Branched `feat/s2b-journal-entry-fks` from `0cfc1b3` and launched T2 worker.
- **L4** (parent, 2026-12-19): PR #2 (`feat/s2b-journal-entry-fks`, commit `e847be6`) passed all checks and native RDD review (`review-ff1587782e8fb9fd`, lenses `review-risk` + `review-reliability`, approved & burned; 1 informational advisory `R1-baseline-migration-continuity` at `migrations/0001_init.sql:954-957`). Branched `feat/s2c-drop-journal-line-document-id` from `e847be6` and launched T3 worker.
- **L5** (parent, 2026-12-19): Combined `s2c` (`da17909`, backed up on local `tmp/s2c-combined`) passed full `make check` (`--lib` 182/182, `--bins` 3/3, `--doc` 0/0, `--test config` 1/1, `--test integration` 661/661 in 117.09s, frontend 131/131 + check + build), but hit RDD preflight `lens_context_budget_exceeded` (no authority created) due to 51 `.sqlx/` paths + 27 source/test/doc paths. Splitting cleanly into PR #3 (`feat/s2c-migrate-account-document-queries`) and PR #4 (`feat/s2d-drop-journal-line-document-id`).
- **L6** (parent, 2026-12-19): PR #3 (`feat/s2c-migrate-account-document-queries`, commit `1931430`) passed all checks and native RDD review (`review-f22e926bf42f0207`, lenses `review-risk` + `review-reliability`, approved & burned, 0 advisories). Branched `feat/s2d-drop-journal-line-document-id` from `1931430` and launched T4 worker.
- **L7** (parent, 2026-12-19): PR #4 (`feat/s2d-drop-journal-line-document-id`) implemented S4 (dropped `journal_lines.document_id` and `journal_lines_document_id_idx`, zero remaining `document_id` occurrences in `migrations/` or `src/`, migrated remaining ledger/sales/purchases/returns callers, refreshed `.sqlx/`, `schema_baseline` 5/5, `db_invariants` 36/36, and focused suites green). Committing PR #4 and running full seam check + native RDD review.
