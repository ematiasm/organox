---
title: 0005 — Derive stock from the movement ledger
owner: TBD
sources:
  - README.md
  - migrations/0001_init_tables.sql
  - migrations/0004_init_indexes_comments.sql
verified: b60b781
status: current
---

# 0005. Derive stock from the movement ledger

- **Status:** accepted
- **Date:** 2026-12-03
- **Deciders:** TBD
- **Affects:** catalog, stock, sales, purchases

## Context

`products` has no stock column (`migrations/0001_init_tables.sql:276-294`). Stock is the signed sum of `stock_movements` (`migrations/0001_init_tables.sql:420-431`), stated as the central decision of the catalog document: "`products` **has no** stock column. Stock is the signed sum of `stock_movements`" (`docs/catalog.md:3-6`), with the query spelled out at `docs/catalog.md:8-18`. `README.md:60` states the same invariant in user terms: "stock is always derived, never stored".

The reasoning is at `docs/catalog.md:3-6`: "Storing `products.stock_actual` as an editable number guarantees that the DB and the physical warehouse will eventually disagree, and nobody will be able to explain why. With an append-only ledger, stock can always be reconstructed and audited, and each unit has a reason and an author."

## Decision

There is exactly one source of truth for quantity on hand: the movement rows. Nothing caches or stores a balance on the product. The reason carries the sign — `quantity` itself is always positive and `MovementReason::sign` decides whether it adds or subtracts (`docs/catalog.md:46-49`).

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| A stored, editable `products.stock_actual` | "guarantees that the DB and the physical warehouse will eventually disagree, and nobody will be able to explain why" | `docs/catalog.md:3-6` |

## Consequences

- Good: stock can always be reconstructed and audited, and each unit has a reason and an author (`docs/catalog.md:22-23`).
- Good: a miscount is corrected by a movement, so the correction is itself visible history (`docs/catalog.md:37-38`).
- Bad: reading current stock is a `GROUP BY`, not a `SELECT` — the accepted cost, paid down by the index on `(product_id, created_at DESC)` (`docs/catalog.md:25-27`, `migrations/0004_init_indexes_comments.sql:297`).
- Bad: a naive `SUM(quantity)` is wrong, because quantity never carries a sign; every reader must apply the reason's sign (`docs/catalog.md:46-49`). `min_stock` on `products` (`migrations/0001_init_tables.sql:283`) is a threshold, not a balance.
