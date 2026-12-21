---
title: Purchase returns (supplier returns)
owner: TBD
sources:
  - src/purchase_returns/**
  - src/ledger/**
  - src/supplier_accounts/**
  - src/payments/**
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Purchase returns (supplier returns)

## The central decision: the return is a document, the purchase is a fact

A completed purchase is never edited, cancelled, or reopened. Returning
merchandise to a supplier is recorded as an append-only **purchase return**
(`purchase_returns` + `purchase_return_items`, initialized in
`migrations/0001_init.sql`), linked to the completed purchase, with its own
lines, reason, stock outflows, and one balanced double-entry journal entry.

Related docs: `docs/purchases.md` (purchase lifecycle and completion),
`docs/supplier-accounts.md` (payables sub-ledger, advance credit, and credit
refunds), `docs/payments.md` (wallets and the double-entry core),
`docs/catalog.md` (`purchase_return` stock outflows), and `docs/credit-notes.md`
(customer returns mirror).

## Core invariants

1. **Bound to the linked purchase by design.** Only `completed` purchases can be
   returned (`409` on `draft`, `404` on unknown or discarded draft purchase). Returned
   lines must reference `product_id`s that exist on `purchase_items` (`422`
   otherwise) and obey the product's unit rule (see `docs/purchases.md`).
   Cumulative returned quantity per product across all returns of
   the purchase can never exceed `purchase_items.quantity` (`409` naming the
   remaining returnable quantity).
2. **Frozen unit cost, server-computed total.** The client sends only
   `{product_id, quantity}` — never a cost or total. The server copies each
   line's frozen `unit_cost` from `purchase_items`, computes
   `total = SUM(ROUND(qty * unit_cost, 2))` with half-away-from-zero per-line
   rounding, and rejects any return where
   `already_returned + total > purchase.total` (`409` naming the money
   allowance left). Zero-cost promotional lines (`unit_cost = 0`) are valid and
   produce `total = "0.00"` with no journal entry.
3. **Returned goods leave stock with an availability check.** Every returned
   line writes a `stock_movements` row with `reason = 'purchase_return'` (sign
   `-1`), positive `quantity`, the frozen `unit_cost`, and
   `purchase_return_id = return.id`. Before any write, the transaction locks
   `products FOR UPDATE` in deterministic `product_id ASC` order and verifies
   `available_stock >= quantity`; insufficient stock rejects the whole return
   with `409`.
4. **Debt is cancelled first; the operator chooses how to settle paid surplus (unified double-entry).**
   Under the supplier's `ledger_account_id` advisory lock, the return posts one
   balanced `journal_entry` (`entry_type = 'purchase_return'`, `purchase_return_id = return.id`) with
   `Dr SupplierAP (return_credit = total)` and `Cr PurchasesCost (purchases_leg = total)`:
   - `debt_cancelled = min(return_total, max(purchase_outstanding, 0))` —
     allocated in `ledger_allocations` from `return_credit` to the purchase's
     `charge` line.
   - `surplus = return_total - debt_cancelled` — handled according to the
     operator's explicit `surplus_mode`:
     - **`wallet_refund`** (default): splits `surplus` proportionally in integer
       cents across the tenders `(wallet_id, payment_method_id)` that paid for
       the purchase (upfront purchase tenders plus allocated drawer payments)
       using each tender's **remaining refundable capacity**
       (`paid - prior_purchase_refunded`), avoiding the multi-tender Alabama
       paradox across sequential returns. For each positive tender share, posts
       `Dr Wallet (cash_leg)` / `Cr SupplierAP (return_refund)` (paired 1:1 via
       `counterpart_line_id`) and allocates `return_credit -> return_refund`
       inside the same journal entry. Because `return_credit` (`-surplus`) and
       `return_refund` (`+surplus`) net to zero on `supplier_ap`, the supplier's
       balance stays exact while the statement shows both the return and the
       cash refund. When at least one cash refund tender is posted, the same
       transaction inserts one `payments` header
       (`kind = 'purchase_return_refund'`, `direction = 'inflow'`,
       `supplier_id = purchase.supplier_id`, `purchase_return_id = return.id`)
       and `payment_tenders` 1:1 with each `cash_leg` `journal_line_id`. If
       remaining wallet capacity is smaller than `surplus` (for instance,
       because the purchase was settled with prior supplier credit rather than
       wallet money), the return is refused whole with `409` naming the
       remaining wallet capacity so the operator can choose `supplier_credit`
       instead.
     - **`supplier_credit`**: allocates `surplus` from `return_credit`
       oldest-first against any open purchases of the same supplier inside the
       same locked transaction and leaves only the remaining surplus as
       `available_credit`. Inactive suppliers are not blocked so purchases
       settled via prior return credit remain returnable and refundable via
       `POST /api/v1/suppliers/{id}/credit-refunds`. Future on-account purchase
       debt automatically consumes unallocated `return_credit` lines oldest-first
       via `apply_available_credit`. No `payments` row is created for
       `supplier_credit`, debt-only, or zero-total purchase returns.
5. **One lock order, idempotent retries, atomic rollback.** Every positive-total
   return locks in a deadlock-free hierarchy —
   `purchases FOR NO KEY UPDATE` → `products FOR UPDATE (product_id ASC)` →
   supplier `ledger_account_id` advisory lock through `lock_supplier`
   (`SET LOCAL lock_timeout = '5s'`, `55P03` → `409`) — and never locks the
   `suppliers` row; a zero-total return skips the supplier lock and posts no
   journal entry. The order matches concurrent completions, sales, supplier
   payment allocations, and deactivations. Optional
   `idempotency_key` (trimmed; blank or `> 100` chars → `422`), unique per
   `(purchase_id, idempotency_key)`, answers `201` on first create and `200` on
   replay without writing duplicate rows. Any failure rolls back cleanly with
   zero side effects.

## Historical snapshots

Issued return lines never read the live catalog for display. When a return is
created, each `purchase_return_items` row copies the parent completed purchase
line's frozen snapshot: `product_name`, optional `sku` (`NULL` preserved), and
`unit_code`, alongside the frozen `unit_cost`. `item_rows` reads those stored
columns directly, so renaming a product, changing its SKU, or changing its unit
later never rewrites a historical return.

The returnable-lines view reads the same `product_name`, `sku`, and `unit_code`
from the completed parent `purchase_items` row; it still joins
`products`/`product_units` only for the live `allows_fractional` flag that
validates fractional-quantity returns. The summary header exposes
`supplier_tax_id` read directly from frozen `purchases.supplier_tax_id` (never
`COALESCE` with the live supplier row), so a `NULL` tax ID at purchase
completion stays `null` even if a tax ID is added later.

The database pins the snapshot text with
`purchase_return_items_product_name_not_blank`,
`purchase_return_items_sku_not_blank`, and
`purchase_return_items_unit_code_not_blank`.

## Database line-item integrity

`purchase_return_items` carries `purchase_id` and `purchase_item_id` alongside
`purchase_return_id` and `product_id` (`migrations/0001_init.sql:722-732`) so
the schema itself binds every returned line to the purchase line it reverses:

- `UNIQUE (purchase_return_id, purchase_item_id)`
  (`purchase_return_items_unique_purchase_item`,
  `migrations/0001_init.sql:1159`): one return names each purchase line at most
  once.
- Composite foreign key `(purchase_return_id, purchase_id) REFERENCES
  purchase_returns(id, purchase_id)`
  (`purchase_return_items_purchase_return_purchase_fkey`,
  `migrations/0001_init.sql:1375`), backed by `UNIQUE (id, purchase_id)` on
  `purchase_returns` (`:1175`), keeps the returned line on the return's own
  purchase.
- Composite foreign key `(purchase_id, purchase_item_id, product_id)
  REFERENCES purchase_items(purchase_id, id, product_id)`
  (`purchase_return_items_purchase_item_fkey`, `migrations/0001_init.sql:1383`),
  backed by `UNIQUE (purchase_id, id, product_id)` on `purchase_items`
  (`:1143`), rejects any line whose purchase, purchase item and product
  disagree.
- Deferred constraint trigger `purchase_return_items_fit_purchase_line_check`
  (`migrations/0001_init.sql:2799-2802`, function
  `purchase_return_items_fit_purchase_line()` at `:2691-2726`) runs at commit,
  requires `purchase_return_items.unit_cost = purchase_items.unit_cost`, and
  caps `SUM(purchase_return_items.quantity)` per `purchase_item_id` at
  `purchase_items.quantity` across every return of the purchase. The trigger
  reads the purchase line with `FOR NO KEY UPDATE` (`:2703`), so concurrent
  writers against the same `purchase_item_id` serialize before summing the
  returned quantity instead of both acting on a stale total.
- Btree index `purchase_return_items_purchase_item_idx`
  (`migrations/0001_init.sql:1706`) backs the per-line quantity sum and the
  composite foreign-key lookups on `purchase_item_id`.

Both composite foreign keys use `ON DELETE RESTRICT`. The service already
enforces these rules and answers `409`/`422`; the schema is the backstop. The
money ceiling remains `purchase_returns_total_ceiling_check`
(`migrations/0001_init.sql:2789-2792`).

## Contra-entry reversals (`POST /api/v1/purchase-returns/{id}/reverse`)

An issued purchase return is append-only and never deleted or edited. When a
purchase return was issued in error, either an `owner` or a `manager`
(`AuthUser`) can reverse it via `POST /api/v1/purchase-returns/{id}/reverse`
with `{ reason, idempotency_key? }`:

- **Validation (`422`)**: `reason` is required, trimmed, and bounded to
  `1..=500` characters (`crate::ledger::normalize_reversal_reason`). Optional
  `idempotency_key` is trimmed and bounded to `1..=100` characters.
- **Zero-total policy (`409`)**: a zero-total purchase return posts no
  `journal_entries` row and therefore has no ledger entry to reverse; requests
  targeting it return `409 Conflict` (`zero-total purchase returns have no
  ledger entry to reverse`).
- **Global lock order (`SET LOCAL lock_timeout = '5s'`, SQLSTATE `55P03` -> `409`)**:
  1. Parent `purchases` row `FOR NO KEY UPDATE`.
  2. Affected `products` rows `FOR NO KEY UPDATE` in deterministic
     `product_id ASC` order (deduplicated from the purchase return's
     `stock_movements` where `reason = 'purchase_return'`; subsumes `FOR SHARE`
     from `product_quantities_are_valid()` and `FOR KEY SHARE` FK RI checks
     without lock upgrades, matching `purchase_returns::create`'s
     `purchases -> products (product_id ASC) -> supplier advisory lock`
     hierarchy with zero AB-BA deadlock cycle).
  3. Supplier AP `ledger_account_id` advisory lock (`ledger::lock_account`).
  4. Target `journal_entries` row `FOR UPDATE` inside `ledger::post_reversal`.
- **Scoped idempotency (`200` / `409`)**: checked before `already_reversed` and
  the downstream credit refund guard using
  `(idempotency_scope = pr_entry_id, entry_type = 'reversal', idempotency_key)`
  and a canonical SHA-256 hash of `(pr_entry_id, reason)`. Repeating the exact
  same key and reason returns `200 OK` with the reversed
  `PurchaseReturnResponse`. Reusing a key with a different reason returns
  `409 Conflict`. Reversing an already-reversed purchase return without a
  matching idempotency key returns `409 Conflict`.
- **Safety guards (`409`) & stock restoration**:
  - **Downstream credit refund guard**: if unapplied supplier credit granted by
    this purchase return was refunded via
    `POST /api/v1/suppliers/{id}/credit-refunds` and that `credit_refund` entry
    is still active, reversal is rejected until the credit refund is reversed
    first (`POST /api/v1/payments/{id}/reverse`).
  - **Stock restoration (no shortfall guard)**: reversing a purchase return
    restores the returned units back into inventory
    (`MovementReason::PurchaseReturnReversal`, sign `+1`), so stock never
    decreases and reversal succeeds even when current product stock is `0`.
- **Atomic writes**: inside the same transaction, `ledger::post_reversal` posts
  one 1:1 mirrored `entry_type = 'reversal'` journal entry
  (`reverses_entry_id = pr_entry_id`, `note = reason`), reversing purchases
  cost, supplier AP, and any `purchase_return_refund` wallet `cash_leg` lines
  (visible as `reversal_out` on `GET /api/v1/wallets/{id}/movements`), and
  inserts one `stock_movements` row with `reason = 'purchase_return_reversal'`,
  `purchase_return_id = pr.id`, preserved `unit_cost`, and `note = reason`
  mirroring every original `purchase_return` movement.
- **Freed return ceilings**: both read projections (`for_purchase`,
  `returnable_lines`, `remaining_tenders`) and write-side ceilings
  (`returned_so_far`, `returnable_lines`, `remaining_tenders`, and the DB
  triggers `purchase_returns_fit_purchase_total` /
  `purchase_return_items_fit_purchase_line`) exclude reversed purchase returns,
  so freed quantities, amounts, and wallet tender refund capacities can be
  re-returned on a new purchase return.

## API

All routes require an authenticated session (`401` without a cookie) and use
RFC 7807 `application/problem+json` errors. Decimals are strings in both
directions.

| Method | Route | What it does |
|---|---|---|
| GET | `/api/v1/purchases/{id}/returns` | `200` `PurchaseReturnsSummaryResponse`: `purchase_doc_number` (`null` while draft), frozen `supplier_tax_id`, purchase totals, `purchase_outstanding`, `wallet_refundable_capacity`, returnable lines (each with `product_name`, `product_sku`, `unit_code` snapshots from the completed purchase), and issued returns (each carrying sequential `doc_number`, `payment_id` and `payment_doc_number` when a wallet-refund operational payment was recorded or `null` otherwise, reversal metadata `is_reversed`, `reversal_entry_id`, `reversed_at`, `reversal_reason`, and `operator: { id, display_name } \| null` `ActorRef`, preserved even if the issuing user is later deactivated) in a `REPEATABLE READ, READ ONLY` snapshot (`404` unknown purchase) |
| POST | `/api/v1/purchases/{id}/returns` | Creates a return from `{reason?, items: [{product_id, quantity}], surplus_mode?, idempotency_key?}` (`reason` may be omitted, `null` or blank, at most 500 characters, and is `null` in the response when none was given); `201` fresh / `200` replay `PurchaseReturnResponse` (including sequential `doc_number` assigned from `purchase_returns_doc_number_seq`, `payment_id` and `payment_doc_number` when wallet refunds were posted — preserved on replays without advancing either sequence — reversal metadata `is_reversed`, `reversal_entry_id`, `reversed_at`, `reversal_reason`, `operator: { id, display_name } \| null`, and frozen `product_name`, `product_sku`, `unit_code` on each item) |
| POST | `/api/v1/purchase-returns/{id}/reverse` | Reverses a purchase return via a contra journal entry and `purchase_return_reversal` stock movements from `{reason, idempotency_key?}`; `200` `PurchaseReturnResponse` (reversed or idempotent replay, with `is_reversed = true`, `reversal_entry_id`, `reversed_at`, `reversal_reason`), `404` missing, `409` zero-total / already reversed / idempotency conflict / active downstream credit refund / busy lock, `422` invalid reason or key |

## UI

- `/operations/purchases` exposes a **Return** action on every completed
  purchase, in both the ledger cards and the purchase detail drawer. The action
  opens the create-return dialog in place without leaving the workspace; the
  standalone `/operations/purchases/{id}/return` page remains as a fallback
  when the inline return summary failed to load.
- The create dialog shows the purchase origin card (supplier, purchase and due
  dates, external reference, total, already returned, open payable), returnable
  lines, a live preview of debt cancelled vs paid surplus, the explicit
  `wallet_refund` vs `supplier_credit` selector with remaining wallet capacity,
  an optional reason, and a plain-HTTP-safe idempotency key preserved across
  failed submits and cleared when the inputs change.
- Issued returns are nested under their completed purchase in the ledger and in
  the purchase detail drawer; selecting one opens the return detail dialog in
  place with total, payable cancelled, credit granted, operator, reason, lines,
  and wallet refunds. The standalone page also lists issued returns in a table.
- Active returns expose a **Reverse** action (with a mandatory reason and
  confirmation dialog) in the purchase detail drawer, the standalone return
  page, the purchase-return detail dialog, and account statements; reversed
  returns render a `Reversed` badge with their `reversal_reason` and hide the
  action. Wallet movements display `reversal_in` / `reversal_out` kinds and
  stock movements label `purchase_return_reversal`.

## What is missing

- **Fiscal debit/credit note numbering**: returns carry an internal sequential
  `doc_number`, not a tax-authority-issued fiscal document number.
- **VAT breakdown**: return totals match the frozen purchase line costs without
  tax line itemization.
