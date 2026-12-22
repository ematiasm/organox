---
title: Suppliers
owner: TBD
sources:
  - src/suppliers/**
  - src/search.rs
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Suppliers

The registry of the businesses and people the shop buys inventory from, and the
one place the purchase ↔ supplier link is documented from the registry's side.
The purchase's side (`docs/purchases.md`) covers how the link behaves during
draft editing and completion.

## Deactivated, never deleted

There is no route that deletes a supplier, and there never will be one without
a fresh decision. The only mutation that takes a supplier out of circulation is
`POST /suppliers/{id}/deactivate` (or `PATCH {"is_active": false}`), which
first checks the supplier's account under the ledger-account advisory lock
(`lock_supplier` on `suppliers.ledger_account_id`) and answers `409` while
`balance != 0` or `available_credit != 0` (the ledger's unapplied advance
credit) — even if an already-inactive supplier still carries an open position
(`docs/supplier-accounts.md`). Once settled, it sets `is_active = false` and
answers `204`, and repeated deactivation calls are idempotent (`204`).
Reactivation exists only as a field: `PATCH {"is_active": true}`; there is no
dedicated activate route.

Why: `purchases.supplier_id` points at this row. History
points at a supplier, and a row that disappears breaks it — the same reasoning
that keeps products and customers alive. The foreign key is `ON DELETE RESTRICT`:
the last line of defense if a `DELETE` ever appears.

The accepted cost: a supplier registered by mistake can only be edited or
deactivated. Deactivating does not free the document — the unique index below
matches inactive rows too — but `PATCH` can correct it, so a mistyped document
is fixed rather than worked around with a second row.

## The document is optional, unique, and case-blind

`tax_id` is optional: an informal supplier is still worth registering without a
tax document, so the column is nullable. When present, it is unique on
`upper(tax_id)` through a **partial** index (`WHERE tax_id IS NOT NULL`):

- **Partial** because any number of suppliers may have no document; only two
  with the same one are impossible.
- **`upper(tax_id)`** because a document has no meaningful case: a
  case-sensitive index would let the same supplier in twice by spelling the
  document differently.

An empty string never reaches the database: the service trims it and turns it
into `NULL` before writing, because `""` and `NULL` must not be two ways of
saying "no document" — the partial index treats them differently. The same
normalization applies to `email` and `phone`.

The index name is part of the contract: the repository maps a violation of
`suppliers_tax_id_unique` to the `409` "tax_id is already in use", so renaming
it breaks the error, not just the schema.

## The fields, and why there is no stored payable balance

`name`, `tax_id`, `email`, `phone`, `credit_limit` and `payment_term_days` —
the same core registry fields as `customers`.

A supplier carries no stored payable balance: `balance` and `available_credit`
returned by `GET /suppliers` and `GET /suppliers/{id}` are derived from the
unified ledger through the `ledger_party_balances` view on read, never written
to `suppliers` (`docs/supplier-accounts.md`). The credit limit and payment term
are stored policies, not a balance.

## The account is linked 1:1

`suppliers.ledger_account_id` is `NOT NULL UNIQUE` and references
`ledger_accounts(id)` `ON DELETE RESTRICT`. Creating a supplier creates its
`supplier_ap` ledger account in the same transaction
(`src/suppliers/repository.rs:create_supplier`), and the
`suppliers_ledger_account_kind_check` trigger refuses any other account kind.
The account's `balance` and `available_credit` both come from
`ledger_party_balances`; account writers take that ledger account's advisory
lock (`lock_supplier`). The ledger's own rules are in
`docs/supplier-accounts.md`.

The optional text fields keep the same pragmatic validation rules as
`customers`:

- **`email`** requires exactly one `@` with text on both sides and nothing else.
- **`phone`** has no format at all, only a length bound (≤ 40 chars).

## The credit limit: informational reference cap

`credit_limit` is an informational reference
cap on what the business expects to owe one supplier: `numeric(14, 2)`,
optional, never negative (`suppliers_credit_limit_not_negative`), at most two
decimals, and at most `999999999999.99`.

- **`NULL`** (the default) means no reference cap is recorded.
- **`>= 0`** records a reference ceiling for reporting and UI visibility.
  Unlike customer credit limits, `suppliers.credit_limit` does not hard-block
  on-account purchase completions (`POST /purchases/{id}/complete` only gates on
  whether the supplier is active).

## Payment terms: an optional default due date

`payment_term_days` is an optional default net term in days: `NULL` means no
default, `0` same day, and `1..=3650` adds that many days (validation rejects
anything outside `0..=3650`, and the column carries the same `CHECK`).
Attaching a supplier to a draft via `PUT /purchases/{id}/supplier` sets the
draft's `due_date = purchase_date + payment_term_days`, or clears it when the
term is `NULL` (`docs/purchases.md`, `src/purchases/repository.rs:226-244`).
No copy of the term is stored on the purchase: both attach and draft
purchase-date edits read the supplier's current registry `payment_term_days`.
Changing the registry term alone never writes to `purchases`. On a draft
purchase-date edit (`PUT /purchases/{id}/date`), the backend treats the stored
`due_date` as term-derived only when it still equals
`old_purchase_date + current_registry_payment_term_days`; only then does it
shift `due_date` to
`new_purchase_date + current_registry_payment_term_days`
(`src/purchases/repository.rs:264-328`). Detection is purely that value
comparison: a cleared `due_date`, a `NULL` term, a manual date that differs
from the computed value, or a stored date computed from a since-changed
registry term fails the equality and is preserved (a manual date that happens
to equal the computed value is indistinguishable from a derived one).
Completed purchases are never recalculated: the completion `purchase_date`
override leaves `due_date` unchanged unless an explicit `due_date` override is
sent (`src/purchases/repository.rs:1430-1446`).

## `include_inactive` and `PATCH` semantics

The list shows only active suppliers unless the caller sends
`include_inactive=true`, matching `/products` and `/customers`. Deactivation
hides a supplier from the default listing, never from `GET /suppliers/{id}`, so
historical purchases and detail links keep working.

`PATCH /suppliers/{id}` uses `COALESCE($n, column)` for text fields: absent
fields (and blank strings normalized to `None`) leave the stored value
untouched, so `tax_id`, `email`, and `phone` can be replaced, not cleared —
avoiding partial forms that accidentally erase fields they did not send.

`credit_limit` and `payment_term_days` are the deliberate tri-state exceptions:
an omitted field leaves the stored value untouched, an explicit `null` clears
it (no cap recorded for the limit, no default for the term), and a valid value
sets it. This serde-level presence rule is pinned by
`patch_credit_limit_tri_state_via_http` and
`payment_term_days_create_patch_tri_state_and_validation_via_http`.

## The purchase link: draft-only, required at completion

`PUT /purchases/{id}/supplier` attaches or clears a supplier on a draft with
`{"supplier_id": "<uuid>"}` or `{"supplier_id": null}`. The field must be
present (`422` if omitted). The guard lives in `WHERE status = 'draft'` of a
single `UPDATE`, so a closed purchase can never take a new supplier (`409`).
The supplier must exist (`404`) and be active (`409`).

Unlike sales (where a walk-in buyer is anonymous), completing a purchase
**requires** an active supplier: `POST /purchases/{id}/complete` rejects a
missing supplier (`422`) or a supplier deactivated mid-draft (`409`), and
freezes `supplier_name` and `supplier_tax_id` onto the purchase row in the same
`UPDATE` that flips `status = 'completed'`. While the purchase is a draft,
`PurchaseResponse.supplier_name` and `supplier_tax_id` read the live registry
values; once closed, reads use `CASE WHEN purchases.status = 'draft' THEN
suppliers.tax_id ELSE purchases.supplier_tax_id END` (never `COALESCE`), so
renaming a supplier or editing its tax ID never rewrites historical purchases,
and a supplier without a `tax_id` at completion stays `null` even if a tax ID
is added later. The database pins the tax-ID snapshot with
`purchases_supplier_tax_id_needs_its_supplier` and
`purchases_supplier_tax_id_not_blank`.

## API

All routes require a session (`401` without a cookie). There is no additional
role gate: registering and editing suppliers is operational work, matching
catalog and customers. Errors use `application/problem+json` (RFC 7807).

| Method | Route | Result |
|---|---|---|
| POST | `/api/v1/suppliers` | `201` with `{id}` (optional `credit_limit`, `payment_term_days`); `409` tax_id already in use; `422` invalid input |
| GET | `/api/v1/suppliers?search=&include_inactive=&limit=&offset=` | `200` `{items, limit, offset, total}` (each item includes derived `balance` and `available_credit`) |
| GET | `/api/v1/suppliers/{id}` | `200` `SupplierResponse` (with `credit_limit`, `balance`, `available_credit`); `404` unknown id |
| PATCH | `/api/v1/suppliers/{id}` | `204`; `404` unknown id; `409` tax_id taken, busy account, or deactivating with an open position; `422` invalid input |
| POST | `/api/v1/suppliers/{id}/deactivate` | `204`, idempotent; `404` unknown id; `409` open balance or unapplied credit, or busy account |
| GET | `/api/v1/suppliers/{id}/product-costs` | `200` `SupplierProductCostResponse[]` — read-only per-product cost history (`product_id`, product name/SKU/status, `previous_cost`, `current_cost`, `change_percent`, `current_cost_updated_at`, `last_purchase_id`) recorded from completed purchases with `unit_cost > 0`; `404` unknown id |
| PUT | `/api/v1/purchases/{id}/supplier` | `204`; `404` unknown purchase or supplier; `409` closed purchase or inactive supplier; `422` `supplier_id` omitted |

The payables account routes (`/suppliers/{id}/account`, `/payments`,
`/credit-refunds`, and `/accounts/payables`) are documented in
`docs/supplier-accounts.md`.

The list is ordered by `lower(name), id`, with `limit` defaulting to 50 and
clamped to 1–200. `total` uses `COUNT(*) OVER ()` with a fallback count when
`offset` is past the end of the result set, and `search` matches `name` or
`tax_id` case- and accent-insensitively: whitespace splits the box into words,
every word must match somewhere in those fields in any order, and `%`, `_` and
`\` are literal text, never wildcards, using the shared `src/search.rs`
normalization and escaping after the same trim, control-character strip,
whitespace collapse and 100-character cut every list search applies. A blank box
means no filter.

`SupplierResponse` fields: `id`, `name`, `tax_id`, `email`, `phone`,
`is_active`, `credit_limit` (`null` = unlimited, `"0.00"` = cash only;
informational only), `payment_term_days` (`null` = no default, `0` = same day,
`1..=3650` = +N days), `balance` (derived signed balance from
`ledger_party_balances`; positive = we owe the supplier, negative = advance
credit), `available_credit` (derived unapplied advance credit `U` — prepaid
overpayment not yet allocated to purchases, matching
`CustomerResponse.available_credit`, and distinct from the reference credit-limit
headroom `credit_limit - balance`), `created_at`, `updated_at`.

## Validation rules

| Field | Rule | Where |
|---|---|---|
| `name` | required, trimmed, 1–200 chars | service + `suppliers_name_not_blank` |
| `tax_id` | optional, trimmed, ≤ 32 chars, unique without case when present; empty → `NULL` | service + partial index `suppliers_tax_id_unique` |
| `email` | optional, trimmed, ≤ 254 chars, one `@` with text on both sides | service |
| `phone` | optional, trimmed, ≤ 40 chars, any format | service |
| `email`, `phone`, `tax_id` blank | stored as `NULL`, never `""` | service + `CHECK`s (`*_not_blank`) |
| `credit_limit` | optional, `>= 0`, at most two decimals, ≤ `999999999999.99`; `NULL` = unlimited, `0` = cash only (informational, not enforced); clearable through `PATCH` with an explicit `null` | service + `suppliers_credit_limit_not_negative` |
| `payment_term_days` | optional, `0..=3650`; `NULL` = no default, `0` = same day; clearable through `PATCH` with an explicit `null` | service + `suppliers_payment_term_days_check` |

## What is missing

- **Supplier lead times and manual price lists**: `GET /suppliers/{id}/product-costs`
  exposes per-product previous and current purchase costs derived from completed
  purchases (`product_supplier_costs`), and `GET /purchases?supplier_id=...`
  filters purchases by supplier, but there is no manual pre-purchase price list
  or lead-time registry.
- **Hard delete**: no route, by decision. A supplier created by mistake is
  deactivated (once its account position is zero), and its document stays taken
  until edited.
