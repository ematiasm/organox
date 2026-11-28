# Catalog and stock

## The central decision: stock is not stored, it is calculated

`products` **has no** stock column. Stock is the signed sum of
`stock_movements`.

```sql
SELECT SUM(CASE reason
    WHEN 'purchase'        THEN quantity
    WHEN 'return'          THEN quantity
    WHEN 'adjustment'      THEN quantity
    WHEN 'sale'            THEN -quantity
    WHEN 'purchase_return' THEN -quantity
    WHEN 'loss'            THEN -quantity
END)
FROM stock_movements WHERE product_id = $1;
```

Storing `products.stock_actual` as an editable number guarantees that the DB and
the physical warehouse will eventually disagree, and nobody will be able to
explain why. With an append-only ledger, stock can always be reconstructed and
audited, and each unit has a reason and an author.

The accepted cost: "current stock" takes a `GROUP BY` instead of a `SELECT`.
With the `stock_movements (product_id, created_at DESC)` index and tens of
thousands of rows, it is negligible.

## The ledger is immutable, enforced by the DB

`stock_movements` rejects `UPDATE` and `DELETE` with a trigger:

```
ERROR:  stock_movements is append-only: record an adjustment instead of rewriting history
```

An entry error is corrected with an `adjustment` movement, exactly as in a real
warehouse: it leaves a trace of the correction.

A non-obvious corollary: `created_by` **has no foreign key**. The ledger is
immutable, so `ON DELETE SET NULL` would have to touch historical rows when a
user is deleted, and the trigger would reject it. Moreover, a movement's
attribution should not change because the account is later deleted. It is a
soft reference, and that is why it is correct.

## Sign: quantity is always positive

`quantity` has `CHECK (quantity > 0)`. The reason determines the sign, in one
place (`MovementReason::sign`):

| Reason | Effect | Purpose |
|---|---|---|
| `purchase` | `+` | Purchase from a supplier |
| `return` | `+` | Customer return (credit note) |
| `adjustment` | `+` | Inventory correction |
| `sale` | `−` | Sale to a customer |
| `purchase_return` | `−` | Return of purchased goods to a supplier |
| `loss` | `−` | Breakage, expiry, theft |

`return` and `purchase_return` cannot be recorded through the manual
`POST /api/v1/products/{id}/movements` endpoint (`422 Unprocessable Entity`):
they are written exclusively by credit notes and purchase returns so stock
history stays linked to its source document.

Storing negative quantities allows "a sale of -5" that adds stock: a sign error
waiting to happen. With positive quantity and a derived sign, that bug is only
representable if someone changes the reason.

## You cannot sell what is not available

Before inserting an outgoing movement, the service reads stock in the same
transaction and rejects it if there is not enough. The error message includes
the available and requested quantities.

```json
{"title":"Conflict","status":409,
 "detail":"insufficient stock: available 2.000, requested 3.000"}
```

To prevent two simultaneous sales of the last unit, the product row is locked
with `SELECT ... FOR UPDATE` before reading stock.

The `record_movement_waits_for_product_lock` test isolates that lock. Its
blocker takes `FOR KEY SHARE` instead of `FOR UPDATE`, and that is the mode the
`stock_movements` foreign key acquires on the parent row; a lock mode never
conflicts with itself, so the foreign key check can never wait here, whatever
the service does. `FOR KEY SHARE` conflicts with exactly one request,
`FOR UPDATE`, so a backend seen waiting for that row is waiting on the service's
own lock. The test reads the wait from `pg_locks` rather than assuming it from a
sleep, so it also fails when the movement never asks for the lock: removing
`FOR UPDATE` was verified to fail it. The business rule and the DB `CHECK` are
covered on their own by `sale_cannot_make_stock_negative`.

An earlier version of this test blocked with `FOR UPDATE`. The foreign key's own
`FOR KEY SHARE` conflicts with that too, so the test passed with the service's
lock removed: it proved serialization by *something*, not by the lock it was
named after. Do not weaken the blocker back to `FOR UPDATE`.

## Products vs services

One catalog, two types:

| | `product` | `service` |
|---|---|---|
| Stock | calculated | `null` (**not** `0`) |
| `min_stock` | allowed | forbidden (DB `CHECK`) |
| Movements | allowed | rejected by the service |

`stock: null` vs `stock: "0"` is not a stylistic detail: "not applicable" and
"zero units" are different, and the client needs to distinguish them to avoid
showing "out of stock" for a delivery service.

A service cannot receive movements either: the service layer checks this, backed
by the fact that `kind` is read inside the transaction.

## Cost, sale price and markup

Every catalog item — product or service — stores a manual `cost`. The sale
`price` and the markup percent are two ways of stating the same relationship:

```
price = round(cost * (1 + markup_percent / 100), 2)
```

`cost` and `price` are columns. The percent is **derived** from them on read
(`markup_percent`), so it can never disagree with the two numbers an operator
edits. Because three numbers describe two stored values, a request may name only
one side of the price:

| The request names | What happens |
|---|---|
| `cost` only | The price keeps the exact ratio it had to the previous cost |
| `price` only | The price is stored; `markup_percent` follows it on read |
| `markup_percent` only | The price is recomputed from the stored cost |
| `cost` + `markup_percent` | The same, priced from the cost being written |
| `price` + `markup_percent` | `422`: the sale price stated twice |

Rules that follow from it:

- A markup with no positive cost is `422`: there is no basis for a percentage.
- The first cost recorded for an item that already had a price does **not** move
  the price. The catalog predates `cost`; recording it is data entry, not a
  repricing. Its markup is then derived from the price that was already there.
- A cost edit preserves the exact ratio (`price_new = round(cost_new *
  price_old / cost_old)`) instead of reusing the rounded percent, so a cost
  change never shifts the margin by a cent through two roundings.
- A purchase never writes `cost`. `purchase_items.unit_cost` keeps what each
  purchase actually paid; the latest one is exposed as `last_purchase_unit_cost`
  so a client can flag a manual cost that drifted from reality.
- Rounding is half-away-from-zero to cents, the same rule as Postgres
  `ROUND(..., 2)` (`src/money.rs`).

## Deactivate, never delete

A product with movements is not deleted (`ON DELETE RESTRICT`). It is
deactivated: `is_active = false`, it disappears from default listings, and its
history remains intact. A product without history could be deleted, but the
only exposed operation is `deactivate`—less surface area, and an accidental
catalog deletion cannot be undone by definition.

## Money and quantities in JSON: strings, not numbers

Every decimal travels as a **string**:

```json
{"price": "1500.50", "cost": "1000.00", "markup_percent": "50.05", "stock": "12.5", "quantity": "12.5"}
```

An `f64` in JSON loses precision for money and fractional quantities. The client
parses to decimal (`decimal.js`, `Decimal` in Go, `BigDecimal` in Java).

Format by type:
- **money** (`price`, `cost`, `unit_cost`, `last_purchase_unit_cost`): always 2
  decimal places → `"1500.50"`
- **percents** (`markup_percent`): always 2 decimal places → `"35.00"`
- **quantities** (`stock`, `quantity`, `min_stock`): no trailing zeros → `"12.5"`

The column is `numeric(12,3)`, so `SUM` returns `"12.500"` without normalization;
applying it at the boundary avoids leaking a storage detail into the HTTP
contract.

## API

All routes require a session (401 without a cookie). Writing the catalog is
operational work: `owner` and `manager` can do it.

| Method | Route | Description |
|---|---|---|
| GET | `/api/v1/products` | List with calculated stock. Filters: `kind`, `search`, `include_inactive`, `limit`, `offset` |
| POST | `/api/v1/products` | Create |
| GET | `/api/v1/products/{id}` | Details with stock |
| PATCH | `/api/v1/products/{id}` | Updates only the fields supplied |
| POST | `/api/v1/products/{id}/deactivate` | Soft-deactivate, idempotent |
| GET | `/api/v1/products/{id}/movements` | History, newest first |
| POST | `/api/v1/products/{id}/movements` | Records a movement |

`limit` is capped at 200: a `limit` of 10 million is a DoS by query.

`search` is a case-insensitive substring match on the name, and the text is
escaped before it becomes a `LIKE` pattern (`src/search.rs`): `%` and `_` typed by
an operator are characters to find, not wildcards, so a product whose name
contains one is searchable like any other.

The list response is `{ items, limit, offset, total }`. `total` is how many
products the filters match **ignoring the page**, computed with
`COUNT(*) OVER ()` in the same query that returns the page — not a second round
trip and not a cached number. A client needs it to tell a full page from the last
one: `items.len()` alone cannot. When the requested page is past the end, the
page comes back empty and `total` is re-counted, so a stale `offset` reports the
real catalog size instead of `0`.

That last case is not hypothetical: the product list pages by `offset`, and a
product created or deleted between two requests is enough to leave a page link
pointing past the end.

Example of creation and stock entry:

```bash
curl -b jar.txt -X POST localhost:3000/api/v1/products \
  -H 'content-type: application/json' \
  -d '{"kind":"product","name":"Flour 000","sku":"HAR-001","cost":"1200.00","markup_percent":"25","min_stock":"10"}'

curl -b jar.txt -X POST localhost:3000/api/v1/products/<id>/movements \
  -H 'content-type: application/json' \
  -d '{"reason":"purchase","quantity":"50","unit_cost":"1200"}'
```

## Validation rules

| Field | Rule | Where |
|---|---|---|
| `name` | nonempty, ≤ 200 chars, trimmed | service |
| `sku` | ≤ 64 chars, unique when present, `""` → `NULL` | service + partial index |
| `price` | ≥ 0, ≤ 2 decimal places | service |
| `cost` | ≥ 0, ≤ 2 decimal places | service + `CHECK` |
| `markup_percent` | ≥ 0, ≤ 2 decimal places, ≤ 1 000 000 | service |
| `quantity` | > 0, ≤ 3 decimal places | service + `CHECK` |
| `note` | truncated to 500 chars (not rejected) | service |

An empty SKU is normalized to `NULL` so `""` and `NULL` are not two ways to say
"no SKU": the unique index is partial (`WHERE sku IS NOT NULL`), and the two
values would behave differently.

## What is missing

- **Editing a movement's reason**: unavailable by design. Correct it with an
  adjustment.
- **Inventory valuation report**: `unit_cost` exists per movement, so the data is
  there; the query and the decision on which cost to use (last, weighted average,
  FIFO) are missing.
- **Low stock alerts**: `low_stock` is calculated and exposed, but there is no
  notification.
- **Bulk catalog import**.
