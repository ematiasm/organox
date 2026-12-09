---
title: 0009 — Counterparties are deactivated, never deleted
owner: TBD
sources:
  - src/customers/mod.rs
  - src/suppliers/mod.rs
  - migrations/0003_init_constraints.sql
verified: fca520e
status: current
---

# 0009. Counterparties are deactivated, never deleted

- **Status:** accepted
- **Date:** 2026-12-03
- **Deciders:** TBD
- **Affects:** customers, suppliers, sales, purchases, accounts

## Context

The invariant is stated in the module docs: "Central module invariant: **a customer is deactivated, never deleted**. Sales and credit notes point at a customer row, and a row that disappears would break history" (`src/customers/mod.rs:3-6`) and "**a supplier is deactivated, never deleted**. Purchases point at a supplier row with `ON DELETE RESTRICT`, so there is no DELETE path here" (`src/suppliers/mod.rs:3-5`).

The operative route is `POST /customers/{id}/deactivate` (or `PATCH {"is_active": false}`), which checks the customer's account under the advisory lock, answers `409` while `balance != 0` or `available_credit != 0`, sets `is_active = false` and answers `204`; repeated calls are idempotent, and reactivation exists only as a field (`docs/customers.md:22-30`). The check itself reads the balances at `src/customers/service.rs:243` and the field is `available_credit` (`src/accounts/position.rs:25`); the feature document narrates the same rule under the name `unapplied_credit`. Suppliers behave identically (`docs/suppliers.md:23-32`). The database refuses deletion anyway: `sales.customer_id` and `purchases.supplier_id` are `ON DELETE RESTRICT` (`migrations/0003_init_constraints.sql:381`, `migrations/0003_init_constraints.sql:360`).

## Decision

Registry rows are retired with a boolean, never with a `DELETE`. History keeps pointing at them.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Delete a customer | "History points at a customer, and a row that disappears breaks it — the same reasoning that keeps a product with movements alive" | `docs/customers.md:32-36` |
| Delete a supplier and rely on cascade or `SET NULL` | `ON DELETE RESTRICT` is "the last line of defense if a `DELETE` ever appears, and a no-op while none does" | `docs/customers.md:35-36`, `docs/suppliers.md:36-37` |

## Consequences

- Good: sales, purchases, credit notes and account entries always resolve their counterparty, so aging and statement queries keep working (`docs/customers.md:32-36`).
- Good: deactivation is idempotent and reversible through the same field (`docs/customers.md:28-30`).
- Bad: an account with an open position cannot be retired at all — deactivation answers `409` while `balance != 0` or `available_credit != 0` (`src/customers/service.rs:243`, `docs/customers.md:25-28`).
- Bad: a registry row created by mistake stays forever. It can only be edited, and deactivation does not free its document because the unique index matches inactive rows too (`docs/customers.md:25-28`).
