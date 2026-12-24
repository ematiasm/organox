---
title: Purchases
owner: TBD
sources:
  - src/purchases/**
  - src/purchase_orders/**
  - src/ledger/**
  - migrations/0001_init.sql
  - migrations/0003_purchase_orders.sql
  - migrations/0004_purchase_order_conversion.sql
verified: 48087a6
status: current
---

# Purchases

## Purchase-order supplier fallback setting

Purchase orders resolve a product's supplier by preferring its explicit
preferred supplier, then its sole active supplier, and otherwise falling back
to the store-wide `order_supplier_fallback` setting (`GET`/`PATCH
/api/v1/settings`, owner-only updates; `Settings → Orders` in the UI, labelled
`Pedidos` in Spanish):

- `last_supplier` (default): the active supplier of the latest completed
  purchase; an exact tie leaves the supplier unassigned.
- `lowest_cost`: the active supplier with the lowest `current_cost`; a tie
  leaves the supplier unassigned.
- `manual`: leave the line unassigned for the operator to choose.

The setting is stored in `app_settings.order_supplier_fallback`, validated by
both the API (`422` for any other value) and the database, and only affects
generations started after it changes.

## Purchase orders (Pedidos): generated drafts

A Pedido is its own document (`purchase_orders` / `purchase_order_items`),
separate from `purchases`. Drafts generated from stock bounds never write
`stock_movements` or any ledger entry; only completing the linked Compra moves
stock and the ledger. Any authenticated session may use the Pedidos routes; the
UI workspace is `/operations/orders` (navigation `Purchase orders` / `Pedidos`).

Lifecycle in one place:

```mermaid
stateDiagram-v2
    [*] --> draft: POST /api/v1/purchase-orders
    draft --> confirmed: POST /{id}/confirm (assigns doc_number, freezes snapshots)
    draft --> [*]: DELETE /{id} (discard)
    confirmed --> converted: linked purchase completes
    confirmed --> cancelled: POST /{id}/cancel
    converted --> [*]
    cancelled --> [*]
```

- `draft` is editable (`PATCH` note, add/update/remove lines) and discardable.
- `confirmed` is frozen and keeps counting as pending; it can be cancelled
  (keeping its `doc_number`) or converted 1:1 into a linked purchase draft.
- `converted` happens only when the linked purchase completes; `cancelled`
  ends a confirmed order that was never converted. Neither state is editable.
- Manual purchase drafts and linked conversion drafts are separate: migration
  0004 scopes the one-open-manual-draft uniqueness index to
  `purchase_order_id IS NULL`, so a user can hold one manual draft and any
  number of linked conversion drafts at once.

#### Deployment note: migration 0004 rolling upgrades

`migrations/0004_purchase_order_conversion.sql` drops and recreates
`purchases_one_open_draft_per_user_idx` with the predicate
`status = 'draft' AND purchase_order_id IS NULL`, while the previous
application revision still declares `ON CONFLICT (created_by) WHERE status =
'draft'`. Once 0004 has run, the stale predicate no longer matches the
recreated index, so every manual `POST /api/v1/purchases/draft` handled by a
still-serving old instance fails with PostgreSQL `42P10` (no unique or
exclusion constraint matching the `ON CONFLICT` specification) and returns a
5xx until that instance is replaced. Stop old instances before migrating, or
replace them immediately after 0004 runs, so the mixed-version window does not
leave manual draft opens failing. Current instances match the recreated index
and single-version deploy/startup sequences are unaffected.

### Generation preview

`GET /api/v1/purchase-orders/generation-preview` returns `{ lines: [...] }` for
active products (`kind = 'product'`) with both `min_stock` and `max_stock` set
whose current stock (derived from `stock_movements`) is `<= min_stock`.

- `pending_quantity` is the sum of quantities on `purchase_order_items` whose
  order status is `draft` or `confirmed`, across all suppliers. Converted and
  cancelled orders are excluded, and purchase drafts never count. A confirmed
  order converted to a purchase draft stays pending until that purchase
  completes.
- `suggested_quantity = max_stock - (current_stock + pending_quantity)`; lines
  with a non-positive suggestion are omitted.
- Each line carries product identity/snapshot fields (`product_id`,
  `product_name`, `product_sku`), `unit_code`, `unit_allows_fractional`,
  `current_stock`, `min_stock`, `max_stock`, `pending_quantity`,
  `suggested_quantity`, resolved `supplier_id`/`supplier_name`,
  `resolution_reason`, and nullable `estimated_unit_cost` (a positive
  `product_supplier_costs.current_cost` for the resolved supplier, otherwise a
  positive `products.cost` when no supplier is resolved; `null` when the
  applicable cost is non-positive).

Supplier resolution considers active suppliers that have a
`product_supplier_costs` row for the product:

1. an active preferred supplier wins (`preferred`);
2. otherwise a sole active supplier is used (`only_active_supplier`);
3. otherwise the `order_supplier_fallback` setting applies: `last_supplier`
   picks the active supplier of the latest completed purchase (an exact
   `completed_at` tie is unassigned, `tie`), `lowest_cost` picks the active
   supplier with the minimum `current_cost` (a tie is unassigned, `tie`), and
   `manual` leaves it unassigned (`manual`).

Lines with no active candidate (or whose latest completed supplier is not an
active candidate) are kept in the preview with `supplier_id: null` and reason
`no_active_supplier` so the operator can assign or exclude them before
creation. Resolution is computed per generation and never writes
`is_preferred` or master data.

### Creating drafts from the preview

`POST /api/v1/purchase-orders` accepts a list of selected lines — `[{product_id,
supplier_id, quantity, unit_cost?}]` (a `{ "lines": [...] }` or
`{ "items": [...] }` wrapper and `unit_cost` omitted are also accepted; decimals
are strings):

- Empty lines are rejected (`422`); there is no manual empty Pedido.
- Lines are grouped by supplier and one `draft` order per supplier is created
  in one transaction, with `supplier_name` / `supplier_tax_id` snapshots from
  the supplier, `created_by` from the session, product name/SKU/unit snapshots
  on each item, `total` as the sum of rounded line subtotals, and `doc_number`
  left `null`.
- Validation rejects inactive or missing suppliers/products, services,
  non-positive or over-precision quantities, fractional quantities for
  non-fractional units, duplicate products within the same supplier order,
  non-positive/invalid provided `unit_cost`, and a missing positive estimated
  cost (derived from the product-supplier `current_cost` for that pair when
  present — a present non-positive value is rejected without falling back to
  `products.cost` — else a positive `products.cost`).
- The response is `201` with `{ orders: [...] }`; stock movements, ledger
  entries, and `purchases` are untouched.

### Reads

`GET /api/v1/purchase-orders` lists orders newest first (`limit`/`offset`,
returning `{ items, limit, offset, total }`). `GET /api/v1/purchase-orders/{id}`
returns the full order with its items, supplier snapshot, `status`
(`draft` | `confirmed` | `converted` | `cancelled`), `doc_number`, `total`,
audit fields (`created_by/at`, `confirmed_by/at`, `cancelled_by/at`,
`converted_at`, `updated_at`), and the linked `purchase_id` when a linked
purchase exists (set on conversion, cleared when that purchase draft is
discarded); an unknown id is `404`.

### Draft editing and manual lines

Only `draft` purchase orders are editable (`409` on any other status; unknown
orders or items return `404`). Every mutation returns the full updated order
detail.

- `PATCH /api/v1/purchase-orders/{id}` updates or clears `note` (trimmed and
  bounded to 500 characters; explicit `null` or blank clears; an omitted
  `note` is rejected `422`). The supplier header stays fixed while draft.
- `POST /api/v1/purchase-orders/{id}/items` adds a manual line for any active
  product (`kind = 'product'`) using the order's supplier. It snapshots the
  product name/SKU/unit, requires a positive whole quantity for non-fractional
  units, and accepts an optional positive `unit_cost` with the same precision
  and ceiling rules as draft creation. When `unit_cost` is omitted it derives
  `product_supplier_costs.current_cost` for that supplier and product, else
  `products.cost`, and otherwise rejects (`422`) requiring a positive manual
  cost. Adding a product already on the order returns `409`.
- `PATCH /api/v1/purchase-orders/{id}/items/{item_id}` partially updates
  `quantity` and/or `unit_cost` with the same validation; at least one field
  is required.
- `DELETE /api/v1/purchase-orders/{id}/items/{item_id}` removes the line.

After every item change the draft `total` is recomputed and persisted as the
sum of per-line rounded subtotals (`ROUND(quantity * unit_cost, 2)`,
half-away-from-zero). Pedidos never write stock movements or ledger entries.

### Confirmation, discard and cancellation

- `POST /api/v1/purchase-orders/{id}/confirm` requires a `draft` with at least
  one line and an active supplier (`422` when empty, `409` for non-draft or
  inactive supplier). Under a row lock it refreshes `supplier_name` and
  `supplier_tax_id` from the current supplier, recomputes `total`, allocates
  `doc_number` from `purchase_orders_doc_number_seq`, sets `status =
  'confirmed'`, `confirmed_by` and `confirmed_at`, and freezes the lines and
  snapshots. Repeated or failed confirmations consume no number.
- `DELETE /api/v1/purchase-orders/{id}` discards a `draft` (`204`) by physical
  delete, cascading its lines; non-draft orders return `409`.
- `POST /api/v1/purchase-orders/{id}/cancel` cancels a `confirmed` order,
  preserving `doc_number` and the frozen fields while setting `cancelled_by`
  and `cancelled_at`. If a linked purchase draft exists through
  `purchases.purchase_order_id`, it rejects `409` telling the operator to
  discard that draft first (discarding physically deletes the draft row);
  completed linked purchases have already converted the order. Drafts use
  discard instead, and converted/cancelled orders reject cancellation (`409`).
- Pending quantities count `draft` and `confirmed` orders, so confirmation
  keeps a line pending and cancellation releases it; neither transition moves
  stock or the ledger.

### Conversion to a purchase

- `POST /api/v1/purchase-orders/{id}/convert` converts only a `confirmed`
  Pedido (`409` for `draft`, `cancelled`, `converted`, or a missing/unconfirmed
  order; `404` for an unknown id). It rejects `409` when any linked purchase
  already exists (`purchases.purchase_order_id` is unique, so concurrent
  conversions resolve to one link).
- In one transaction under an order row lock it creates a `draft` purchase
  with `created_by` from the session, `purchase_order_id` from the order,
  the order's frozen `supplier_id`/`supplier_name`/`supplier_tax_id` snapshot,
  the store's current business date, a persisted draft total, and lines copied
  from `purchase_order_items` (quantity, estimated `unit_cost`, product
  name/SKU/unit snapshots). It writes no stock movements, ledger entries,
  payments, or document number. The response is `201` with the updated order
  detail including `purchase_id`; the Pedido stays `confirmed` and pending.
- Deleting the linked purchase draft through the normal purchase discard path
  frees the link and leaves the Pedido `confirmed`, so it can be converted
  again or cancelled. Linked conversion drafts may coexist with the acting
  user's one open manual purchase draft (the manual uniqueness index ignores
  rows with `purchase_order_id IS NOT NULL`, migration 0004).
- Completing the linked purchase transitions that Pedido from `confirmed` to
  `converted` (setting `converted_at`) in the same completion transaction.
  Any failed completion rolls back both; an idempotent completion replay does
  not attempt a second transition. Actual purchase quantities/costs may differ
  from the Pedido and still update `product_supplier_costs` normally without
  changing the frozen Pedido items or snapshots. After completion the Pedido
  is no longer pending in the generation preview.

### Pedidos API summary

| Method | Route | Purpose |
|---|---|---|
| GET | `/api/v1/purchase-orders/generation-preview` | Eligible low-stock products with pending subtraction, resolved supplier and estimated cost |
| POST | `/api/v1/purchase-orders` | Create one draft Pedido per supplier from selected lines (`201`) |
| GET | `/api/v1/purchase-orders` | Paginated list newest first |
| GET | `/api/v1/purchase-orders/{id}` | Full order with items, snapshots, audit fields and linked `purchase_id` |
| PATCH | `/api/v1/purchase-orders/{id}` | Update or clear a draft note |
| DELETE | `/api/v1/purchase-orders/{id}` | Discard a draft (`204`) |
| POST | `/api/v1/purchase-orders/{id}/items` | Add a manual draft line |
| PATCH | `/api/v1/purchase-orders/{id}/items/{item_id}` | Update a draft line quantity/cost |
| DELETE | `/api/v1/purchase-orders/{id}/items/{item_id}` | Remove a draft line |
| POST | `/api/v1/purchase-orders/{id}/confirm` | Confirm a draft, assign `doc_number`, freeze snapshots |
| POST | `/api/v1/purchase-orders/{id}/cancel` | Cancel a confirmed order (keeps `doc_number`) |
| POST | `/api/v1/purchase-orders/{id}/convert` | Create the linked draft purchase 1:1 |

## The central decision: the purchase draft lives on the server

Just like `sales`, a purchase in progress does **not** live only in the browser.
It is a row in `purchases` with status `draft`, and its lines live in
`purchase_items`.

Why:

1. **It survives a reload.** Refreshing `/operations/purchases` does not lose a
   long supplier invoice being entered line by line. `POST /purchases/draft`
   reuses the operator's open draft instead of creating a second one.
2. **The total is computed by the server.** Every line mutation (`POST`, `PUT`,
   `DELETE` on `/purchases/{id}/items`) returns the full recalculated purchase.
   The client renders and validates inputs for UX, never as the source of truth.
3. **A draft never touches the stock or financial ledgers.** Discarding a draft
   (`POST /api/v1/purchases/{id}/cancel`) physically deletes the draft and its
   `purchase_items` (`ON DELETE CASCADE`) and leaves no trace in
   `stock_movements` or `journal_entries`.

## Unit cost, supplier cost history, and catalog cost-change detection

Each line in `purchase_items` records `product_id`, `quantity` (`> 0`, up to 3
decimals), and `unit_cost` (`>= 0`, up to 2 decimals). When the purchase
completes, `unit_cost` is copied onto the resulting `stock_movements` row
(`reason = 'purchase'`, `purchase_id = purchases.id`).

A purchase **never** overwrites `products.cost` automatically — the catalog cost
stays operator-controlled (`docs/catalog.md`). Instead, the purchase workflow
tracks supplier costs and surfaces catalog drift so the operator can approve
updates in one batch:

- **Draft lines expose `catalog_cost`**: `PurchaseItemResponse.catalog_cost`
  carries the product's live `products.cost` so the UI can flag cost drift
  inline without extra lookups.
- **Per-supplier cost history (`product_supplier_costs`)**: inside the
  completion transaction, every line with `unit_cost > 0` upserts
  `product_supplier_costs` for `(product_id, supplier_id)`. A first purchase
  stores `current_cost = unit_cost` and `previous_cost = NULL`. When a later
  purchase arrives with a different positive cost, `previous_cost` shifts to the
  prior `current_cost` and `current_cost_updated_at` advances to `completed_at`;
  when the same cost repeats, `previous_cost` and `current_cost_updated_at` stay
  unchanged while `last_purchase_id` refreshes.
- **Draft entry prefills the supplier's last cost**: picking a product in the
  add-item form queries `GET /products/{id}/supplier-costs` and fills the unit
  cost with that supplier's `current_cost` when one exists, clearing a stale
  auto-filled cost otherwise. A value the operator typed is never overwritten;
  changing the draft supplier refreshes an auto-filled cost for the new
  supplier.
- **Post-completion cost-change detection (`cost_changes[]`)**:
  `POST /api/v1/purchases/{id}/complete` compares each positive `unit_cost`
  against `products.cost` (`IS DISTINCT FROM`) and returns `cost_changes[]`
  without blocking completion. Each entry includes `direction`
  (`initial` | `increase` | `decrease`), `change_percent`,
  `suggested_price` (derived via `resolve_cost_and_price` preserving exact
  margin ratio, or untouched when the product had no prior cost),
  `supplier_previous_cost`, and optional `group_sync` when the product belongs
  to a group with `share_cost` or `share_price` on and at least one sibling.
  `group_sync` reports `group_id`, `group_name`, `sibling_count` and the
  `share_cost` and `share_price` booleans so the review drawer knows which
  policies the product's group has. The operator can then apply selected
  updates atomically via `POST /api/v1/products/bulk-pricing`. In a
  `share_price` group one named sale price is written to every member,
  inactive ones included, even when only the price changes relative to cost;
  conflicting named prices in one request are `422`, unconfirmed sibling cost
  or price rewrites are `409`, and no named price preserves the group's current
  shared price (falling back to the ratio rule only when no shared price exists
  yet); when `share_cost` is also on, cost propagation carries the same
  shared price to every member instead of ratio-derived sibling prices. A
  `share_cost`-only group keeps its baseline rule: a single named price spreads
  only with a confirmed cost change (for example after rounding), while
  conflicting prices or no named price keep each sibling's own margin ratio.

Zero-cost lines (`unit_cost = 0`) are valid (for example, promotional or bonus
units received from a supplier), so a purchase total can be `"0.00"`; when the
total is zero, completion accepts an empty `payments` list and posts no journal
entry. Zero-cost lines are ignored by both `product_supplier_costs` and
`cost_changes[]`.

## Goods only

Only active products with `kind = 'product'` (items that track stock) can be
added to or completed in a purchase. Services (`kind = 'service'`) have no stock
ledger and are rejected with `409`. Inactive products are rejected both when
adding lines and again under a row lock at completion.

That refusal now also holds in the database, not only in this service: a
trigger on `purchase_items` (one function shared by all six quantity tables:
`stock_movements`, `sale_items`, `purchase_items`, `purchase_order_items`,
`credit_note_items` and `purchase_return_items`) raises `23514` (`a service does
not track stock: only products record quantities`) for any quantity row naming
a service, so direct SQL cannot put a service on a purchase line either.

## Whole quantities follow the product's unit

Adding or setting a line checks the quantity against the product's unit at add
time. When the unit does not allow fractions (`allows_fractional` is `false`,
as for the seeded `unit`), a fractional quantity is `422`:

```json
{"title":"Validation Error","status":422,
 "detail":"the quantity must be a whole number: this product is measured in unit"}
```

`1.000` is whole — integrality is whether the fractional part is zero, not how
the value is written. A product in a measured unit (`g`, `kg`, `ml`, `l`, `m`)
takes fractional quantities as before, which is how loose goods are received.

Purchase returns obey the same rule: a return line is checked against the
product's unit when the return is created (`422`, same message), because the
purchase it returns against could never have recorded a fractional quantity
for a whole-unit product.

The service check is the good error message, not the guarantee: the
`purchase_items`/`purchase_return_items` triggers are the backstop, and a
`23514` that slips past the service (a concurrent commit between check and
write) is answered `409` with the fixed message `the quantity conflicts with
the product's unit or recorded history; reload the product and try again` —
never a `500`, and never the trigger's own text, which stays in the server log.

## Completion: one transaction, stock, wallet, and account together

```text
BEGIN
  SELECT status, doc_number, supplier_id, total, completed_at, idempotency_key
    FROM purchases WHERE id = ? FOR UPDATE
  verify status = 'draft', supplier_id IS NOT NULL, items non-empty
  for each item (ordered by product_id):
    SELECT kind, is_active, cost, price, group share flags FROM products ... FOR UPDATE OF p
    verify active product (not service); accumulate server-calculated total and cost snapshot
  if on_account > 0:
    resolve payments (active payment methods / wallets; Σ payments + on_account == total)
  if total > 0 or on_account > 0:
    lock_supplier(suppliers.ledger_account_id): SET LOCAL lock_timeout = '5s' + ledger::lock_account (55P03 -> 409)
  SELECT name, is_active FROM suppliers WHERE id = ? FOR UPDATE
  verify active supplier (credit_limit is informational only — never blocks completion)
  if on_account == 0:
    resolve payments (active payment methods / wallets; Σ payments + on_account == total)
  for each item:
    INSERT stock_movements (reason = 'purchase', quantity, unit_cost, purchase_id = purchases.id)
  UPDATE purchase_items SET product_name = ?, sku = ?, unit_code = ? FROM locked products + product_units
  UPDATE purchases SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'), supplier_name = ?, supplier_tax_id = (SELECT tax_id FROM suppliers WHERE id = purchases.supplier_id), total = ?, completed_by = ?, completed_at = now(), idempotency_key = ?, note = ?, purchase_date = COALESCE(?, purchase_date),
    external_reference = CASE WHEN ? THEN ? ELSE external_reference END,
    due_date = CASE WHEN ? THEN ? ELSE due_date END
  for each item with unit_cost > 0: UPSERT product_supplier_costs
  if total > 0:
    POST balanced journal_entry (entry_type = 'purchase_completion', purchase_id = purchases.id):
      Dr PurchasesCost (purchases_leg = total) / Cr SupplierAP (charge = total)
      for each upfront tender: Dr SupplierAP (payment) / Cr Wallet (cash_leg), allocated to charge
    if on_account > 0:
      apply_available_credit oldest-first -> ledger_allocations (returns credit_applied)
    if payments non-empty:
      INSERT payments (kind = 'purchase_payment', direction = 'outflow') + payment_tenders (1:1 with cash_leg lines)
COMMIT
```

Every item, stock entry, balanced journal entry, automatic advance allocation,
and status flip commits atomically. If any check fails (missing or inactive
supplier, deactivated product, payment sum mismatch, inactive method or wallet,
or busy supplier account), the transaction rolls back and leaves the purchase as
a `draft` with zero stock or financial ledger rows written.

Lock ordering is consistent across every writer. Positive-total purchase
completion acquires `purchases FOR UPDATE` → `products FOR UPDATE` (in
deterministic `product_id` order) → supplier `ledger_account_id` advisory lock
(through `lock_supplier`: `SET LOCAL lock_timeout = '5s'` + `ledger::lock_account`)
→ `suppliers FOR UPDATE`; a zero-total purchase skips the advisory lock and
journal entry but still locks `suppliers FOR UPDATE` to verify the supplier is
active. Positive-total purchase returns take `purchases FOR NO KEY UPDATE` →
`products FOR UPDATE` → the same supplier advisory lock without locking the
`suppliers` row.
Standalone `supplier_accounts` writers take only the supplier advisory lock, and
supplier deactivation takes it before updating `suppliers`; none of them lock
`purchases` or `products`. Because no transaction inverts any pair in that
hierarchy, concurrent completions, returns, account payments/refunds, and
deactivations cannot deadlock.

## Completion idempotency

`POST /api/v1/purchases/{id}/complete` accepts an optional `idempotency_key`
(string). The key is trimmed with the shared `normalize_idempotency_key` rules:
a blank string or one longer than 100 characters is rejected with `422` before
the completion transaction opens or locks any row. Callers that omit the key
keep the original behavior unchanged.

The key is stored on the completed `purchases` row (`purchases.idempotency_key`),
pinned by `purchases_idempotency_key_not_blank` and
`purchases_idempotency_key_only_when_completed` (non-null keys exist only on
`completed` rows), and made unique by the partial index
`purchases_idempotency_key_unique`.

Inside the completion transaction the `purchases` row is locked `FOR UPDATE`:

- **Completed row with the same key**: this is a retry, not a second purchase.
The transaction rolls back without writing, and the API answers `200` with the
original `CompletedPurchaseResponse` reconstructed from persisted rows:
`doc_number`, `total`, and `completed_at` from the locked row (without advancing
`purchases_doc_number_seq`), `movement_ids` from `stock_movements.purchase_id`, `payment_movement_ids` from the
`purchase_completion` journal entry's `cash_leg` lines, `payment_id` and
`payment_doc_number` from the `payments` header (when upfront tenders were paid,
without advancing `payments_doc_number_seq`), and `credit_applied`
from the allocations targeting that entry's `charge` line whose source entry
predates the purchase entry. Later supplier payments or return credits
allocated to the same charge line are never included, so `credit_applied`
stays what completion originally reported. `cost_changes` is recomputed from
the completed lines against the current catalog cost and supplier cost history,
so a retry before applying pricing still presents the pending cost review and
a retry after applying it returns an empty list. No second stock movement,
journal entry, operational payment, or allocation is written.
- **Completed row with no key or a different key**: `409 Conflict` (the purchase
is closed), as before. A discarded draft is physically deleted and returns `404`.
- **Draft row**: completion proceeds normally and stores the key. If another
completed purchase already owns that key, the partial unique index violation is
mapped to `409 Conflict` and the entire transaction rolls back, leaving the
draft open with no stock or ledger writes.

Concurrent keyed completions of the same draft serialize on the `purchases` row
lock: one commits the purchase, and the waiting retry observes the completed row
with the matching key and replays the same response.

The Purchases screen generates one plain-HTTP-safe UUID per completion attempt,
reuses it across retries of the same draft/payment snapshot, and clears it when
the attempt succeeds or the draft, supplier, purchase date, due date, external
reference, note, payment rows, or on-account amount changes.

## Supplier snapshot at completion

While a purchase is a `draft`, `PurchaseResponse.supplier_name` and
`PurchaseResponse.supplier_tax_id` are the live registry values: the name comes
from `COALESCE(purchases.supplier_name, suppliers.name)`, and the tax ID from
`CASE WHEN purchases.status = 'draft' THEN suppliers.tax_id ELSE
purchases.supplier_tax_id END`, so renaming the supplier or editing its
document shows on the open draft. At completion, the same `UPDATE` that flips
`status = 'completed'` and freezes `total` also freezes `supplier_name` and
`supplier_tax_id` onto `purchases` (the tax ID stays `NULL` when the supplier
has none). After that the snapshot wins, so renaming the supplier or editing
its tax ID never alters completed purchase history. The `CASE` (never
`COALESCE`) preserves a `NULL` tax ID: a supplier without a `tax_id` at
completion stays `null` even if a tax ID is added to the registry later.

The database enforces the invariants with
`purchases_supplier_name_needs_its_supplier`,
`purchases_supplier_tax_id_needs_its_supplier`,
`purchases_supplier_tax_id_not_blank`, and
`purchases_completed_has_supplier`.

## Product name, SKU, and unit freeze at completion

Each `purchase_items` row also keeps the historical product presentation:
`product_name`, optional `sku`, and `unit_code`, exposed as
`PurchaseItemResponse.product_name`, `product_sku`, and `unit_code`. Adding a line
copies the current values from the live `products` row and its `product_units`
unit. While the purchase is a draft, reads return the live catalog values, so a
rename or SKU update is reflected immediately. Completion refreshes every line
from the locked live catalog rows **before** flipping `purchases.status` to
`completed` (the immutability triggers would reject any edit once closed). From
then on, `find_purchase` and `list_purchases` return the frozen snapshot with
`CASE WHEN status = 'draft' THEN live ELSE snapshot END`; a nullable `sku` that
was `NULL` at completion stays `NULL` even if a SKU is added later. Product
search on closed purchases matches the frozen `product_name`/`sku` snapshot.

The database pins the snapshot text with `purchase_items_product_name_not_blank`,
`purchase_items_sku_not_blank`, and `purchase_items_unit_code_not_blank`.

## How a purchase is paid

Completion supports upfront wallet payments, buying on account, or a mix of
both:

```json
{
  "payments": [
    { "payment_method_id": "…", "amount": "5000.00" }
  ],
  "on_account": "10000.00",
  "note": "Invoice #1042"
}
```

`on_account` is optional (defaults to `"0.00"`, `>= 0`, at most two decimals),
and the completion invariant is `Σ payments + on_account == purchase.total`.

Under **Option A** (`docs/adr/0015-unified-double-entry-sub-ledger.md`), every
positive-total purchase posts through the supplier's AP sub-ledger:

- **Full purchase charge**: `Dr PurchasesCost (purchases_leg)` /
  `Cr SupplierAP (charge = purchase.total)`.
- **Upfront payments (`payments`)**: multiple rows are supported (for example,
  part cash box and part bank transfer). Each payment posts
  `Dr SupplierAP (payment)` / `Cr Wallet (cash_leg)` (paired 1:1 via
  `counterpart_line_id`, copying the method's default `wallet_id` at write time,
  with no wallet-balance floor) and allocates `payment -> charge` inside the
  same journal entry. When `on_account == 0`, the purchase settles immediately
  with zero net payable change while remaining visible on the supplier statement.
- **On account (`on_account > 0`)**: acquires the supplier's `ledger_account_id`
  advisory lock and `suppliers FOR UPDATE` (`is_active` required;
  `suppliers.credit_limit` is informational only per
  [ADR 0013](adr/0013-supplier-credit-limit-is-informational.md)). After posting,
  `apply_available_credit` allocates unapplied advance credit oldest-first
  (`seq ASC, line_no ASC`) across open `payment` and `return_credit` lines.
  `CompletedPurchaseResponse.credit_applied` reports how much advance credit
  covered automatically (`"0.00"` when none applied).

- **Operational payment record (`payments` + `payment_tenders`)**: whenever at
  least one upfront tender is paid (`!payments.is_empty()`), completion
  atomically inserts one `payments` header (`kind = 'purchase_payment'`,
  `direction = 'outflow'`, `total = Σ payments`, `purchase_id = purchases.id`,
  `supplier_id = purchases.supplier_id`, `journal_entry_id`) and one
  `payment_tenders` row per tender (`line_no = 1..=N`, linked 1:1 to each wallet
  `cash_leg` `journal_line_id`, carrying optional trimmed `reference_number`
  <= 120 chars and `note` <= 500 chars; oversized values return `400`).
  Purchases paid 100% on account or with zero total skip the operational payment
  header (`payment_id = null`, `payment_doc_number = null`) and do not consume
  `payments_doc_number_seq`. Reading a purchase back returns `payments[]`
  (method, wallet, amount, `reference_number`, `note` in `line_no` order),
  `on_account` (`total - Σ payments`), `payment_id`, and `payment_doc_number`.

See `docs/supplier-accounts.md` for the full payables sub-ledger, supplier
payments, credit refunds, and payables aging.

## Why a completed purchase cannot be edited or discarded

`completed` is terminal; mutating items, supplier, purchase date, external
reference, discarding, or re-completing a completed purchase returns `409`.
History is immutable so stock movements and journal entries remain auditable.

## External document reference

A purchase can carry the number of the document its supplier issued (for
example `Invoice A 001-000456`), so the goods in the stock ledger can be traced
back to the supplier's invoice or receipt.

`external_reference` is optional free text:

- While the purchase is a `draft`, `PUT /api/v1/purchases/{id}/external-reference`
  sets or clears it (`{"external_reference": "<text>" | null}`), matching the
  `purchase_date` route.
- `POST /api/v1/purchases/{id}/complete` accepts an optional
  `external_reference` too: omitted or `null` keeps whatever the draft already
  carries, a provided value overrides it, and a blank string clears it. The
  reference is written in the same `UPDATE` that closes the purchase, so it is
  frozen with the rest of the row afterwards.
- The text is trimmed and truncated at 120 characters on a character boundary,
  never rejected: a long document number is no reason to lose the purchase.
- Duplicates are allowed. Two invoices from the same supplier may legitimately
  share a visible number, so the column has no `UNIQUE` constraint.

## Purchase date, due date, and ledger search

Each purchase carries a `purchase_date` (`YYYY-MM-DD`), defaulting to the
configured store business date (`app_settings.timezone`) when a draft is
created. While `draft`, operators can update it via `PUT /api/v1/purchases/{id}/date`
or pass an optional `purchase_date` override in `POST /api/v1/purchases/{id}/complete`.
Once closed, `purchase_date` is frozen along with the rest of the purchase row.

Each purchase also carries an optional `due_date` (`YYYY-MM-DD`):

- Attaching a supplier with `payment_term_days = N` automatically sets
  `due_date = purchase_date + N` (clearing the supplier or attaching one with
  no default clears `due_date` to `null`).
- Updating `PUT /api/v1/purchases/{id}/date` shifts `due_date` automatically
  when it still matches `old_purchase_date + N`, while preserving any manual
  override or explicit clear.
- Operators can set or clear `due_date` directly while `draft` via
  `PUT /api/v1/purchases/{id}/due-date` (`{"due_date": "YYYY-MM-DD" | null}`)
  or pass tri-state `due_date` in `POST /api/v1/purchases/{id}/complete`
  (omitted preserves the draft's value, explicit `null` clears it, a date
  overrides it). Once closed, `due_date` is frozen with the row.

`GET /api/v1/purchases` supports full-ledger filtering via `supplier_search`
(case- and accent-insensitive match per whitespace-separated word against
supplier name, supplier tax ID, or the purchase's `external_reference`) and
`product_search` (the same word and accent folding against any line item's
product name or SKU). Every typed word must match somewhere in the searched
fields, in any order (`chango azucar` finds `Azúcar Chango`); `%`, `_` and `\`
are literal text, never wildcards, and a blank box means no filter. Both
predicates run in `list_purchases` and `count_purchases`, so a page's `total`
always matches the items the same filter returns. Each item in
`PurchaseResponse` also includes `product_sku` when the product has one.

## API

All routes require a session (`401` without a cookie). Errors use
`application/problem+json` (RFC 7807).

| Method | Route | What it does |
|---|---|---|
| POST | `/api/v1/purchases/draft` | Opens a draft or reuses the operator's open one (`201` created, `200` reused) |
| GET | `/api/v1/purchases?status=&supplier_id=&supplier_search=&product_search=&limit=&offset=` | Paginated purchases (`{items, limit, offset, total}`), newest first; every item carries `doc_number` (`null` while draft, sequential positive integer once completed), `payments[]`, `on_account`, `payment_id`, `payment_doc_number`, and `operator: { id, display_name } \| null` (`ActorRef` of the user who completed the purchase, or of its creator while draft; preserved even if the user is later deactivated, `null` only if the user row is gone) |
| GET | `/api/v1/purchases/{id}` | Full purchase with `doc_number`, items (including `product_name`, `product_sku`, `unit_code`, and live `catalog_cost`), `payments` (each tender as `{payment_method_id, payment_method_name, wallet_id, wallet_name, amount, reference_number, note}` ordered by `line_no`), `on_account`, `payment_id`, `payment_doc_number`, `purchase_date`, `due_date`, `external_reference`, `operator` (`ActorRef`), supplier snapshot/live name and tax ID (`supplier_tax_id`), and calculated/frozen total |
| PUT | `/api/v1/purchases/{id}/supplier` | Attaches or clears the draft's supplier (`{"supplier_id": "<uuid>"}` or `null`) and applies/clears default `due_date` from `payment_term_days` |
| PUT | `/api/v1/purchases/{id}/date` | Updates the draft's `purchase_date` (`{"purchase_date": "YYYY-MM-DD"}`) and shifts default `due_date` if untouched |
| PUT | `/api/v1/purchases/{id}/due-date` | Sets or clears the draft's `due_date` (`{"due_date": "YYYY-MM-DD"}` or `null`) |
| PUT | `/api/v1/purchases/{id}/external-reference` | Sets or clears the draft's `external_reference` (`{"external_reference": "<text>"}` or `null`) |
| POST | `/api/v1/purchases/{id}/items` | Adds a line (if already present, adds quantity and updates `unit_cost`) |
| PUT | `/api/v1/purchases/{id}/items/{product_id}` | Sets `quantity` (`> 0`) and `unit_cost` |
| DELETE | `/api/v1/purchases/{id}/items/{product_id}` | Removes the line |
| POST | `/api/v1/purchases/{id}/complete` | Completes the purchase and assigns `doc_number` from `purchases_doc_number_seq` (`payments` with optional tender `reference_number` <= 120 chars and `note` <= 500 chars; oversized values return `400`, optional `on_account`, optional `note`, optional `purchase_date`, optional `external_reference`, optional tri-state `due_date`, optional `idempotency_key`), writes `stock_movements`, `product_supplier_costs` (for `unit_cost > 0`), a balanced `journal_entry` (Option A `charge` + upfront `payment`/`cash_leg` + automatic `credit_applied`), and an operational `payments` header (`purchase_payment`) + `payment_tenders` when upfront tenders are paid, returning `doc_number`, `payment_id`, `payment_doc_number`, and `cost_changes[]` for lines differing from `products.cost`; when the purchase is linked to a Pedido (`purchase_order_id`), the same transaction marks that Pedido `converted` |
| POST | `/api/v1/purchases/{id}/cancel` | Discards a `draft` by physically deleting it and its items (`204`, without consuming a `doc_number`); `409` on completed, `404` if missing |

## What is missing

- **VAT breakdown**: the supplier's document number is recorded as
  `external_reference`, without structured fiscal numbering or tax lines.
- **Orphan drafts**: old abandoned drafts are not cleaned up automatically.

See `docs/purchase-returns.md` for returning merchandise against a completed
purchase — including auditable contra-entry reversals of mistaken purchase
returns (`POST /api/v1/purchase-returns/{id}/reverse`).

## Lifecycle

`purchases.status` is `text DEFAULT 'draft'::text NOT NULL`, guarded by
`purchases_status_valid` (`CHECK (status IN ('draft', 'completed'))`)
(`migrations/0001_init.sql`). `PurchaseStatus::is_editable` is `true` for
`draft` alone (`src/purchases/model.rs`). Discarding a draft physically deletes
the row and cascades its `purchase_items`.

```mermaid
stateDiagram-v2
    [*] --> draft: POST /api/v1/purchases/draft
    draft --> completed: POST /api/v1/purchases/{id}/complete
    draft --> [*]: POST /api/v1/purchases/{id}/cancel (DELETE)
    completed --> [*]
```

| Transition | Trigger | Guard | Code |
|---|---|---|---|
| (none) -> `draft` | `POST /api/v1/purchases/draft` | one open **manual** draft per user: partial unique index `purchases_one_open_draft_per_user_idx` scoped to `status = 'draft' AND purchase_order_id IS NULL` (migration 0004) with `INSERT ... ON CONFLICT (created_by) WHERE status = 'draft' AND purchase_order_id IS NULL DO NOTHING`; linked conversion drafts are ignored and may coexist | `src/purchases/repository.rs` `open_or_find_draft`; `migrations/0004_purchase_order_conversion.sql` |
| `draft` -> `completed` | `POST /api/v1/purchases/{id}/complete` | `purchases FOR UPDATE` + `PurchaseStatus::is_editable()`; closing `UPDATE` repeats `status = 'draft'`; supplier attached; at least one line; every product active and not a service; `Σ payments + on_account == total`; a positive-total purchase takes the supplier `ledger_account_id` advisory lock and `suppliers FOR UPDATE` verifies active supplier on both cash and on-account paths (a zero-total purchase still locks `suppliers FOR UPDATE`) | `src/purchases/repository.rs` (`lock_draft`, `load_draft_lines`, `lock_products_and_compute_total`, `close_purchase`, `complete`) |
| `draft` -> (deleted) | `POST /api/v1/purchases/{id}/cancel` | `DELETE FROM purchases WHERE id = $1 AND status = 'draft'` (cascades `purchase_items` via `ON DELETE CASCADE`); if 0 rows affected, checks `EXISTS`: existing completed row answers `NotEditable` (`409`), missing row answers `NotFound` (`404`) | `src/purchases/repository.rs` `cancel` |
| `completed` -> anything | — | refused: trigger `purchases_prevent_closed_mutation` (`purchases_closed_are_immutable`) raises `closed purchases are immutable` on every `UPDATE` and `DELETE` of a non-draft row (firing `BEFORE DELETE` so FK cascade never touches completed `purchase_items`) | `migrations/0001_init.sql` `purchases_closed_are_immutable` |

A `draft` with `purchase_order_id` set is a linked conversion draft: it is created by `POST /api/v1/purchase-orders/{id}/convert`, coexists with the operator's one open manual draft, and on `complete` transitions the Pedido from `confirmed` to `converted` in the same transaction (an idempotent replay does not attempt a second transition).

**Findings.** None found.
