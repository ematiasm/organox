---
title: 0014 — Quantity rules follow the product unit
owner: TBD
sources:
  - migrations/0001_init.sql
  - migrations/0016_stock_adjustments.sql
  - src/catalog/validation.rs
  - src/catalog/service.rs
  - src/error.rs
  - docs/catalog.md
  - docs/data-model.md
  - tests/db_invariants.rs
verified: 13ca126
status: current
---

# 0014. Quantity rules follow the product unit

- **Status:** accepted
- **Date:** 2026-12-09
- **Deciders:** TBD
- **Affects:** catalog, sales, purchases, credit notes, purchase returns, stock adjustments, db schema

## Context

Every quantity in the schema is `numeric(12,3)`, and nothing in the database
said how a given product is measured. Two invalid states were representable by
any writer that bypassed the API: a quantity row for a `service` (which tracks
no stock), and a fractional quantity for goods sold by the whole unit (1.5
bottles). The Rust services already refused services, and the new fractional
rule is checked in Rust so the operator sees `422` where it happens
(`ValidationError::QuantityNotWhole`, `the quantity must be a whole number:
this product is measured in {unit}`) — but a service-layer check is not a
guarantee: direct SQL skips it, and a concurrent commit between the check and
the write slips past it.

The rule is also inherently cross-table: whether a `sale_items.quantity` is
valid depends on the referenced `products.kind` and on that product's unit row
(`product_units.allows_fractional`). Postgres `CHECK` constraints cannot
express it — they may not contain subqueries. A composite foreign key does not
help either: it only proves that a matching parent row exists; it cannot apply
the parent's `kind`/`allows_fractional` to the child's quantity, refuse a
quantity row for a service, or stop a unit change that orphans fractional
history.

## Decision

`products.unit_id` points at a new editable `product_units` table, defaulting
to the seeded whole-number `unit` row, and the quantity rules are enforced by
database triggers (migration `0016`):

- One function, `public.product_quantities_are_valid()`, attached
  `BEFORE INSERT OR UPDATE` to all six quantity tables (`stock_movements`,
  `sale_items`, `purchase_items`, `credit_note_items`,
  `purchase_return_items`, and `stock_adjustment_items` added by migration
  `0016`), raises `23514` when the product is a `service` or when the quantity
  is fractional for a unit that does not allow fractions.
- `public.products_keep_their_quantity_history_valid()` refuses turning a
  product with quantity history into a `service`, and refuses moving a product
  to a non-fractional unit while any of the six tables holds a fractional
  quantity for it; `public.products_are_consistent_with_their_unit()` applies
  the same whole-number rule to `min_stock`.
- `public.product_units_keep_their_identity()` makes `code` and
  `allows_fractional` immutable after creation and protects the seeded `unit`
  fallback from deactivation and deletion.

The child trigger reads the product with

```sql
SELECT p.kind, u.code, u.allows_fractional
FROM products p JOIN product_units u ON u.id = p.unit_id
WHERE p.id = NEW.product_id
FOR SHARE OF p;
```

Under `READ COMMITTED`, a plain read would let an `UPDATE products` (changing
the unit to a whole-number one, or the kind to `service`) and a concurrent
child `INSERT` write-skew past each other: each reads the other's
pre-transaction state, both commit, and the database ends up holding exactly
the invalid row this change exists to prevent. `FOR SHARE` conflicts with the
`FOR NO KEY UPDATE` that `UPDATE products` takes, so the two transactions
serialize. It does not conflict with the `FOR KEY SHARE` the foreign key takes
on the same row, so concurrent quantity writes for the same product keep
running in parallel.

A `23514` that reaches the API despite the Rust pre-checks is mapped to `409`
Conflict with a fixed message (`src/error.rs`); the trigger's own text, which
names internal ids, stays in the server log.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Mirror column + composite FK (denormalise the unit/kind onto each quantity row and FK to a matching parent key) | A composite FK only proves the parent row exists with the matching key. It cannot evaluate `quantity <> trunc(quantity)` against the parent's `allows_fractional`, refuse services conditionally, or guard the product-side transitions — and the mirrored values would need maintaining on every product update | migration `0016` header reasoning; `docs/data-model.md` invariants |
| Application-only validation (Rust checks, no triggers) | Direct SQL, scripts and migrations bypass the service layer entirely — that is how a `stock_movements` row for a service was already possible — and a concurrent commit between check and write is indistinguishable from a bypass | `docs/catalog.md` ("Units of measure"), `src/error.rs` `23514` mapping |
| `CHECK` constraints on the quantity tables | `CHECK`s cannot contain subqueries, and the rule needs the product row and its unit row | migration `0016` |

## Rollout note

Migration `0016` opens with a preflight that aborts the migration — listing the
affected products by name and id, with the table and row count for fractional
quantities (and the `min_stock` value for fractional minimums) — whenever
fractional data already exists. It never guesses a unit for someone else's
data: assigning the whole-number default would bury fractional history, and
the ledgers are append-only, so historical quantities cannot be rewritten to
fit. The resolution for fractional quantities is a mechanical follow-up
migration that seeds the units the shop needs and assigns them per product
before `0016` is re-applied. A fractional `min_stock` needs no schema help: it
is fixed with a plain `UPDATE` setting each listed minimum to a whole number,
then `0016` is re-applied. Splitting `0016` into a nullable step plus a later
`NOT NULL` migration would not help either: `migrate` applies every pending
migration in one run (there is no `--to`), so both steps would land in the
same deploy with no operator window in between. See
`docs/operations/deploy-and-rollback.md`.

## Consequences

- Good: the guarantee holds for every writer — API, script, migration or
  ad-hoc SQL — because it lives in one trigger function on the six quantity
  tables (`stock_adjustment_items` joined in migration `0016`), not in
  per-table copies of a check.
- Good: `FOR SHARE OF p` closes the write-skew hole without serialising
  ordinary quantity writes against each other (`FOR KEY SHARE` compatibility).
- Bad: residual deadlock risk. A transaction that updates one product row and
  writes quantities for another can take the locks in the opposite order and
  be aborted by Postgres with `40P01`. That failure is reported, not retried:
  there is no retry loop around the quantity writes, so the operator (or
  client) sees the error and decides whether to resubmit.
- Bad: every quantity write now reads and share-locks the product row, and a
  product edit waits behind in-flight quantity writes for that product. That
  is the price of serialising the two sides of the rule.
- Bad: migration `0016` can abort a deploy whose database already holds
  fractional quantities or a fractional `min_stock` (see the rollout note);
  until the follow-up migration (or the `min_stock` fix) is prepared, the
  deploy stays down with `migrate` failing and `app` not started.
