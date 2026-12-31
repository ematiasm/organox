---
title: Catalog and stock
owner: TBD
sources:
  - src/catalog/**
  - src/money.rs
  - src/search.rs
  - migrations/0001_init.sql
  - migrations/0003_purchase_orders.sql
  - migrations/0015_stock_adjustments_enum.sql
  - migrations/0016_stock_adjustments.sql
  - migrations/0017_stock_movements_require_source.sql
  - src/stock_adjustments/**
  - tests/catalog.rs
  - tests/db_invariants.rs
verified: 13ca126
status: current
---

# Catalog and stock

## The central decision: stock is not stored, it is calculated

`products` **has no** stock column. Stock is the signed sum of
`stock_movements.signed_quantity`.

```sql
SELECT COALESCE(SUM(signed_quantity), 0)
FROM stock_movements WHERE product_id = $1;
```

`signed_quantity numeric(12,3)` is a `GENERATED ALWAYS AS (...) STORED NOT NULL`
column added by `migrations/0016_stock_adjustments.sql`; it encodes the sign of
all 12 `movement_reason` values in one place in Postgres. Every stock-sum query
in `src/` reads it, so no duplicated `CASE reason` expression remains.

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

An entry error is corrected with a stock adjustment document
(`stock_adjustments`), exactly as in a real warehouse: it leaves a trace of the
correction, and reversing a mistaken adjustment appends mirrored movements
instead of erasing the first rows.

`stock_movements.created_by` enforces `REFERENCES public.users(id) ON DELETE
RESTRICT` (`migrations/0001_init.sql:1450-1451`), matching every other
operational and ledger actor column in the schema (`migrations/0001_init.sql`,
`migrations/0003_purchase_orders.sql`, `migrations/0006_expenses.sql`,
`migrations/0008_payroll.sql`, `migrations/0011_debit_notes.sql`,
`migrations/0016_stock_adjustments.sql`), including
`stock_adjustments.created_by` and `stock_adjustments.reversed_by`. Users are
soft-deactivated (`users.is_active`) rather than deleted, so attribution stays
verifiable and immutable ledger history is never rewritten or orphaned.
`ON DELETE SET NULL` would have to touch historical rows, which the append-only
trigger rejects; `login_attempts.username` remains deliberately unlinked from
`users` so failed login tracking cannot enumerate accounts.

## Document source links

Each `stock_movements` row carries at most one nullable typed document source
foreign key: `sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`,
or `stock_adjustment_id` (the fifth, added by
`migrations/0016_stock_adjustments.sql`). All five use `ON DELETE RESTRICT` and
have a partial btree index (`WHERE <column> IS NOT NULL`).
`stock_movements_single_source` permits at most one non-null source, and
`stock_movements_source_matches_reason` binds each reason to its document:
`credit_note_id` for `return`/`credit_note_reversal`, `purchase_return_id` for
`purchase_return`/`purchase_return_reversal`, `stock_adjustment_id` for
`adjustment_out`/`adjustment_reversal`/`adjustment_out_reversal`/`loss_reversal`
(and permitted on legacy `adjustment`/`loss` rows), while forbidding the other
typed FKs on each reason.

Migration `0017_stock_movements_require_source.sql` adds the `NOT VALID` check
`stock_movements_require_document_source`: every new `sale` insert must carry
`sale_id`, every new `purchase` must carry `purchase_id`, and every new
`adjustment`/`loss` must carry `stock_adjustment_id`. Historical sourceless
rows predating the deployment remain valid and readable, but the sourceless
`POST /api/v1/products/{id}/movements` endpoint was retired (the route is
GET-only; `POST` answers `405 Method Not Allowed`).

`MovementResponse.source` exposes the link to clients as a tagged union:
`{ kind: "sale", id }`, `{ kind: "purchase", id }`,
`{ kind: "credit_note", id, sale_id }`,
`{ kind: "purchase_return", id, purchase_id }`, and
`{ kind: "stock_adjustment", id, doc_number }` (or `null` only for legacy
sourceless rows). A credit note, purchase return, or stock adjustment carries
its parent identifier (and the adjustment its `doc_number`) so a client can open
the originating screen without a second lookup.

## Sign: quantity is always positive, `signed_quantity` carries the sign

`quantity` has `CHECK (quantity > 0)`. The reason determines the sign in
Postgres through the generated column `signed_quantity`, which is the single
source of truth for stock sums; `MovementReason::sign` mirrors the same mapping
for Rust-side helpers:

| Reason | Effect | Purpose |
|---|---|---|
| `purchase` | `+` | Purchase from a supplier |
| `return` | `+` | Customer return (credit note) |
| `purchase_return_reversal` | `+` | Reversal of a purchase return (restores stock) |
| `adjustment` | `+` | Count correction adding stock |
| `loss_reversal` | `+` | Reversal of a loss/damage/expiration adjustment (restores stock) |
| `adjustment_out_reversal` | `+` | Reversal of a negative count correction (restores stock) |
| `sale` | `−` | Sale to a customer |
| `purchase_return` | `−` | Return of purchased goods to a supplier |
| `credit_note_reversal` | `−` | Reversal of a credit note (removes goods) |
| `loss` | `−` | Breakage, expiry, theft (stock adjustment) |
| `adjustment_out` | `−` | Count correction removing stock |
| `adjustment_reversal` | `−` | Reversal of a positive count correction |

Every movement now comes from a document. The manual
`POST /api/v1/products/{id}/movements` endpoint was retired in favor of
`stock_adjustments` (`docs/stock-adjustments.md`): `GET
/api/v1/products/{id}/movements` remains, `POST` answers `405 Method Not
Allowed`, and new inserts are required by
`stock_movements_require_document_source` (migration 0017) to carry the
matching document FK. Historical sourceless rows may still exist and read as
`source: null`.

Storing negative quantities allows "a sale of -5" that adds stock: a sign error
waiting to happen. With positive quantity and a DB-generated `signed_quantity`,
that bug is only representable if someone changes the reason.

## You cannot sell what is not available

Before inserting an outgoing movement, the service reads stock in the same
transaction and rejects it if there is not enough. The error message includes
the available and requested quantities.

```json
{"title":"Conflict","status":409,
 "detail":"insufficient stock: available 2, requested 3"}
```

To prevent two simultaneous sales of the last unit, the product row is locked
with `SELECT ... FOR UPDATE` before reading stock.

The `stock_adjustment_waits_for_product_lock` test in `tests/catalog.rs` isolates
that lock. Its blocker takes `FOR KEY SHARE` instead of `FOR UPDATE`, and that
is the mode the `stock_movements` foreign key acquires on the parent row; a lock
mode never conflicts with itself, so the foreign key check can never wait here,
whatever the service does. `FOR KEY SHARE` conflicts with exactly one request,
`FOR UPDATE`, so a backend seen waiting for that row is waiting on the service's
own lock. The test reads the wait from `pg_locks` rather than assuming it from a
sleep, so it also fails when the movement never asks for the lock: removing
`FOR UPDATE` was verified to fail it. Stock adjustments apply the same product
lock and enforce sufficient stock on outgoing lines regardless of
`allow_out_of_stock_sales`.

An earlier version of this test blocked with `FOR UPDATE`. The foreign key's own
`FOR KEY SHARE` conflicts with that too, so the test passed with the service's
lock removed: it proved serialization by *something*, not by the lock it was
named after. Do not weaken the blocker back to `FOR UPDATE`.

## Products vs services

One catalog, two types:

| | `product` | `service` |
|---|---|---|
| Stock | calculated | `null` (**not** `0`) |
| `min_stock` / `max_stock` | paired bounds allowed | both forbidden (DB `CHECK`) |
| `unit_id` | required; decides whether quantities may be fractional | required, display only — a service never records a quantity |
| Movements | allowed | rejected by the database |

`stock: null` vs `stock: "0"` is not a stylistic detail: "not applicable" and
"zero units" are different, and the client needs to distinguish them to avoid
showing "out of stock" for a delivery service.

A service cannot receive movements either. The service layer refuses them, and
the database now refuses them too: one trigger function on `stock_movements`
(and on the six document-line tables: `sale_items`, `purchase_items`,
`credit_note_items`, `purchase_return_items`, `purchase_order_items`, and
`stock_adjustment_items`) raises `23514` for any quantity row naming a service,
so direct SQL cannot slip a movement past the API. Turning a product with stock
movements or sale, purchase, credit-note, purchase-return or stock-adjustment
item history into a `service` is rejected the same way at the database level.

## Stock bounds (`min_stock` / `max_stock`)

`products.min_stock` and `products.max_stock` are one paired setting:

- Both are `null` (disabled) or both are present; a create or `PATCH` naming
  only one side is `422`.
- `max_stock >= min_stock >= 0`, both fit `numeric(12,3)` up to the quantity
  ceiling, and both must be whole numbers when the product's unit does not
  allow fractions (`minimum/maximum stock must be a whole number in {unit}`).
- Services keep both `null` (`a service does not track stock`); the database
  enforces the pairing (`products_stock_bounds_paired`), bounds
  (`products_max_stock_not_negative`, `products_max_stock_gte_min_stock`),
  service rule (`products_service_has_no_max_stock`) and unit integrality as
  backstops.
- Migration 0003 backfills every existing product that had `min_stock` set with
  `max_stock = min_stock` before enforcing the pairing.
- On `PATCH /api/v1/products/{id}`, bounds are tri-state as a pair: omitting
  both leaves them untouched, sending both values replaces them, and sending
  both `null` clears them. Partial or mixed requests (one side absent, or one
  cleared and the other set) are rejected with `422`.

`low_stock` still compares calculated stock against `min_stock` only. Pedido
generation uses `min_stock` as the reorder flag and targets `max_stock`
(`docs/purchases.md`). Product reads expose `max_stock` wherever `min_stock` is
exposed (detail, list, search/group members).

## Units of measure

Every product and service carries a `unit_id` pointing at `product_units`, a
flat configuration table in the shape of `categories`. Units are data, not an
enum: a shop can create its own, and the product drawer offers the active ones
(plus the current one on an edit, even if it has since been deactivated).

| Column | Rule |
|---|---|
| `code` | Short symbol (`g`, `kg`); nonblank, trimmed, ≤ 16 chars; unique case-insensitively across active and inactive rows |
| `name` | Operator-facing label; nonblank, trimmed; unique case-insensitively across active and inactive rows |
| `allows_fractional` | Whether quantities for a product in this unit may be fractional. Defaults to `false` |
| `is_active` | Defaults to `true`; deactivation is a flag, never a delete |

`migrations/0001_init.sql` seeds six units with fixed ids, `code` and `name`
both the symbol (unit names are operator data and are never translated; rename
the row if the shop wants "Kilogramo"):

| `code` | `allows_fractional` |
|---|---|
| `unit` | `false` |
| `g` | `true` |
| `kg` | `true` |
| `ml` | `true` |
| `l` | `true` |
| `m` | `true` |

`kg` and `l` are seeded alongside `g` and `ml` because `price` and `cost` are
`numeric(12,2)`: a price per gram would not be representable, while
`numeric(12,3)` quantities keep gram/millilitre precision when the unit is
`kg`/`l`.

`code` and `allows_fractional` are fixed at creation. Sending either on
`PATCH /product-units/{id}` is `422`, and the database trigger
`product_units_keep_their_identity` raises `23514` on any later change, so a
script or migration cannot silently invalidate historical quantities. Only
`name` and `is_active` can change afterwards.

`products.unit_id` is `NOT NULL` with the seeded `unit` row as its default, so a
product created without a unit — and every product that predates units — is
measured in whole units. That row is the fallback: it cannot be deactivated
(`409` from both `POST /product-units/{id}/deactivate` and
`PATCH /product-units/{id}` with `{"is_active": false}`, through one shared service guard) and the
database trigger refuses its `DELETE` as well, because it is the column
default and a dangling default would break later product inserts. Deactivating
any other unit in use is allowed: existing products keep it, and assigning it
to a product afterwards is `422`.

The unit decides the shape of quantities. A product whose unit does not allow
fractions takes whole quantities only — in a stock adjustment, on a sale or
purchase line, on a credit-note or purchase-return line — and its `min_stock`
and `max_stock` must be whole too. The service answers `422` at the moment the quantity is
entered (`docs/sales.md`, `docs/purchases.md`, `docs/stock-adjustments.md`); the same rules are database
triggers, and a `23514` that slips past the service checks (a concurrent commit
in between) is answered `409` with a fixed message, never a `500`. Moving a
product to a non-fractional unit while it already has fractional quantities is
`409` (`the unit … does not allow fractions and this product already has
fractional quantities`), and the database trigger is the backstop.

A service may carry any unit: it is display data only, because a service never
reaches a quantity table.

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
- A purchase never writes `cost` automatically. `purchase_items.unit_cost`
  keeps what each purchase actually paid, `product_supplier_costs` records the
  previous and current positive unit cost per `(product_id, supplier_id)`
  (read-only via `GET /api/v1/products/{id}/supplier-costs`), and
  `POST /api/v1/purchases/{id}/complete` returns `cost_changes[]` with suggested
  prices computed through `resolve_cost_and_price`. The operator can apply
  selected updates atomically via `POST /api/v1/products/bulk-pricing`, which
  reuses `resolve_cost_and_price`, propagates `share_cost` and `share_price`
  groups under the same global lock order (`product_groups` ASC → `products`
  ASC), rejects conflicting costs within the same `share_cost` group and
  conflicting prices within the same `share_price` group (`422`), and requires
  `confirm_group_sync: true` (`409` otherwise) for sibling cost or price
  rewrites. A `share_price` group expands, locks and updates every member,
  inactive ones included: one named sale price is written to every member
  (including requested items without a price) even when only the price changes
  relative to cost; with no named price the group's current shared price is
  preserved (falling back to the margin-ratio rule only when the group has no
  shared price yet), and a `share_cost` propagation carries that shared price
  to every member instead of recomputing ratio-derived sibling prices. A
  `share_cost`-only group keeps its baseline rule: a single named sale price
  spreads only with the confirmed cost change, while conflicting prices or no
  named price keep each sibling's own margin ratio.
- Rounding is half-away-from-zero to cents, the same rule as Postgres
  `ROUND(..., 2)` (`src/money.rs`).

## Deactivate, never delete

A product with movements is not deleted (`ON DELETE RESTRICT`). It is
deactivated: `is_active = false`, it disappears from default listings, and its
history remains intact. A product without history could be deleted, but the
only exposed operation is `deactivate`—less surface area, and an accidental
catalog deletion cannot be undone by definition.

## Product groups

`product_groups` sits **above** `products`, one group to N products. `products`
stays the atomic sellable/stockable SKU: every variant keeps its own row, SKU,
stock ledger and stock bounds (`min_stock`/`max_stock`), and `stock_movements`, `sale_items`,
`purchase_items`, `credit_note_items` and `purchase_return_items` are untouched.
The group only names the relationship and states its policies: `share_cost`,
`share_price` and `share_category` keep the corresponding member values in step
by propagation instead of storing a shared value on the group row.

```sql
CREATE TABLE public.product_groups (
    id             uuid PRIMARY KEY,
    name           text NOT NULL CHECK (btrim(name) <> ''),
    description    text,
    share_cost     boolean NOT NULL DEFAULT false,
    share_price    boolean NOT NULL DEFAULT false,
    share_category boolean NOT NULL DEFAULT false,
    is_active      boolean NOT NULL DEFAULT true,
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now()
);
```

`product_groups` — including `share_price` — is created in
`migrations/0001_init.sql:618-629`, the single consolidated pre-production
baseline migration.

`products.group_id` is **nullable** and `ON DELETE RESTRICT`: a standalone
product and every service have `group_id = NULL`, and a group that still has
members cannot be deleted (groups are deactivated, never deleted). Two shapes
both work:

| Shape | Example |
|---|---|
| Retail variants | `"Gomitas Mogul Ositos"` -> `Osito`, `Osito Extreme`, `Ositos Frutal` |
| Cross-reference equivalents | `"Oil Filter VW/Audi ..."` -> `Bosch 0986B00018`, `Wega WO-370`, `Mann-Filter W 719/5`, `Mahle OC 47` |

A service never belongs to a group: `CHECK (kind <> 'service' OR group_id IS
NULL)`. Mixing a delivery service into a group of stockable equivalents would
make "which variants can I sell from stock?" unanswerable.

The membership index is **partial**, because most rows do not carry the column:

```sql
CREATE INDEX products_group_id_idx ON public.products (group_id)
    WHERE group_id IS NOT NULL;
```

### Substring search and its trigram indexes

The migrations enable `pg_trgm` and index the four texts every search reads
with `gin_trgm_ops`. Search runs through `public.search_matches(tokens, haystack)`,
which folds accents and case on both sides and requires every whitespace-separated
word from the box to match somewhere in the record's searched fields, in any order.
Without the trigram indexes, the `ILIKE '%word%'` inside that helper cannot use a
B-tree: a leading wildcard turns every search into a sequential scan.

| Index | Serves |
|---|---|
| `products (name)` | product and variant name search |
| `products (sku) WHERE sku IS NOT NULL` | SKU search (partial: `NULL` SKUs are never searched) |
| `products (barcode) WHERE barcode IS NOT NULL` | barcode search (partial: `NULL` barcodes are never searched) |
| `product_groups (name)` | group name search |

### `share_cost`

The three group policies are `share_cost`, `share_price` and `share_category`,
all default `false`. None of the shared values is stored on the group row:
`products.cost`, `products.price` and `products.category_id` stay the read
contracts, and each shared value is derived from the members (the single
distinct non-null member value when they agree).

| Rule | Behavior |
|---|---|
| `share_cost = false` | Cost edits stay on the edited product, exactly as before groups existed |
| `share_cost = true`, edit with `confirm_group_sync: false` | `409 Conflict`; the detail names how many other variants would change |
| `share_cost = true`, edit with `confirm_group_sync: true` | The new cost is written to every member, inactive ones included |
| Editing only `price` or `markup_percent` | Never propagates through `share_cost`; it is a group write only when `share_price` is on |
| Enabling on divergent members, no `cost` | `422`: there is no single cost to agree on |
| Enabling with `cost` | Every member receives it atomically, inactive ones included, each keeping its own margin ratio; when `share_price` is also on, the group's shared sale price is preserved instead of recomputing each member's ratio |
| Creating/joining a shared-cost group with no `cost` | The group's cost is inherited and the pricing rule is applied to that product |
| Creating/joining with a conflicting `cost` | `422`: a create or an assign cannot propagate, only a confirmed PATCH can |

Propagation reaches **inactive members too**, so reactivating a variant never
resurrects a stale cost. A member without a prior cost keeps its price: there is
no ratio to preserve.

### `share_price`

The third policy, default `false`, mirrors `share_cost` for the sale price. The
group stores **no** price either: the shared price is derived from the members
(the single distinct non-null member price when they agree), and the computed
`products.price` stays the stored column.

| Rule | Behavior |
|---|---|
| `share_price = false` | Price edits stay on the edited product |
| `share_price = true`, edit with `confirm_group_sync: false` | `409 Conflict`; the detail names how many other variants would change price. This covers a supplied `price`, a price derived by `markup_percent`, and a price moved by a cost edit's ratio |
| `share_price = true`, edit with `confirm_group_sync: true` | The resolved sale price is written to every member, inactive ones included |
| Editing something that keeps the stored price | Needs no confirmation and does not propagate |
| Enabling on divergent non-null prices, no `price` | `422`: there is no single price to agree on, and the detail names the divergent prices |
| Enabling with `price` | Every member receives it atomically, inactive ones included; members with no prior price adopt it |
| Disabling `share_price` | Rewrites nothing: members keep the price they already share |
| `price` on a group whose resulting `share_price` is `false` | `422`: a price nothing keeps in step is not a policy |
| Creating in a group that shares a price, no `price` | The group's price is inherited by the new product |
| Creating in a group that shares a price, conflicting `price` | `422`: a create cannot propagate |
| Joining a group that shares a price, no `price` | The group's price is inherited by the moved product |
| Joining a group that shares a price, conflicting `price` | `422` without confirmation; a confirmed PATCH unifies the whole target group to that price |
| Leaving a group | Never rewrites the group left behind |
| `share_cost` and `share_price` both on | Cost propagation carries the group's shared sale price instead of recomputing each sibling's margin ratio, so the shared-price invariant holds |
| Bulk pricing a member | Expands, locks and updates every member, inactive ones included; one named price reaches every member even on an unchanged cost, conflicting named prices are `422`, unconfirmed sibling rewrites are `409`, and no named price preserves the group's current shared price (falling back to ratios only when it has none) |

When several policies change in one save, one `confirm_group_sync` covers all of
them and the server guards them in cost -> price -> category order, matching the
UI warning order.

### `share_category`

The category policy, default `false`, mirrors `share_cost` in every rule that
does not depend on what a cost is. The group stores **no** category either: the
shared category is derived from the members (the category they all carry), so
`products.category_id` stays the read contract.

| Rule | Behavior |
|---|---|
| `share_category = false` | Category edits stay on the edited product |
| `share_category = true`, edit with `confirm_group_sync: false` | `409 Conflict`; the detail names how many other variants would change category |
| `share_category = true`, edit with `confirm_group_sync: true` | The new category is written to every member, inactive ones included; a confirmed clear removes it from all of them |
| Editing anything but the category | Never propagates: only the category is shared |
| Enabling on divergent members, no `category_id` | `422`: there is no single category to agree on, and the detail says when a member carries none |
| Enabling on members that all carry no category | `204` with no target and no row written: they already agree on "no category" |
| Enabling with `category_id` | Every member receives it atomically, inactive ones included |
| Creating in a group that shares no category | The product inherits none and stays uncategorized |
| Creating in a group that shares a category, no `category_id` | The group's category is inherited by the new product |
| Creating/joining with a conflicting `category_id` | `422`: a create or an assign cannot propagate, only a confirmed PATCH can |
| Joining a group that shares no category, carrying a category | `422`; `confirm_group_sync` unifies the whole target group to that category |
| Joining a group that shares one category, `category_id: null` | `422`, like any other divergence; `confirm_group_sync` unifies the whole target group to "no category" |
| `category_id` on a group whose resulting `share_category` is `false` | `422`: a category nothing keeps in step is not a policy |
| `category_id` naming an inactive category | `422`, the one rule a cost has no counterpart for: a cost has no active state |

"No category" is a value like any other under this policy: a member that
carries no category does not agree with one that carries a category, so
`[Drinks, none]` is a divergence and enabling it needs the unifying category,
while `[none, none]` enables with no target and touches no row. Once a group
shares none, a product that carries a category cannot join it without
diverging: the move answers `422` unless it confirms, and confirming unifies the
whole target group to the category it names; a create has no confirmation
channel, so it is rejected instead. An explicit `category_id: null` on a join
states that clear and is not an omission: against a group that shares one
category it diverges (`422`, then the whole group ends uncategorized), and
against one that already shares none it is the state the group has, so it needs
no confirmation and rewrites nothing.

Propagation reaches **inactive members too**, so reactivating a variant never
resurrects a stale category.

`share_cost` keeps its earlier behaviour, and that asymmetry is deliberate: a
member with no cost never blocks enabling and is left as it is when no unifying
cost is sent, because an absent cost is not a value the members can disagree on
(`odd/tasks/product-group-shared-category.md` S9 records the decision).

### Lock ordering: one group row, then the product rows by id

A transaction that can read or change a group's shared cost, sale price or
category takes the single `product_groups` row the product will belong to
**before any `products` row**:

```sql
SELECT ... FROM product_groups WHERE id = $1 FOR UPDATE;
```

It is always the group the product belongs to **after** the write: the
destination when the request assigns one, and the product's current group when it
stays where it is. A request that clears membership (`group_id: null`) takes no
group row at all, because the product ends up standalone. At most one
`product_groups` row is ever locked by one transaction.

That is exactly four cases: a product edit that supplies a `cost`, `price` or
`markup_percent`, a product edit that supplies `category_id`, a product edit
that assigns or moves `group_id`, and `PATCH /api/v1/product-groups/{id}` (the
policy patch). Any other product edit — a rename, a SKU, a barcode, a
description, or a stock-bounds (`min_stock`/`max_stock`) or `is_active` toggle — locks only its own
`products` row. It has no shared-cost, shared-price or shared-category decision
to take, so it never queues behind an in-flight shared write of its group.

Then come the product rows, in **one** statement ordered by `id`: the edited row
plus, only when that group has `share_cost = true`, `share_price = true` or
`share_category = true` (the cases where the member set decides an inheritance
or a rewrite), every member of the group.

```sql
SELECT ... FROM products WHERE id = $1 OR group_id = $2 ORDER BY id FOR UPDATE;
```

A group that shares none of the three policies locks the edited row alone. The
ascending order is global: two products crossing between two `share_cost`
groups ask for their rows in the same order, so one waits at the first shared
row instead of each holding a row the other needs, which is the `40P01` the
order exists to prevent. Two shared-value edits that arrive from different
variants of one group queue on that group row instead of meeting later on each
other's product rows in an order neither controls.

A move therefore never holds the group it leaves. PostgreSQL cannot release a
row lock before commit, so a move that also took its source group would freeze
every cost edit on the variants staying behind until its destination rewrite
finished — possibly behind the very lock the destination is waiting for. The
product lock order replaces that second group row. The member set a rewrite
touches is stable while the destination group row is held, because a create, a
move in and a group policy write all take that row first, and a member that
leaves during the wait no longer matches the predicate (READ COMMITTED re-checks
the row after the wait), so the group it left never rewrites it again.

A shared-cost, shared-price or shared-category write still serializes its one
group for the length of its member rewrite, and that wait is bounded by the
group size — an operator who shares a cost, price or category across 40 variants
serializes those 40 rows — and deliberately uncapped: there is no invented
member limit, because the group size is the cost of the feature, not a runaway
loop.

The membership is read before the lock and can change while the transaction
waits for it. After taking the lock the handler re-reads `group_id`; if it no
longer matches, a request that supplies `cost`, `price` or `markup_percent`, or
`category_id`, or states a membership is aborted with `409 Conflict` ("the
product group changed concurrently; retry the request") instead of retrying in a
loop. A request that does neither depends on no group:
it writes its one row, the repository keeps `group_id` untouched when the request
does not assign it, and it succeeds with the membership the concurrent write
left behind.

### Searching a catalog of groups

Both searches normalize the operator's box through `src/search.rs` and match it
with `public.search_matches`: whitespace splits the box into words, each word is
escaped and matched case- and accent-insensitively, every word must appear in the
searched fields in any order, and `%`, `_` and `\` are characters to find, never
wildcards. A blank box means no filter.

`GET /api/v1/products` keeps its response shape and matches the text against
`products.name`, `products.sku`, `products.barcode` **and** the name of the
product's group. A group name therefore lists its variants in the flat product
list, with `total` counting every matching variant.

`GET /api/v1/products/search` returns catalog **items** instead of rows:

```json
{"items": [{"kind": "group",
             "group": {"id": "...", "name": "Oil Filter VW/Audi", "share_cost": false,
                       "share_price": false, "share_category": true},
             "product": null,
             "matched_product_id": "...",
             "members": [/* ProductResponse, the equivalents */]}],
 "total": 1}
```

| Field | Meaning |
|---|---|
| `kind` | `group` for a group with its variants, `product` for a standalone catalog item |
| `group` | The matched group summary; `null` for a standalone item |
| `product` | The matched standalone catalog item; `null` for a group |
| `matched_product_id` | The variant whose name, SKU, or barcode matched; `null` for a standalone item and for a group matched only by its own name |
| `members` | The group's active equivalents, each a `ProductResponse` with calculated `stock`, `price`, `cost` and `last_purchase_unit_cost`; empty for a standalone item |

Searching a barcode, a SKU, or a variant name surfaces the group **and** its
equivalents, which is what lets a point of sale offer an in-stock alternative in
one step.

By default only active groups and active catalog items are returned, and
`members` lists active variants only: an inactive variant is never offered for
sale, and inactive members never make their group findable. `include_inactive`
lifts every one of those filters for maintenance screens; the point of sale never
asks for it.

`kind` narrows the hit set the way it does on `GET /api/v1/products`: a group is a
catalogue item made of physical variants, so `kind=service` never returns a group,
and a standalone service appears only when `kind` is omitted or `service`. A
purchase asks for `kind=product&include_inactive=false`, because a line can only
name a physical product that is still sellable.

The query is two stages, and this is deliberate:

1. One statement builds the **matched set** — one row per matching active group
   (its own name, or an active member's name/SKU/barcode) plus one row per active
   standalone item matching its own name/SKU/barcode — and paginates it.
   `COUNT(*) OVER ()` is computed after the filters and **before**
   `LIMIT`/`OFFSET`, so `total` counts matches, not the page.
2. Only the ids that page kept are expanded into full product rows, with the
   stock `LATERAL` and the `last_purchase_unit_cost` subquery. Those
   per-product reads are what makes a catalog search expensive, and running them
   after the page keeps them proportional to the page instead of to the match
   set.

An offset past the end returns an empty page and re-counts the matched set, so a
stale page link reports the real number of matches instead of `0`.

### Group endpoints

| Method | Route | Description |
|---|---|---|
| GET | `/api/v1/product-groups` | Paginated list (`search`, `include_inactive`, `limit`, `offset`) with `member_count` and `total` |
| POST | `/api/v1/product-groups` | Create a group (`name`, `description`, `share_cost`, `share_price`, `share_category`); `201`, `422` on invalid input |
| GET | `/api/v1/product-groups/{id}` | Group plus its members with stock and last purchase cost; `404` when unknown |
| PATCH | `/api/v1/product-groups/{id}` | Update `name`, `description`, `share_cost`, `share_price`, `share_category`, `is_active` and the optional unifying `cost`, `price` and `category_id`; `204`, `404`, `422` on divergent costs, prices or categories without a unifying value, on a unifying value whose policy is off, and on an inactive unifying category |
| POST | `/api/v1/product-groups/{id}/deactivate` | Idempotent soft-deactivate; `204`, `404` |
| GET | `/api/v1/products/search` | Group-aware search (`search`, `kind`, `include_inactive`, `limit`, `offset`); `200` |

A product's `group_id` is tri-state on `PATCH /api/v1/products/{id}`: omitted
leaves membership unchanged, `null` removes the product from its group, and a
uuid assigns or moves it. `GET /api/v1/products` accepts an optional `group_id`
filter. Assigning a service, an inactive group or an unknown group to a product
is `422`.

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
- **quantities** (`stock`, `quantity`, `min_stock`, `max_stock`): no trailing zeros → `"12.5"`

The column is `numeric(12,3)`, so `SUM` returns `"12.500"` without normalization;
applying it at the boundary avoids leaking a storage detail into the HTTP
contract.

## API

All routes require a session (401 without a cookie). Writing the catalog is
operational work: `owner` and `manager` can do it.

| Method | Route | Description |
|---|---|---|
| GET | `/api/v1/products` | List with calculated stock. Filters: `kind`, `search`, `include_inactive`, `group_id`, `category_id`, `limit`, `offset` |
| GET | `/api/v1/products/search` | Group-aware search: a group name, variant name, SKU, or barcode returns the group with its equivalents (`search`, `kind`, `include_inactive`, `limit`, `offset`) |
| POST | `/api/v1/products` | Create |
| POST | `/api/v1/products/bulk-pricing` | Atomically updates `cost` (and optional `price`) for a batch of products (`1..=500`), reusing `resolve_cost_and_price` and `share_cost` / `share_price` propagation; a named sale price reaches every member of a `share_price` group even when only the price changes, no named price preserves its shared price, and a `share_cost`-only group keeps its baseline price-spreading rule; `409` if unconfirmed group sync, `422` on duplicate products or conflicting costs or prices within one shared group |
| GET | `/api/v1/products/{id}` | Details with stock |
| PATCH | `/api/v1/products/{id}` | Updates only the fields supplied |
| POST | `/api/v1/products/{id}/deactivate` | Soft-deactivate, idempotent |
| GET | `/api/v1/products/{id}/supplier-costs` | Read-only per-supplier cost history (`previous_cost`, `current_cost`, `change_percent`, `current_cost_updated_at`, `last_purchase_id`, `is_preferred`, supplier name/status) recorded from completed purchases with `unit_cost > 0` |
| PATCH | `/api/v1/products/{id}/supplier-costs/{supplier_id}` | Explicitly sets the product-supplier `is_preferred` flag (`{"is_preferred": true\|false}`); `true` atomically clears any other preferred row for the product, returns `200` with the updated `ProductSupplierCostResponse`, `404` for a missing relation, `422` for invalid input |
| GET | `/api/v1/products/{id}/movements` | History, newest first; each `MovementResponse` carries `signed_quantity`, `operator: { id, display_name } \| null` (`ActorRef`, preserved if deactivated; `null` only when `created_by` is `NULL`, never because a referenced user was deleted) instead of a raw `created_by` UUID, and `source` naming the document that originated the movement (`sale`, `purchase`, `credit_note`, `purchase_return`, or `stock_adjustment { id, doc_number }`; `null` only for legacy sourceless rows) |
| GET | `/api/v1/product-units` | The whole unit collection with product counts (`include_inactive`); no pagination, search or `total` |
| POST | `/api/v1/product-units` | Create a unit (`code`, `name`, `allows_fractional`); `201` |
| GET | `/api/v1/product-units/{id}` | Unit details with its product count |
| PATCH | `/api/v1/product-units/{id}` | Updates `name` / `is_active` only; carrying `code` or `allows_fractional` is `422` |
| POST | `/api/v1/product-units/{id}/deactivate` | Soft-deactivate, idempotent; `409` for the `unit` fallback |
| GET | `/api/v1/product-groups` | List product groups with their member counts |
| POST | `/api/v1/product-groups` | Create a product group |
| GET | `/api/v1/product-groups/{id}` | Group details with its member variants |
| PATCH | `/api/v1/product-groups/{id}` | Updates only the fields supplied |
| POST | `/api/v1/product-groups/{id}/deactivate` | Soft-deactivate, idempotent |
| GET | `/api/v1/categories` | List categories with their product counts (`search`, `include_inactive`, `limit`, `offset`) |
| POST | `/api/v1/categories` | Create a category (case-insensitive unique name) |
| GET | `/api/v1/categories/{id}` | Category details with its product count |
| PATCH | `/api/v1/categories/{id}` | Updates only the fields supplied (supports `description: null` to clear and `is_active: true` to reactivate) |
| POST | `/api/v1/categories/{id}/deactivate` | Soft-deactivate, idempotent |

`limit` is capped at 200: a `limit` of 10 million is a DoS by query.

`search` is a case- and accent-insensitive, word-order-insensitive match on the
name, the SKU, the barcode, and the name of the product's group: whitespace
splits the box into words, every typed word must match somewhere in those fields
and may appear in any order (`chango azucar` finds `Azúcar Chango`). The text is
normalized and escaped before it becomes a `LIKE` pattern (`src/search.rs` and
`public.search_matches`): `%`, `_` and `\` typed by an operator are characters
to find, not wildcards, so a product whose name contains one is searchable like
any other, and a blank box means no filter. A group name therefore lists its
variants in this flat list; see
[Product groups](#product-groups) for the equivalents endpoint.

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
  -d '{"kind":"product","name":"Flour 000","sku":"HAR-001","barcode":"7790895000997","cost":"1200.00","markup_percent":"25","min_stock":"10","max_stock":"20"}'

curl -b jar.txt -X POST localhost:3000/api/v1/stock-adjustments \
  -H 'content-type: application/json' \
  -d '{"reason":"count_correction","note":"Opening count","items":[{"product_id":"<id>","direction":"in","quantity":"50"}]}'
```

## Validation rules

| Field | Rule | Where |
|---|---|---|
| `name` | nonempty, ≤ 200 chars, trimmed | service |
| `sku` | ≤ 64 chars, unique when present, `""` → `NULL` | service + partial index |
| `barcode` | ≤ 64 chars, text (preserves leading zeros), unique when present, tri-state on `PATCH` (`null` or `""` clears) | service + `CHECK` + partial index |
| `price` | ≥ 0, ≤ 2 decimal places | service |
| `cost` | ≥ 0, ≤ 2 decimal places | service + `CHECK` |
| `markup_percent` | ≥ 0, ≤ 2 decimal places, ≤ 1 000 000 | service |
| `quantity` | > 0, ≤ 3 decimal places; whole when the product's unit does not allow fractions (`the quantity must be a whole number: this product is measured in {unit}`, `422` at add time; a database `23514` that slips past is `409` with a fixed message) | service + `CHECK` + DB trigger |
| `min_stock` | ≥ 0, ≤ 3 decimal places, ≤ quantity ceiling; paired with `max_stock`; whole when the unit does not allow fractions: `minimum stock must be a whole number in {unit}` (`422`) | service + `CHECK` + DB trigger |
| `max_stock` | paired with `min_stock`, `max_stock >= min_stock`; otherwise same numeric and whole-number rules as `min_stock` (`maximum stock must be a whole number in {unit}`, `422`) | service + `CHECK` + DB trigger |
| `unit_id` | optional on create (omitted assigns the seeded `unit` fallback); unknown or inactive is `422`. On `PATCH` it is tri-state: omitted preserves, `null` is `422` (a product always has a unit), a value must be active or the unit the product already carries. Moving to a non-fractional unit with fractional history is `409` | service + FK (`ON DELETE RESTRICT`) + DB trigger |
| `unit.code` | nonempty, ≤ 16 chars, trimmed, unique case-insensitively across active and inactive rows (`409` when taken); fixed at creation — sending it on `PATCH` is `422` | service + `CHECK` + unique index + DB trigger |
| `unit.name` | nonempty, trimmed, unique case-insensitively across active and inactive rows (`409` when taken) | service + `CHECK` + unique index |
| `unit.allows_fractional` | set at creation, fixed afterwards — sending it on `PATCH` is `422` (`the unit code and allows_fractional cannot be changed after creation`) | service + DB trigger |
| fallback unit | the seeded `unit` row cannot be deactivated (`409`, `the fallback unit cannot be deactivated`) by either deactivation path, and cannot be deleted at the database level | service guard + DB trigger |
| `note` | truncated to 500 chars (not rejected) | service |
| `category.name` | nonempty, ≤ 200 chars, trimmed, unique case-insensitively across active and inactive rows | service + `CHECK` + unique index |
| `category_id` | optional for both products and services; target must exist and be active on new assignment; tri-state on `PATCH` (`null` clears) | service + FK (`ON DELETE RESTRICT`) |

An empty SKU or barcode is normalized to `NULL` so `""` and `NULL` are not two
ways to say "none": both unique indexes are partial (`WHERE sku IS NOT NULL`,
`WHERE barcode IS NOT NULL`), and the two values would behave differently. On
`PATCH /api/v1/products/{id}`, `barcode` is tri-state: omitting it leaves the
stored value untouched, while `null` or a blank string clears it and releases
its unique slot.

## Preferred supplier flag

Every `product_supplier_costs` row carries `is_preferred` (boolean, default
`false`), and at most one row per product may be preferred (partial unique index
`product_supplier_costs_one_preferred_per_product` on `(product_id) WHERE
is_preferred`, migration 0003). `GET /api/v1/products/{id}/supplier-costs`
and `GET /api/v1/suppliers/{id}/product-costs` both return the flag on each row.
Only the explicit `PATCH /api/v1/products/{id}/supplier-costs/{supplier_id}`
changes it: `true` atomically clears any other preferred supplier for that
product and marks the target preferred; `false` clears the target. A missing
product-supplier relation is `404`, and a missing/wrongly typed body is the
shared `422` validation response (malformed/absent JSON follows the extractor
problem+json convention). The action uses the same session authorization as
the other catalog routes. Pedido supplier resolution prefers this flag first,
while fallback modes are computed per generation and never write it.

## What is missing

- **Editing a movement's reason**: unavailable by design. Correct it with a
  `stock_adjustments` document or reverse an existing adjustment.
- **Inventory valuation report**: `unit_cost` exists per movement and carries
  frozen cost snapshots (sales and adjustments snapshot `products.cost`, credit
  notes carry the original sale movement's cost, reversals carry the reversed
  movement's cost), so the data is there; the query and the decision on which
  cost to use (last, weighted average, FIFO) are missing.
- **Low stock alerts**: `low_stock` is calculated and exposed, but there is no
  notification.
- **Bulk catalog import**.
