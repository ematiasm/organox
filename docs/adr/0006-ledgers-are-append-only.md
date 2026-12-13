---
title: 0006 — Ledgers are append-only, enforced by database triggers
owner: TBD
sources:
  - README.md
  - migrations/0002_init_functions_triggers.sql
verified: fca520e
status: current
---

# 0006. Ledgers are append-only, enforced by database triggers

- **Status:** accepted (extended by [ADR 0015](0015-unified-double-entry-sub-ledger.md))
- **Date:** 2026-12-03
- **Deciders:** TBD
- **Affects:** stock, unified financial ledger (`journal_entries`, `journal_lines`, `ledger_allocations`), credit notes, purchase returns

## Context

`README.md:95` states the invariant: "**Append-only ledgers:** stock, wallet movements, and account entries are never mutated in place — corrections are recorded as adjustments or returns." The rule is not a convention in the service layer — it is a trigger in the database: **six functions, attached by twelve triggers across twelve tables**. Every line reference below is to `migrations/0002_init_functions_triggers.sql`.

- `credit_notes_are_append_only()` — `:14-21`, on `credit_notes` (`:704`) and `credit_note_items` (`:698`)
- `customer_accounts_are_append_only()` — `:265-272`, on `customer_account_entries` (`:770`), `customer_account_allocations` (`:722`) and `customer_account_credit_refund_allocations` (`:752`)
- `purchase_returns_are_append_only()` — `:318-324`, on `purchase_returns` (`:806`) and `purchase_return_items` (`:800`)
- `stock_movements_are_append_only()` — `:424-431`, on `stock_movements` (`:842`)
- `supplier_accounts_are_append_only()` — `:674-681`, on `supplier_account_entries` (`:902`), `supplier_account_allocations` (`:860`) and `supplier_account_credit_refund_allocations` (`:884`)
- `wallet_movements_are_append_only()` — `:686-693`, on `wallet_movements` (`:926`)

Each raises on `UPDATE` or `DELETE`. The stock one reads "stock_movements is append-only: record an adjustment instead of rewriting history" (`migrations/0002_init_functions_triggers.sql:428`).

## Decision

History tables accept inserts only. A wrong entry is answered with a compensating entry — an `adjustment` movement, a return, a new credit note — never with an update.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Correct an entry in place | "An entry error is corrected with an `adjustment` movement, exactly as in a real warehouse: it leaves a trace of the correction" | `docs/catalog.md:54-55` |

## Consequences

- Good: no code path, migration or ad-hoc `UPDATE` can rewrite history; the guarantee holds even for a writer that bypasses the API.
- Good: every correction is itself a row with a reason, so an audit reads the sequence, not a final state (`docs/catalog.md:39-40`).
- Bad: a mistake is permanent as a row. The ledger only grows and every consumer must sum or interpret it, which is why `created_by` is a soft reference with no foreign key: "`ON DELETE SET NULL` would have to touch historical rows when a user is deleted, and the trigger would reject it" (`docs/catalog.md:57-61`).
- Bad: the ledger cannot verify that its author still exists (`docs/catalog.md:57-61`), so attribution is preserved but unverifiable against `users`.
