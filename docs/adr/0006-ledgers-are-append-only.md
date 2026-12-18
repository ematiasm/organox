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

- `credit_notes_are_append_only()` — `:145-152`, on `credit_notes` (`:1944`) and `credit_note_items` (`:1937`)
- `purchase_returns_are_append_only()` — `:349-355`, on `purchase_returns` (`:2042`) and `purchase_return_items` (`:2035`)
- `stock_movements_are_append_only()` — `:460-466`, on `stock_movements` (`:2098`)
- `ledger_is_append_only()` — `:2127-2133`, on `ledger_accounts` (`:2523-2525`), `journal_entries` (`:2527-2529`), `journal_lines` (`:2531-2533`) and `ledger_allocations` (`:2535-2537`)

Each raises on `UPDATE` or `DELETE`. The stock one reads "stock_movements is append-only: record an adjustment instead of rewriting history" (`migrations/0001_init.sql:464`).

## Decision

History tables accept inserts only. A wrong entry is answered with a compensating entry — an `adjustment` movement, a return, a new credit note — never with an update.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Correct an entry in place | "An entry error is corrected with an `adjustment` movement, exactly as in a real warehouse: it leaves a trace of the correction" | `docs/catalog.md:56-57` |

## Consequences

- Good: no code path, migration or ad-hoc `UPDATE` can rewrite history; the guarantee holds even for a writer that bypasses the API.
- Good: every correction is itself a row with a reason, so an audit reads the sequence, not a final state (`docs/catalog.md:39-42`).
- Bad: a mistake is permanent as a row. The ledger only grows and every consumer must sum or interpret it, which is why `created_by` is a soft reference with no foreign key: "`ON DELETE SET NULL` would have to touch historical rows when a user is deleted, and the trigger would reject it" (`docs/catalog.md:59-63`).
- Bad: the ledger cannot verify that its author still exists (`docs/catalog.md:59-63`), so attribution is preserved but unverifiable against `users`.
