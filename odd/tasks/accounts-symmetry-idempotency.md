# Accounts symmetry, idempotency hardening, and supplier credit limit (Issue #163)

Objective: Implement GitHub Issue #163 — align customer credit notes with supplier purchase returns (`surplus_mode`, `credit_note_credit`, FIFO credit, read summary, 409 error mapping), fix the inactive-supplier return dead-end, enforce payload-verified idempotency, and relax supplier `credit_limit` from a hard block.
Branch: `feat/accounts-symmetry-idempotency` · Delivery strategy: `ask-on-risk` · Test runner: `make check` (`cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `fe-check`) + `make fe-build`

## Specs

S1. Relax supplier `credit_limit`:
- `supplier_accounts::repository::authorize_credit` keeps `lock_supplier` and the active-supplier gate (`409` on inactive supplier) but no longer rejects on-account purchases when `balance + on_account > credit_limit`.
- `suppliers.credit_limit` remains stored and validated as an informational reference cap.

S2. Fix inactive-supplier (and inactive-customer) return dead-end:
- `POST /api/v1/purchases/{id}/returns` with `surplus_mode: "supplier_credit"` succeeds even when the supplier has since been deactivated, allowing purchases paid via `purchase_return_credit` to be returned and refunded out via `POST /api/v1/suppliers/{id}/credit-refunds`.
- Customer credit notes with `surplus_mode: "customer_credit"` likewise do not block inactive customers.

S3. Payload-verified idempotency on account writes:
- Store a canonical SHA-256 payload fingerprint (`idempotency_hash`) alongside `idempotency_key` on `customer_account_entries` and `supplier_account_entries` (covering receipts, supplier payments, customer credit refunds, and supplier credit refunds).
- Reusing an `idempotency_key` with a different payload (`amount`, `payment_method_id`, `allocations`, or `note`) returns `409 Conflict` instead of a silent `200 OK` replay.
- Frontend forms rotate/clear `idempotencyKey` and `refundIdempotencyKey` whenever inputs change after a failed submission.

S4. Credit notes symmetry with purchase returns:
- Migrations `0041_credit_note_surplus_enums.sql` and `0042_credit_note_symmetry_and_idempotency_hash.sql` add `credit_note_credit` to `customer_account_entry_kind`, `credit_note_surplus_mode` (`wallet_refund | customer_credit`) to `credit_notes`, split partial unique indexes for `credit_note` and `credit_note_credit`, and update allocation/refund triggers to accept `credit_note_credit`.
- `POST /api/v1/sales/{id}/credit-notes` accepts optional `surplus_mode` (default `wallet_refund`), acquires `lock_customer` only when `total > 0` and before inserting note/items/stock, returns `409 Conflict` on insufficient wallet refund capacity (never `500`), returns `422` for `customer_credit` on a walk-in sale (`customer_id IS NULL`), and under `customer_credit` writes `credit_note_credit` which auto-allocates FIFO against open sales before leaving `available_credit`.
- `GET /api/v1/sales/{id}/credit-notes` uses `REPEATABLE READ, READ ONLY`, clamps `refundable_total` with `.max(0)`, and exposes `sale_status`, `customer_id`, `customer_name`, `sale_outstanding`, `wallet_refundable_capacity`, and per-note `surplus_mode`, `debt_cancelled`, `credit_granted`.

S5. Frontend & Docs alignment:
- Credit note creation page (`operations/sales/[id]/credit-note/+page.svelte`) mirrors purchase return page with `sale_outstanding`, `wallet_refundable_capacity`, live settlement preview, `wallet_refund` vs `customer_credit` selector, and `debt_cancelled` / `credit_granted` columns.
- `customer-account-panel.svelte` and `account-document-dialog.svelte` render `credit_note_credit` entries cleanly.
- Update `openapi.json`, `frontend/src/lib/api/schema.d.ts`, `frontend/src/lib/api/client.ts`, and docs (`docs/credit-notes.md`, `docs/customer-accounts.md`, `docs/supplier-accounts.md`, `docs/purchase-returns.md`, `docs/suppliers.md`).

S6. Tests, build checks, and working-tree hygiene:
- RED→GREEN unit, integration, DB invariant, and OpenAPI tests for all 4 areas.
- Pass `make prepare`, `make fe-schema`, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `SQLX_OFFLINE=true cargo check --all-targets`, `cargo test`, `make fe-check`, and `make fe-build`.
- Preserve untouched pre-existing uncommitted files `frontend/src/lib/components/ui/sheet/sheet-content.svelte` and `sheet-overlay.svelte`.

## Tasks

| ID | Task | Specs | Route | Status | Commit |
|---|---|---|---|---|---|
| T1 | Create feature branch `feat/accounts-symmetry-idempotency` and tracking doc | S6 | inline | done | — |
| T2 | Relax supplier `credit_limit` and remove inactive-supplier return dead-end + tests | S1, S2, S6 | inline | done | `86ed410` |
| T3 | Add migrations `0041`–`0042` and payload-verified idempotency (`idempotency_hash`) on account writes + tests | S3, S4, S6 | inline | done | `67b7e62` |
| T4 | Align `credit_notes` with `purchase_returns` (`surplus_mode`, `credit_note_credit` FIFO, `for_sale` summary, `409` capacity) + `.sqlx/` + `fe-schema` + tests | S2, S4, S6 | inline | done | `b0d6dd3` |
| T5 | Frontend credit note surplus mode, `credit_note_credit` rendering, idempotency key rotation on edit, and docs | S3, S5, S6 | inline | done | `96cd299` |
| T6 | Full checks, independent read-only verification over `main..HEAD`, and ODD closure | S1–S6 | inline + verify | done | — |

## Log

L1. User authorization (verbatim):

> "mergue primero"
> "si"

L2. Pre-existing uncommitted files preserved untouched: `frontend/src/lib/components/ui/sheet/sheet-content.svelte`, `frontend/src/lib/components/ui/sheet/sheet-overlay.svelte`.
