# Feature: Sales & Purchases Redesign — Slice 6 (Auditable Contra-Entry Reversals)

Branch base: `main` @ `762759c`
Scope: Standard accounting contra-entry reversals via `journal_entries.reverses_entry_id` for standalone account payments/receipts/credit refunds, credit notes, and purchase returns (authorized for `owner` and `manager` roles).

## Specs

- **S1 (Roadmap decision & role scope)**: Auditable contra-entry reversals for credit notes, purchase returns, and account payments/receipts via `journal_entries.reverses_entry_id`, allowed for both `owner` and `manager` roles. Completed sales and purchases continue to be corrected via credit notes and purchase returns, never directly reversed.
- **S2 (DB & ledger invariants)**:
  - Keep `migrations/0001_init.sql` as the single consolidated migration (no new migration file).
  - Append-only ledger remains intact: reversals post a new `journal_entries` row (`entry_type = 'reversal'`, `reverses_entry_id = orig.id`) with 1:1 mirrored `journal_lines` (`line_kind = 'reversal_leg'`, swapped `debit`/`credit`, preserving `account_id` and `payment_method_id`, `counterpart_line_id = orig_line.id`).
  - DB rejects double reversal (`UNIQUE (reverses_entry_id)`), self reversal, and reversing a reversal (`orig.entry_type = 'reversal'`).
  - `ledger_party_balances`, `ledger_allocations_validate_before_insert`, and `ledger_allocations_fit_bounds` ignore allocations whose source OR target journal entry is reversed, and reject new allocations touching reversed entries.
  - `credit_notes_fit_sale_total`, `credit_note_items_fit_sale_line`, `purchase_returns_fit_purchase_total`, and `purchase_return_items_fit_purchase_line` exclude reversed returns so freed quantities and totals can be re-returned.
  - Add `movement_reason` values `credit_note_reversal` (sign `-1`, requires `credit_note_id IS NOT NULL`) and `purchase_return_reversal` (sign `+1`, requires `purchase_return_id IS NOT NULL`), updating `stock_movements_source_matches_reason`, Rust `MovementReason::sign`, and every SQL stock availability query.
- **S3 (Reversal-safe read projections)**:
  - Add `Reversal` variant to `CustomerAccountEntryKind` and `SupplierAccountEntryKind` (eliminating statement panics on `JournalLineKind::ReversalLeg`).
  - Update all open-item / outstanding / receivables / payables / unapplied-credit / tender-allocation queries across `ledger`, `customer_accounts`, and `supplier_accounts` to exclude reversed entries and allocations touching reversed entries.
  - Project additive reversal metadata (`is_reversed`, `reversal_entry_id`, `reversed_at`, `reversal_reason`) via `LEFT JOIN journal_entries rev ON rev.reverses_entry_id = ...` on operational payments, customer receipts, supplier payments, credit notes, and purchase returns.
  - Enrich `GET /api/v1/wallets/{id}/movements` with distinct reversal movement kinds (`reversal_in`, `reversal_out`) and linked operational payment metadata via `reverses_entry_id`.
- **S4 (Standalone operational payment reversals)**:
  - `POST /api/v1/payments/{id}/reverse` (both `owner` and `manager`) reverses standalone operational account payments: `customer_receipt`, `customer_credit_refund`, `supplier_payment`, `supplier_credit_refund`.
  - Rejects document-coupled payment kinds (`sale_payment`, `purchase_payment`, `credit_note_refund`, `purchase_return_refund`) with `409 Conflict`.
  - Enforces idempotent retries, double-reversal `409 Conflict`, active downstream `credit_refund` consumption guard (`409 Conflict`), and active return tender-refund capacity guard (`409 Conflict`).
- **S5 (Credit note reversals)**:
  - `POST /api/v1/credit-notes/{id}/reverse` (both `owner` and `manager`) posts the contra journal entry (reversing AR and any wallet refund legs) and inserts `credit_note_reversal` stock movements.
  - Locks affected products `FOR UPDATE` in `product_id ASC` order and rejects with `409 Conflict` (`InsufficientStock`) if stock was already resold.
  - Enforces idempotent retries, double-reversal `409 Conflict`, zero-total (no journal entry) `409 Conflict`, and active downstream `credit_refund` guard (`409 Conflict`).
  - `creditable_lines`, `refunded_so_far`, and `remaining_tenders` exclude reversed credit notes so quantities/amounts can be re-credited.
- **S6 (Purchase return reversals)**:
  - `POST /api/v1/purchase-returns/{id}/reverse` (both `owner` and `manager`) posts the contra journal entry (reversing AP and any wallet refund legs) and inserts `purchase_return_reversal` stock movements restoring inventory.
  - Locks affected products `FOR UPDATE` in `product_id ASC` order.
  - Enforces idempotent retries, double-reversal `409 Conflict`, zero-total (no journal entry) `409 Conflict`, and active downstream `credit_refund` guard (`409 Conflict`).
  - `returnable_lines`, `returned_so_far`, and `remaining_tenders` exclude reversed purchase returns so quantities/amounts can be re-returned.
- **S7 (Frontend UI, i18n, and documentation)**:
  - Expose reverse actions (with confirmation + reason input, accessible to both `owner` and `manager`) and `Reversed` status/metadata badges across operational payments drawer (standalone account kinds only), credit notes views/dialogs, purchase returns views/dialogs, customer/supplier account statements, wallet movements, and stock movement labels.
  - Full `en.ts` and `es.ts` i18n coverage, unit tests, OpenAPI/TS schema regeneration (`SQLX_OFFLINE=true make fe-schema`), and up-to-date English docs (`docs/`).

## Tasks

- [x] **T1 (`s6a`)** — S1, S2 | Route: delegated (`gentle-ai-worker`, trigger: context backstop) | Branch: `feat/s6a-reversals-schema-and-ledger` -> `main` | Risk: High (items 1, 3) | Commit: `6f647d6`
- [x] **T2 (`s6b`)** — S1, S3 | Route: delegated (`gentle-ai-worker`, trigger: context backstop) | Branch: `feat/s6b-reversals-account-reads` -> `feat/s6a-reversals-schema-and-ledger` | Risk: High (item 3) | Commit: `a383312`
- [x] **T3 (`s6c`)** — S1, S4 | Route: delegated (`gentle-ai-worker`, trigger: context backstop) | Branch: `feat/s6c-reversals-payments-write` -> `feat/s6b-reversals-account-reads` | Risk: High (items 3, 4) | Commit: `df4ffd6`
- [x] **T4 (`s6d`)** — S1, S5 | Route: delegated (`gentle-ai-worker`, trigger: context backstop) | Branch: `feat/s6d-reversals-credit-notes` -> `feat/s6c-reversals-payments-write` | Risk: High (items 3, 4) | Commit: `b3a081b`
- [x] **T5 (`s6e`)** — S1, S6 | Route: delegated (`gentle-ai-worker`, trigger: context backstop) | Branch: `feat/s6e-reversals-purchase-returns` -> `feat/s6d-reversals-credit-notes` | Risk: High (items 3, 4) | Commit: `2d22e67`
- [x] **T6 (`s6f`)** — S1, S7 | Route: delegated (`gentle-ai-worker`, trigger: context backstop) | Branch: `feat/s6f-reversals-ui` -> `feat/s6e-reversals-purchase-returns` | Risk: none | Commit: `d720651`

## Log

- **L1 (user request verbatim)**: `"está todo, arrancá con el slice 6"`
- **L2 (baseline check)**: Verified `main` at `762759c` (`Merge pull request #325 from ematiasm/feat/s5j-payments-ui`), 0 open PRs, clean working tree. Mapped codebase via read-only explorer (`a5968b9c660e0ac1a62681ebe1458a8b`) and spot-checked `migrations/0001_init.sql` ledger tables, views, and triggers.
- **L3 (T1 verified)**: Committed `feat/s6a-reversals-schema-and-ledger` at `6f647d6`. Independent verifier (`bc106391d96a274c5141e8d7d9ecfd46`) approved with 0 blocking findings (fmt, clippy, 188 lib, 6/6 `reversals_ledger`, 47/47 `db_invariants`, 745 total integration tests, svelte-check 0 errors/warnings).
- **L4 (T2 verified)**: Committed `feat/s6b-reversals-account-reads` at `a383312`. Independent verifier (`37a7d0f0b55413ab5ad312f96e531798`) approved with 0 blocking findings (fmt, clippy, 188 lib, 5/5 `reversal_reads`, openapi byte-for-byte match, svelte-check 0 errors/warnings, 140/140 frontend unit tests). Handoff notes logged for T4/T5 (`refunded_so_far`/`returned_so_far`) and T6 (`customerStatementDocKind`/`supplierStatementDocKind` for reversed returns).
- **L5 (T3 verified)**: Committed `feat/s6c-reversals-payments-write` at `df4ffd6`. Independent verifier (`5bc181b49a5d902377a91ad78ecfe1c5`) approved with 0 blocking findings (fmt, clippy, 191 lib, 8/8 `reversals_payments`, 18/18 `openapi`, svelte-check 0 errors/warnings; AB-BA deadlock-free locking and Guard 1/Guard 2 audited).
- **L6 (T4 verified after B1 fix)**: Initial verifier (`08ff5cbe59c118c1f7c57049a36b7bee`) flagged B1 (AB-BA deadlock `40P01` between `credit_notes::reversals` and `credit_notes::create` on `products` vs customer advisory lock). Fixed both halves (`products FOR NO KEY UPDATE` in `credit_notes::reversals` and `products FOR SHARE` before `plan_settlement` in `credit_notes::create` for `product_quantities_are_valid()` trigger compatibility), added concurrent regression test (15/15 stress passes), amended `feat/s6d-reversals-credit-notes` to `b3a081b`, and verifier focused recheck returned `B1: RESOLVED`, `VERDICT: APPROVED` (6/6 `reversals_credit_notes`, 61/61 `credit_notes`, 192 lib, 18/18 `openapi`, svelte-check 0 errors/warnings).
- **L7 (T5 verified)**: Committed `feat/s6e-reversals-purchase-returns` at `2d22e67` (fixed `"deposit"` -> `"adjustment_in"` in `tests/reversals_purchase_returns.rs`). Independent verifier (`mxxhyqxo-1-17v4`) APPROVED with 0 blockers (22 files, `fmt`, `clippy`, 193 lib, 5/5 `reversals_purchase_returns`, 24/24 `purchase_returns`, 16/16 `openapi`, fe-schema byte-identical). Native RDD `review-e743bbbf63c71564` approved & burned (0 advisories).
- **L8 (T6 complete)**: Implemented S7 frontend reversal UI/i18n (`reversal-dialog.svelte`, Reverse actions + Reversed badges in operational payments, credit notes, purchase returns, account dialogs/statements; `reversal`/`reversal_in`/`reversal_out`/`credit_note_reversal`/`purchase_return_reversal` labels in `en`/`es`; 144 frontend unit tests, svelte-check 0/0, build OK) and synced docs (`catalog.md`, `payments.md`, `credit-notes.md`, `purchase-returns.md`).
