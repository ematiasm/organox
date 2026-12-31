---
title: 0005 — Derive stock from the movement ledger
owner: TBD
sources:
  - README.md
  - migrations/0001_init.sql
  - migrations/0015_stock_adjustments_enum.sql
  - migrations/0016_stock_adjustments.sql
  - src/catalog/repository.rs
verified: 13ca126
status: current
---

# 0005. Derive stock from the movement ledger

- **Status:** accepted
- **Date:** 2026-12-03
- **Deciders:** TBD
- **Affects:** catalog, stock, sales, purchases, credit notes, purchase returns, stock adjustments

## Context

`products` has no stock column (`migrations/0001_init.sql:672-696`). Stock is the signed sum of `stock_movements` (`migrations/0001_init.sql:834-845`), stated as the central decision of the catalog document: "`products` **has no** stock column. Stock is the signed sum of `stock_movements.signed_quantity`" (`docs/catalog.md`), with the query spelled out there. `README.md` states the same invariant in user terms: stock is always derived from the movement ledger, never stored.

The reasoning is in `docs/catalog.md`: "Storing `products.stock_actual` as an editable number guarantees that the DB and the physical warehouse will eventually disagree, and nobody will be able to explain why. With an append-only ledger, stock can always be reconstructed and audited, and each unit has a reason and an author."

## Decision

There is exactly one source of truth for quantity on hand: the movement rows. Nothing caches or stores a balance on the product. `quantity` itself is always positive, and the database derives the sign in the generated stored column `stock_movements.signed_quantity numeric(12,3)` for all 12 `movement_reason` values (`migrations/0016_stock_adjustments.sql`); `MovementReason::sign` mirrors the same mapping for Rust helpers. Every stock-sum query in `src/` reads `SUM(signed_quantity)` — earlier duplicated `CASE reason` expressions are retired.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| A stored, editable `products.stock_actual` | "guarantees that the DB and the physical warehouse will eventually disagree, and nobody will be able to explain why" | `docs/catalog.md` |

## Consequences

- Good: stock can always be reconstructed and audited, and each unit has a reason and an author (`docs/catalog.md`).
- Good: a miscount is corrected by a stock adjustment document, so the correction is itself visible history (`docs/catalog.md`).
- Bad: reading current stock is a `GROUP BY`, not a `SELECT` — the accepted cost, paid down by the index on `(product_id, created_at DESC)` (`docs/catalog.md`, `migrations/0001_init.sql:1733-1736`).
- Bad: a naive `SUM(quantity)` is wrong, because quantity never carries a sign; every reader must sum the DB-generated `signed_quantity` instead of re-implementing the reason's sign (`docs/catalog.md`). `min_stock` on `products` (`migrations/0001_init.sql:679`) is a threshold, not a balance.
