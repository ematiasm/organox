---
title: 0016 — Stock adjustments and inventory ledger hardening
owner: TBD
sources:
  - migrations/0015_stock_adjustments_enum.sql
  - migrations/0016_stock_adjustments.sql
  - migrations/0017_stock_movements_require_source.sql
  - src/stock_adjustments/**
  - src/catalog/model.rs
  - src/catalog/repository.rs
  - src/sales/repository.rs
  - src/credit_notes/**
  - tests/stock_adjustments.rs
  - tests/db_invariants.rs
verified: 13ca126
status: current
---

# 0016. Stock adjustments and inventory ledger hardening

- **Status:** accepted
- **Date:** 2026-12-31
- **Deciders:** TBD
- **Affects:** catalog and stock, stock adjustments, sales, credit notes, database schema

## Context

The business needed to record stock losses, damages, expirations, and physical
count corrections without breaking the append-only movement ledger. Before this
change the only manual path was the sourceless
`POST /api/v1/products/{id}/movements` endpoint, which could write an
`adjustment` or `loss` row with no originating document. Inventory had several
other weaknesses found during the review:

- stock sums duplicated the reason-sign `CASE` expression in roughly ten SQL
  queries, so a new reason could be forgotten in one of them;
- sale movements stored the retail `unit_price` in `unit_cost`, and credit-note
  returns did not carry the original movement's cost;
- a product deactivated after a draft sale was created could still be sold;
- `stock_movements` had four typed document source FKs and allowed sourceless
  rows for `sale`, `purchase`, `adjustment`, and `loss`.

## Decision

1. **One reversible stock adjustment document with a typed reason.** Add
   `stock_adjustments` and `stock_adjustment_items` (`migrations/0015` and
   `0016`) with `stock_adjustment_reason` (`damage`, `expiration`, `loss`,
   `count_correction`) and `stock_adjustment_direction` (`in`, `out`). Loss
   reasons allow `out` items only; `count_correction` allows both directions.
   The header requires a non-blank note and stores a payload-verified
   idempotency key/hash. Items are append-only and unique per product. A header
   may transition once to reversed; reversal appends mirrored
   `loss_reversal` / `adjustment_reversal` / `adjustment_out_reversal`
   movements at the frozen item cost. All four endpoints require `AuthUser`
   only (owner or manager). Adjustments do not post to `journal_entries`;
   accounting remains intentionally decoupled.
2. **`signed_quantity` is the single source of truth for stock sign.** Add a
   generated stored `stock_movements.signed_quantity numeric(12,3)` column
   covering all 12 `movement_reason` values, and replace every duplicated
   `CASE reason` stock sum in `src/` with `SUM(signed_quantity)`.
3. **`unit_cost` records cost, not retail price.** Sale completion snapshots
   `products.cost`; credit notes carry the original sale movement's `unit_cost`
   (falling back to `products.cost` for legacy NULL rows); credit-note reversals
   carry the return movement's cost; stock adjustments snapshot `products.cost`
   and carry the frozen item cost into reversals.
4. **Retire sourceless manual movements.** Remove the manual
   `POST /api/v1/products/{id}/movements` path (the route is GET-only), add the
   fifth typed FK `stock_adjustments.id` / `stock_movements.stock_adjustment_id`
   and `MovementSource::StockAdjustment { id, doc_number }`, and add migration
   `0017_stock_movements_require_source.sql` with the `NOT VALID`
   `stock_movements_require_document_source` check so every new `sale`,
   `purchase`, `adjustment`, and `loss` row carries its document source.
5. **Re-check the active product under lock on sale completion.** Sale
   completion locks each product `FOR UPDATE` and refuses a deactivated product
   with `409 Conflict` before any stock, sale, or ledger write.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| A separate document per reason (damage, expiration, loss, count) | The operator chose one typed document; separate tables/endpoints would duplicate locking, idempotency, reversal, numbering, and UI | `odd/tasks/stock-adjustments.md` L3 |
| Keep `POST /api/v1/products/{id}/movements` alongside adjustments | Sourceless manual movements leave no document trail; the operator chose to retire the endpoint and move everything to adjustments | `odd/tasks/stock-adjustments.md` L3 |
| Compute the sign only in Rust/SQL readers | Duplicated `CASE reason` expressions drift whenever a reason is added; a DB generated column is the single authoritative definition | `migrations/0016_stock_adjustments.sql` |
| Post automatic shrinkage journal entries from adjustments | No inventory asset account or accounting policy was decided; posting automatically would invent accounting semantics | `docs/stock-adjustments.md` |

## Consequences

- Good: every new stock movement links to a real document, stock sums share one
  database sign definition, and stock adjustments are auditable and reversible
  without rewriting history.
- Good: `unit_cost` on the movement ledger now reflects acquisition/catalog cost
  rather than retail price, so valuation reports have consistent data to read.
- Bad: historical sourceless movements may still exist; migration `0017` is
  `NOT VALID` by design and does not retroactively reject them.
- Bad: inventory shrinkage is not reflected in `journal_entries`, and the
  inventory valuation report remains future work.
