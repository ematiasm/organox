---
title: 0015 — Unified double-entry sub-ledger with full counterparty traceability
owner: TBD
sources:
  - migrations/0001_init.sql
  - src/ledger/mod.rs
  - docs/adr/0006-ledgers-are-append-only.md
verified: 769e235
status: current
---

# 0015. Unified double-entry sub-ledger with full counterparty traceability

- **Status:** accepted
- **Date:** 2026-12-13
- **Deciders:** ematiasm
- **Affects:** ledger, payments, wallets, customer accounts, supplier accounts, sales, purchases, credit notes, purchase returns

## Context

Previously, OrganoX maintained three separate single-entry financial tables (`wallet_movements`, `customer_account_entries`, `supplier_account_entries`) plus four separate allocation tables (`customer_account_allocations`, `customer_account_credit_refund_allocations`, `supplier_account_allocations`, `supplier_account_credit_refund_allocations`).

That design created a repeating class of structural defects:

1. **Fragmented payment traceability:** Upfront payments (`sale_payment` / `purchase_payment`) lived only in `wallet_movements` while drawer payments lived in both `wallet_movements` and `*_account_entries`. Refunding a drawer-funded return with `wallet_refund` left no entry in the counterparty statement (#272), and patching it required overloading `credit_refund` and subtracting paired rows on read-back.
2. **Duplicated balance formulas:** Every consumer re-implemented `balance`, `available_credit`, and `outstanding_total` across `customers`, `suppliers`, `customer_accounts`, and `supplier_accounts`, causing divergence bugs (e.g. `customers/repository.rs` omitting `credit_note_credit` from `received`).
3. **Asymmetric sign conventions:** `wallet_movements` stored unsigned amounts with signs hardcoded in SQL `CASE` expressions, while counterparty ledgers stored signed amounts with duplicated enums and triggers.
4. **Non-deterministic intra-transaction ordering:** Statements ordered by `(created_at, id)` where entries posted in the same transaction shared `now()` and relied on `Uuid::now_v7()` random sub-millisecond bits.
5. **No database-level balance proof:** A wallet movement could be inserted without its counterparty posting if application code missed a branch.

## Decision

Unify all financial books into a **four-table double-entry sub-ledger** backed by a single initial schema (`migrations/0001_init.sql`) and adopt **Option A (full AR/AP sub-ledger for registered counterparties)**:

1. **Core tables (`src/ledger/`):**
   - `ledger_accounts`: every wallet (`kind = 'wallet'`, `normal_side = 'debit'`), customer (`customer_ar`, `debit`), supplier (`supplier_ap`, `credit`), and system control account (`sales_revenue`, `purchases_cost`, `operating_expenses`, `manual_adjustments`) is a uniform account row. `wallets`, `customers`, and `suppliers` hold a `1:1` `ledger_account_id NOT NULL UNIQUE REFERENCES ledger_accounts(id) ON DELETE RESTRICT`.
   - `journal_entries`: one append-only header per atomic economic event, carrying a strictly monotonic `seq BIGINT GENERATED ALWAYS AS IDENTITY UNIQUE`, `entry_type`, optional typed document source (`sale_id`, `purchase_id`, `credit_note_id`, or `purchase_return_id`, at most one and matching `entry_type`, each `REFERENCES ... ON DELETE RESTRICT`), optional `reverses_entry_id UNIQUE` (non-self) for immutable contra-entry reversals, unified scoped idempotency `(idempotency_scope, idempotency_key)` (enforcing cross-kind `409` uniqueness per party/document scope), `note`, `created_by` (`REFERENCES public.users(id) ON DELETE RESTRICT`, `migrations/0001_init.sql:1403`), and `posted_at`.
   - `journal_lines`: append-only double-entry postings (`UNIQUE (entry_id, line_no)`, `debit >= 0`, `credit >= 0`, exactly one side `> 0`), explicit `line_kind` (`charge`, `payment`, `return_credit`, `return_refund`, `credit_refund`, `cash_leg`, `revenue_leg`, `purchases_leg`, `expense_leg`, `adjustment_leg`, `reversal_leg`), `payment_method_id` on tender `cash_leg` lines, and `counterpart_line_id` linking each AR/AP cash-backed line `1:1` to its `cash_leg` in the same entry with identical amount. Document drill-down joins `journal_entries` through `journal_lines.entry_id` and reads the typed source FK (`sale_id`, `purchase_id`, `credit_note_id`, or `purchase_return_id`) on the entry header.
   - `ledger_allocations`: single append-only open-item matching table (`source_line_id -> target_line_id`, `amount > 0`) within the same AR/AP account. Covers invoice/purchase payment matching, debt cancellation by returns, `return_refund` funding within the same entry, and `credit_refund` attribution against unapplied credit sources.

2. **Option A — Full AR/AP sub-ledger for registered counterparties:**
   - Every completed sale with a `customer_id` and every completed purchase posts its full total through `customer_ar` / `supplier_ap` (`charge` vs `revenue_leg` / `purchases_leg`). Each upfront tender posts a paired `payment` + `cash_leg` (`counterpart_line_id`) in the same entry and allocates `payment -> charge` immediately. Remaining open debt is auto-settled from unapplied credit.
   - Anonymous walk-in sales (`customer_id IS NULL`) post directly between `wallet` (`cash_leg`) and `sales_revenue` (`revenue_leg`), never touching AR.
   - Credit notes and purchase returns for registered counterparties always post a single `return_credit` line for the full return total, allocate against the original `charge` up to open debt, and for `wallet_refund` surplus post `return_refund` + `cash_leg` allocated from `return_credit` in the same entry. Tender refund capacity is derived from a single query over `ledger_allocations` targeting the document's `charge` line — eliminating the upfront-vs-drawer split completely.
   - Credit limits remain unchanged in behavior: checked only when `on_account > 0` increases the customer's balance above `credit_limit`.

3. **Database-enforced accounting invariants:**
   - Append-only triggers (`BEFORE UPDATE OR DELETE`) on `ledger_accounts`, `journal_entries`, `journal_lines`, and `ledger_allocations` (extending ADR 0006).
   - `DEFERRABLE INITIALLY DEFERRED` commit-time balance trigger enforcing `COUNT(*) >= 2`, `SUM(debit) = SUM(credit)` on every `journal_entry`, and exact per-account debit/credit mirroring on `reversal` entries.
   - `BEFORE INSERT` reversal guard (`journal_entries_validate_before_insert`) rejecting reversals of another reversal (`entry_type = 'reversal'`), alongside `UNIQUE (reverses_entry_id)` (no double reversal) and `journal_entries_not_self_reversal` (no self reversal).
   - `BEFORE INSERT` domain validation on `journal_lines` (normal-side sign rules, `cash_leg` wallet rules, exact-amount same-entry `counterpart_line_id` for non-reversal lines, and `reversal_leg` lines preserving `payment_method_id` and linking 1:1 to their original line via `counterpart_line_id`, backed by `journal_lines_one_ar_ap_per_cash_leg` and `journal_lines_one_reversal_per_line`) and `ledger_allocations` (same AR/AP account, valid source/target kinds, same-entry constraint for `return_refund`, and rejection of allocations referencing any reversed source or target entry).
   - `DEFERRABLE INITIALLY DEFERRED` ceiling and completeness triggers enforcing per-source/per-target allocation caps (ignoring allocations whose opposite side's entry is reversed so reopened charges and restored credits can be re-allocated), 100% allocation of every `return_refund` and `credit_refund` line, and cumulative return totals and per-line quantities bounded by the originating sale/purchase (excluding reversed credit notes and purchase returns so freed amounts and quantities can be re-returned).
   - Actor foreign keys: `sales.created_by`, `sales.completed_by`, `purchases.created_by`, `purchases.completed_by`, `credit_notes.created_by`, `purchase_returns.created_by`, `stock_movements.created_by`, `journal_entries.created_by`, and `payments.created_by` all enforce `REFERENCES public.users(id) ON DELETE RESTRICT`, consistent with soft deactivation via `users.is_active` (ADR 0009); `login_attempts.username` remains deliberately unlinked from `users`.
   - Single-source SQL views (`ledger_party_balances`, `ledger_wallet_balances`) backing all list, detail, statement, and aging queries so balances cannot diverge across endpoints. `ledger_party_balances` excludes reversed entries from `charged_total`/`credited_total` and excludes allocations touching reversed entries from `outstanding_total`/`available_credit`, preserving `balance = outstanding_total - available_credit` across reversals.
   - Typed document source integrity on `journal_entries`: four nullable document FKs (`sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`), each `ON DELETE RESTRICT`, with `journal_entries_single_source`, `journal_entries_source_matches_type`, and one partial unique index per document (`journal_entries_one_per_sale`, `journal_entries_one_per_purchase`, `journal_entries_one_per_credit_note`, `journal_entries_one_per_purchase_return`).
   - Strictly deterministic statement ordering by `(journal_entries.seq ASC, journal_lines.line_no ASC)`.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Patch `credit_refund` + `*_return_credit` pair on top of the old 7 tables | Overloads `credit_refund` semantics, bypasses `ensure_movement_backing`, requires read-back subtraction hacks, inflates gross totals, and leaves duplicated SQL and `customers/repository.rs` drift intact. |
| Option B (credit-only AR/AP sub-ledger on top of double-entry) | Keeps upfront payments off the counterparty ledger, preserving two separate funding paths (`upfront` vs `allocated`) and heuristic attribution for mixed-funded returns. |
| Full ERP chart of accounts with multi-currency and fiscal-period closing tables | Violates KISS for a single-business, single-currency POS/back-office app (ADR 0010). Can be layered later without breaking the four core tables. |

## Consequences

- Good: Every financial mutation is mathematically balanced at `COMMIT`; wallets and counterparty statements can never drift out of sync.
- Good: Upfront payments and drawer payments produce identical accounting structure, eliminating #272 and the entire class of mixed-funding attribution bugs.
- Good: One SQL view and one `src/ledger/` repository replace duplicated customer/supplier/wallet SQL and eliminate cross-endpoint `available_credit` drift.
- Good: Statement ordering `(seq, line_no)` is globally and intra-transaction deterministic.
- Bad: Registered counterparty statements now include fully cash-paid sales and purchases (`charge` + `receipt`/`payment` netting to zero), which is denser than a credit-only log (mitigated by clear line kinds and document links).
- Bad: Replacing 21 incremental migrations with a single `migrations/0001_init.sql` requires a clean database reset (`docker compose down -v`), acceptable because the project is still pre-production.
