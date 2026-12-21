---
title: 0006 — Ledgers are append-only, enforced by database triggers
owner: TBD
sources:
  - README.md
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# 0006. Ledgers are append-only, enforced by database triggers

- **Status:** accepted (extended by [ADR 0015](0015-unified-double-entry-sub-ledger.md))
- **Date:** 2026-12-03
- **Deciders:** TBD
- **Affects:** stock, unified financial ledger (`journal_entries`, `journal_lines`, `ledger_allocations`), credit notes, purchase returns

## Context

`README.md:97` states the invariant: "**Append-only ledgers:** stock, wallet movements, and account entries are never mutated in place — corrections are recorded as adjustments or returns." The rule is not a convention in the service layer — it is a trigger in the database: **four functions, attached by nine triggers across nine tables**. Every line reference below is to `migrations/0001_init.sql`; the per-account customer, supplier and wallet ledgers now live in the unified double-entry sub-ledger tables (ADR 0015) and inherit the same append-only triggers there.

- `credit_notes_are_append_only()` — `:145-152`, on `credit_notes` (`:2009`) and `credit_note_items` (`:2002`)
- `purchase_returns_are_append_only()` — `:349-355`, on `purchase_returns` (`:2107`) and `purchase_return_items` (`:2100`)
- `stock_movements_are_append_only()` — `:460-466`, on `stock_movements` (`:2163`)
- `ledger_is_append_only()` — `:2192-2198`, on `ledger_accounts` (`:2588-2590`), `journal_entries` (`:2592-2594`), `journal_lines` (`:2596-2598`) and `ledger_allocations` (`:2600-2602`)

Each raises on `UPDATE` or `DELETE`. The stock one reads "stock_movements is append-only: record an adjustment instead of rewriting history" (`migrations/0001_init.sql:464`).

## Decision

History tables accept inserts only. A wrong entry is answered with a compensating entry — an `adjustment` movement, a return, a new credit note, or an auditable contra-entry reversal (`journal_entries.reverses_entry_id` with mirrored `reversal_leg` lines, paired with `credit_note_reversal` or `purchase_return_reversal` stock movements when reversing a return) — never with an update or delete.

Document-backed `stock_movements` rows carry at most one nullable typed source FK (`sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`), enforced by `stock_movements_single_source` and `stock_movements_source_matches_reason` (binding `return` and `credit_note_reversal` to `credit_note_id`, and `purchase_return` and `purchase_return_reversal` to `purchase_return_id`). Each FK uses `ON DELETE RESTRICT`, so a document referenced by stock history cannot be deleted, and manual movements leave all four columns `NULL`.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Correct an entry in place | "An entry error is corrected with an `adjustment` movement, exactly as in a real warehouse: it leaves a trace of the correction" | `docs/catalog.md:56-57` |

## Consequences

- Good: no code path, migration or ad-hoc `UPDATE` can rewrite history; the guarantee holds even for a writer that bypasses the API.
- Good: every correction is itself a row with a reason, so an audit reads the sequence, not a final state (`docs/catalog.md:39-42`).
- Bad: a mistake is permanent as a row. The ledger only grows and every consumer must sum or interpret it. Historical attribution cannot use `ON DELETE SET NULL` because that would touch historical rows and the trigger would reject it; instead all eight operational/ledger actor columns (`sales.created_by`, `sales.completed_by`, `purchases.created_by`, `purchases.completed_by`, `credit_notes.created_by`, `purchase_returns.created_by`, `stock_movements.created_by`, `journal_entries.created_by`) enforce `REFERENCES public.users(id) ON DELETE RESTRICT` (`migrations/0001_init.sql:1391-1451`), consistent with soft deactivation via `users.is_active` (ADR 0009).
- Good: every actor attribution stays verifiable against its `users` row, and a referenced user cannot be deleted while history points at them. `login_attempts.username` remains deliberately unlinked from `users` so failed login tracking cannot enumerate accounts.
