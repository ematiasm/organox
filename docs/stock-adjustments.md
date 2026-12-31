---
title: Stock adjustments
owner: TBD
sources:
  - src/stock_adjustments/**
  - src/catalog/model.rs
  - src/catalog/repository.rs
  - src/catalog/handlers.rs
  - src/sales/repository.rs
  - src/credit_notes/**
  - frontend/src/routes/(app)/operations/adjustments/**
  - frontend/src/lib/i18n/**
  - migrations/0015_stock_adjustments_enum.sql
  - migrations/0016_stock_adjustments.sql
  - migrations/0017_stock_movements_require_source.sql
  - tests/stock_adjustments.rs
  - tests/db_invariants.rs
verified: 13ca126
status: current
---

# Stock adjustments

## The central decision: one reversible document with a typed reason

Stock losses, damages, expirations, and physical count corrections are recorded
as an append-only **stock adjustment** (`stock_adjustments` +
`stock_adjustment_items`, introduced by
`migrations/0016_stock_adjustments.sql`). The adjustment is its own document,
reversible through a single database-enforced transition, and every line writes
a `stock_movements` row linked by `stock_adjustment_id`. Stock stays the derived
sum of the movement ledger; the adjustment never edits a balance or rewrites
history.

Related docs: `docs/catalog.md` (movement sign and document sources),
`docs/data-model.md` (tables, enums, triggers), `docs/glossary.md`,
`docs/sales.md` (sale cost snapshot and active-product re-check),
`docs/credit-notes.md` (return movement cost snapshots), and ADR 0016.

## Reasons, directions, and movement mapping

| `stock_adjustment_reason` | Allowed item directions | Posted movement (`direction` → `reason`) | Reversal movement |
|---|---|---|---|
| `damage` | `out` only | `out` → `loss` (`−`) | `loss_reversal` (`+`) |
| `expiration` | `out` only | `out` → `loss` (`−`) | `loss_reversal` (`+`) |
| `loss` | `out` only | `out` → `loss` (`−`) | `loss_reversal` (`+`) |
| `count_correction` | `in` or `out` | `in` → `adjustment` (`+`); `out` → `adjustment_out` (`−`) | `in` → `adjustment_reversal` (`−`); `out` → `adjustment_out_reversal` (`+`) |

`stock_adjustment_reason` and `stock_adjustment_direction` are Postgres enums
(`migrations/0015_stock_adjustments_enum.sql`). `migrations/0015` also appends
the four new `movement_reason` values (`adjustment_out`, `adjustment_reversal`,
`adjustment_out_reversal`, `loss_reversal`) so the adjustment document has a
distinct ledger reason for every sign in both directions.

## Database invariants

Header (`stock_adjustments`):

- `doc_number bigint` is positive, unique, and assigned from
  `stock_adjustments_doc_number_seq` (displayed `ADJ-` in English, `AJ-` in
  Spanish via `formatDocNumber`).
- `reason` is required; `note` is required and non-blank; both the create
  `idempotency_key`/`idempotency_hash` and the reversal pair are stored together
  (both `NULL` or both set).
- `created_by` and `reversed_by` reference `users(id) ON DELETE RESTRICT`, so
  operator attribution survives deactivation. `reversed_at`,
  `reversed_by`, `reversal_reason`, and the reversal idempotency pair must all
  be absent before reversal or all present after it.
- Trigger `stock_adjustments_no_rewrite` forbids `DELETE` and forbids every
  update except the single `unreversed -> reversed` transition; once reversed,
  no later update is allowed.

Items (`stock_adjustment_items`):

- `UNIQUE (adjustment_id, product_id)` rejects duplicate products in one
  adjustment; `quantity numeric(12,3) > 0`; `unit_cost numeric(12,2)` is
  nullable and `>= 0`; `note` is optional and non-blank when present.
- `stock_adjustment_items_no_update` forbids `UPDATE` and `DELETE`.
- `stock_adjustment_items_enforce_direction` reads the header and rejects
  `in` items for `damage`/`expiration`/`loss`; migration `0017` also rejects any
  new item inserted into an already-reversed adjustment.
- `stock_adjustment_items_quantity_valid` and the product-history trigger call
  `product_quantities_are_valid()` / the same service and unit checks as the
  other quantity tables: a service cannot be adjusted, a non-fractional unit
  rejects fractional quantities, a product with adjustment-item history cannot
  become a service, and a product cannot move to a non-fractional unit while
  fractional adjustment quantities exist.

## Create (`POST /api/v1/stock-adjustments`)

- **Permissions:** any authenticated session (`AuthUser`): both `owner` and
  `manager` may create, list, inspect, and reverse adjustments.
- **Validation (`422`):** `note` is required, trimmed, and at most 500
  characters; `items` must contain at least one line; duplicate `product_id`
  is rejected; each `quantity` must be `> 0`, at most 3 decimals, and within
  the quantity ceiling; `damage`/`expiration`/`loss` allow only `out`; a
  fractional quantity on a non-fractional product is rejected; a service is
  rejected; a blank or overlong `idempotency_key` is rejected.
- **Lookups and conflicts:** an unknown product is `404`; an inactive product is
  `409`; an `out` line with insufficient derived stock is `409` with the
  product name and available/requested quantities. The stock check ignores
  `allow_out_of_stock_sales` — it is the sales policy, not an inventory-adjustment
  override.
- **Transaction and locking:** the transaction sets `lock_timeout = '5s'`
  (`55P03` → `409` busy), resolves the idempotent replay, then locks every
  product `FOR UPDATE` in deterministic `product_id ASC` order, re-checks the
  replay, validates all lines before writing anything, and writes the header,
  items, and movements atomically. A rejected request leaves no document,
  movement, or stock change.
- **Cost snapshot:** every item copies the locked product's `products.cost`
  (nullable) into both `stock_adjustment_items.unit_cost` and the posted
  movement's `unit_cost`. The response derives `line_cost =
  round_money(quantity * COALESCE(unit_cost, 0))` and `total_cost` as the sum of
  rounded line costs. Later catalog cost edits never change the frozen document
  or its movements.
- **Idempotency:** optional `idempotency_key` (trimmed, 1..=100 chars) is stored
  with a canonical SHA-256 payload hash of the normalized reason, note, and
  sorted items. The same key and payload replay the original document with
  `200` and write nothing (including after `FOR UPDATE` waits or a unique-index
  race); the same key with a different payload returns `409`.

## Reversal (`POST /api/v1/stock-adjustments/{id}/reverse`)

- **Request:** `{ reason, idempotency_key? }`. `reason` is required, trimmed,
  and bounded to 1..=500 characters (`normalize_reversal_reason`); optional
  `idempotency_key` follows the shared 1..=100 character rule.
- **Transaction and locking:** locks the adjustment header `FOR UPDATE`, then
  locks every affected product `FOR UPDATE` in `product_id ASC` order, with
  `SET LOCAL lock_timeout = '5s'` (`55P03` → `409` busy).
- **Stock check:** reversing an `in` item subtracts the quantity back out of
  stock, so each reversed `in` line re-checks derived stock and returns `409`
  `InsufficientStock` when unavailable. Reversing an `out` item adds stock back
  and needs no stock check.
- **Single transition and replay:** marking the header sets `reversed_at`,
  `reversed_by`, `reversal_reason`, and the reversal idempotency pair. A second
  reversal without the matching key is `409` `AlreadyReversed`; replaying the
  same key and reason returns `200` with the reversed document without writing
  another movement; reusing the key with a different reason is `409`.
- **Mirrored movements:** appends one `stock_movements` row per item with the
  mirrored reversal reason from the table above, the same `stock_adjustment_id`
  source, the item's frozen `unit_cost`, `note = reason`, and the reversing
  operator as `created_by`.
- **No ledger entry:** adjustments do not post to `journal_entries`. Accounting
  remains intentionally decoupled: there is no inventory asset account and no
  automatic shrinkage/write-off journal entry.

## Ledger integration and `signed_quantity`

`stock_movements.signed_quantity numeric(12,3)` is a generated stored column
added by `migrations/0016_stock_adjustments.sql` and is the single source of
truth for stock sign across all 12 `movement_reason` values:

| Positive (`+quantity`) | Negative (`−quantity`) |
|---|---|
| `purchase`, `return`, `purchase_return_reversal`, `adjustment`, `loss_reversal`, `adjustment_out_reversal` | `sale`, `purchase_return`, `credit_note_reversal`, `loss`, `adjustment_out`, `adjustment_reversal` |

Every stock-sum query in `src/` reads `SUM(signed_quantity)`; no duplicated
`CASE reason` SQL remains. `MovementReason::sign` in Rust mirrors the same signs
for display/domain helpers.

`stock_movements` now has five typed document source FKs (`sale_id`,
`purchase_id`, `credit_note_id`, `purchase_return_id`, `stock_adjustment_id`),
all `ON DELETE RESTRICT` with partial btree indexes.
`stock_movements_single_source` allows at most one; the updated
`stock_movements_source_matches_reason` requires `stock_adjustment_id` on
`adjustment_out`, `adjustment_reversal`, `adjustment_out_reversal`, and
`loss_reversal`, and permits it on legacy `adjustment`/`loss` rows.
Migration `0017_stock_movements_require_source.sql` adds the `NOT VALID` check
`stock_movements_require_document_source`: every new `sale` needs `sale_id`,
every new `purchase` needs `purchase_id`, and every new `adjustment`/`loss`
needs `stock_adjustment_id`; historical rows inserted before the rule remain
readable.

`POST /api/v1/products/{id}/movements` was retired in favor of this document
(the route is GET-only; POST returns `405 Method Not Allowed`).
`GET /api/v1/products/{id}/movements` still returns the product's history,
newest first, and each `MovementResponse` exposes `signed_quantity` and a
`source` tagged union that includes
`{ "kind": "stock_adjustment", "id": "<uuid>", "doc_number": N }`.

The API response fields follow the existing document conventions: decimal
strings in both directions, `operator` and `reversed_by_operator` as
`ActorRef { id, display_name } | null`, and item `product_name`/`sku`/`unit_code`
read from the current catalog row (quantity and cost are frozen on the item).

## API

All routes require an authenticated session (`401` without a cookie) and use
RFC 7807 `application/problem+json` errors.

| Method | Route | What it does |
|---|---|---|
| POST | `/api/v1/stock-adjustments` | Creates an adjustment from `{reason, note, items: [{product_id, direction, quantity, note?}], idempotency_key?}`; `201` fresh / `200` replay `StockAdjustmentResponse`; `404` missing product; `409` inactive product, insufficient stock, idempotency conflict, or busy lock; `422` invalid note, item, direction, quantity, unit rule, or key |
| GET | `/api/v1/stock-adjustments` | Paginated list newest first with filters `reason`, `status` (`active`/`reversed`), `product_id`, `from`, `to`, `q` (case- and accent-insensitive search over note, document number, `ADJ-`/`AJ-`, item product names/SKUs), and `limit` (default 50, clamped 1..=200) / `offset`; `200` `StockAdjustmentListResponse {items, limit, offset, total}` with each summary carrying item count, total cost, reversal metadata, and operator attribution |
| GET | `/api/v1/stock-adjustments/{id}` | `200` `StockAdjustmentResponse` with header, reversal metadata, and items; `404` missing |
| POST | `/api/v1/stock-adjustments/{id}/reverse` | Reverses the adjustment from `{reason, idempotency_key?}`; `200` `StockAdjustmentResponse` (reversed or idempotent replay), `404` missing, `409` already reversed, idempotency conflict, insufficient stock for an `in` line, or busy lock, `422` invalid reason or key |

## UI

- A new **Stock adjustments** entry under **Operations** opens
  `/operations/adjustments`. The workspace lists adjustments with search,
  reason, and status filters plus pagination, and shows document number, reason,
  note, item count, cost impact, operator, date, and status badges.
- The **New adjustment** dialog offers multi-product lines (each product at most
  once), reason selection, a required note, optional line notes, current stock
  and unit cost, and a live line/total cost impact. `damage`, `expiration`, and
  `loss` lock every line to `out`; `count_correction` allows `in` or `out`.
- Selecting a document opens the detail drawer with its frozen lines and
  reversal metadata. Active adjustments expose **Reverse adjustment**, which
  requires a non-blank reason and calls the reversal endpoint; reversed
  adjustments show the reversal reason and hide the action.
- `/operations/movements` and the product drawer display the new movement reason
  labels and link `stock_adjustment` sources to the adjustment workspace, using
  the localized `ADJ-`/`AJ-` document number.

## What is missing

- **Automatic accounting postings**: stock adjustments do not create
  `journal_entries` (no inventory asset or shrinkage/write-off account yet).
- **PDF export**: adjustments are not among the PDF documents.
- **Product-label snapshot**: item responses read the live product name, SKU,
  and unit code; only quantity and unit cost are frozen on the line.
- **Fiscal numbering**: `doc_number` is an internal sequential number, not a
  tax-authority document.
