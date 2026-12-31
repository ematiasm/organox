---
title: Sales
owner: TBD
sources:
  - src/sales/**
  - src/ledger/**
  - migrations/0001_init.sql
  - migrations/0016_stock_adjustments.sql
  - tests/sales.rs
verified: 13ca126
status: current
---

# Sales

## The central decision: the cart lives on the server

The cart does **not** live in the browser. It is a row in `sales` with status
`draft`, and its items are in `sale_items`.

Why:

1. **It survives a reload.** Refreshing the sale screen does not empty the cart.
   `POST /sales/draft` returns the open draft instead of creating a new one.
2. **It survives a network drop.** The cashier charges when the connection comes
   back.
3. **The total is computed by the server.** A total the browser believes can
   differ from the one charged; the one that counts is the one the API returns.
4. **Stock can be validated on every action**, not only at confirmation.

Every item mutation returns the **full recalculated sale**. The client does not
sum, does not validate and does not decide: it only renders.

## A draft never touches the stock or financial ledgers

A sale writes `stock_movements` and its double-entry `journal_entries` **only at
checkout**. Discarding a draft (`POST /api/v1/sales/{id}/cancel`) physically
deletes the draft and its `sale_items` (`ON DELETE CASCADE`) and leaves no trace
in either ledger. Each sale stock movement carries `sale_id = sale.id` and
leaves `purchase_id`, `credit_note_id`, `purchase_return_id`, and
`stock_adjustment_id` `NULL`.

That is why the `sales` table needs no stock or balance column, and why
discarding only applies to drafts: there is nothing to revert.

## The price is frozen when the item is added

`sale_items.unit_price` copies the product's price at the moment it is added.

If the product goes up in price while the cashier is charging, the cart total
**does not move**. On a completed sale that number is the price charged, and that
is how it stays audited.

## Product name, SKU, and unit freeze at checkout

Each `sale_items` row also keeps the historical product presentation:
`product_name`, optional `sku`, and `unit_code`, exposed as
`SaleItemResponse.product_name`, `product_sku`, and `unit_code`. Adding a line
copies the current values from the live `products` row and its `product_units`
unit. While the sale is a draft, reads return the live catalog values, so a
rename or SKU update is reflected immediately. Completion refreshes every line
from the locked live catalog rows **before** flipping `sales.status` to
`completed` (the immutability triggers would reject any edit once closed). From
then on, `find_sale` and `list_sales` return the frozen snapshot with
`CASE WHEN status = 'draft' THEN live ELSE snapshot END`; a nullable `sku` that
was `NULL` at completion stays `NULL` even if a SKU is added later. The line's
`unit` summary remains populated for the draft whole-quantity rule, and on a
closed sale its `code` matches the frozen `unit_code`.

The database pins the snapshot text with `sale_items_product_name_not_blank`,
`sale_items_sku_not_blank`, and `sale_items_unit_code_not_blank`.

## Checkout: one transaction, with the product locked

```text
BEGIN
  SELECT status, doc_number, customer_id, total, completed_at, idempotency_key
    FROM sales WHERE id = ? FOR UPDATE   -- the sale
  load items and read app_settings.allow_out_of_stock_sales
  for each item (ordered by product_id):
    SELECT is_active, cost, name FROM products WHERE id = ? FOR UPDATE  -- the product
    if not is_active → ROLLBACK, 409
    SUM(signed_quantity) → available stock
    if !allow_out_of_stock_sales and not enough → ROLLBACK, 409
    remember products.cost snapshot and accumulate server-calculated total
  verify Σ payments + on_account == total and active payment methods / wallets
  if customer_id IS NOT NULL and total > 0:
    lock_customer(customer.ledger_account_id) (SET LOCAL lock_timeout = '5s')
    if on_account > 0 → authorize_credit (active customer + credit_limit)
  for each item: INSERT stock_movements (reason='sale', sale_id=sale.id, unit_cost=<locked products.cost snapshot>)
  UPDATE sale_items SET product_name=?, sku=?, unit_code=? FROM locked products + product_units
  UPDATE sales SET status='completed', doc_number=nextval('public.sales_doc_number_seq'),
    total=?, completed_at=now(), idempotency_key=?, customer_name=?, customer_tax_id=?, due_date=...
  if total > 0:
    POST balanced journal_entry (entry_type='sale_completion', sale_id=sale.id)
    if on_account > 0 → apply_available_credit
    if payments non-empty → INSERT payments (kind='sale_payment', direction='inflow') + payment_tenders (1:1 with cash_leg lines)
COMMIT
```

The completion transaction re-checks `products.is_active` under that same
`FOR UPDATE` product lock. A product deactivated after being added to a draft
cannot be sold on completion: the request fails with `409 Conflict` (`the product
… is deactivated and cannot be sold`) and leaves stock, sale status, and ledger
unchanged. The locked row also supplies the `products.cost` snapshot written to
each sale movement's `unit_cost` (never the retail `unit_price`); credit-note
returns and reversals carry that cost forward.

Same discipline as every other stock document (for example stock adjustments).
When `app_settings.allow_out_of_stock_sales` is `false` (the default), with two
registers selling the last unit, one wins and the other gets `409` with the
exact available quantity. Covered by `two_drafts_competing_for_the_last_units`.
When the setting is `true`, the stock check is skipped and the stock balance may
go negative; the product row locks still serialize concurrent sales.

When the setting disallows out-of-stock sales and stock is missing **nothing is
written**: no movements, no journal entry, no status change. Covered by
`insufficient_stock_leaves_no_state_change`.

Under **Option A** (`docs/adr/0015-unified-double-entry-sub-ledger.md`), every
positive-total completed sale for a registered customer acquires the customer's
advisory lock through `lock_customer` (`SET LOCAL lock_timeout = '5s'` plus
`ledger::lock_account`) and posts through their AR sub-ledger (`charge` for
`sale.total` plus `payment` + wallet `cash_leg` and `ledger_allocations` for
every upfront tender). When `on_account > 0`, `authorize_credit` runs under that
lock and verifies that the customer is active and that `balance + on_account`
fits `credit_limit`. A customer deactivated mid-draft does not block a sale paid
in full (`on_account == 0`), because the goods already left and
`authorize_credit` only gates new credit exposure. A busy account answers `409`
so the operator retries instead of queueing indefinitely.

## A service is not sold as an item

`service_cannot_be_sold_as_item`. A service has no stock, so it cannot produce an
outbound movement. If a service ever has to be invoiced, the model changes: it
becomes an item that does not deduct stock, and that needs its own reasoning
about the ledger.

That refusal now also holds in the database, not only in this service: a
trigger on `sale_items` (one function shared by all six quantity tables, including `stock_adjustment_items`)
raises `23514` (`a service does not track stock: only products record
quantities`) for any quantity row naming a service, so direct SQL cannot put a
service in a cart either. A product with quantity history likewise cannot be
turned into a service at the database level.

## Whole quantities follow the product's unit

Adding or setting a line checks the quantity against the product's unit at add
time — the operator is told there, not at checkout. When the unit does not
allow fractions (`allows_fractional` is `false`, as for the seeded `unit`), a
fractional quantity (no selling 1.5 bottles) is `422`:

```json
{"title":"Validation Error","status":422,
 "detail":"the quantity must be a whole number: this product is measured in unit"}
```

`1.000` is whole — integrality is whether the fractional part is zero, not how
the value is written. A product in a measured unit (`g`, `kg`, `ml`, `l`, `m`)
takes fractional quantities as before. `SaleItemResponse` carries the line's
`unit` summary, so a draft reloaded from `GET /sales/{id}` applies the same
rule to the lines already in the cart, with no second request per row.

Credit notes obey the same rule: a credit-note line for a whole-unit product
cannot carry a fractional quantity (`422`, same message), because the
underlying sale could never have recorded one.

The service check is the good error message, not the guarantee: the
`sale_items` trigger is the backstop, and a `23514` that slips past the service
(a concurrent commit between check and write) is answered `409` with the fixed
message `the quantity conflicts with the product's unit or recorded history;
reload the product and try again` — never a `500`, and never the trigger's own
text, which stays in the server log.

## The customer is optional, and its name and tax ID freeze at checkout

A sale may name the customer it serves: `PUT /sales/{id}/customer` attaches or
clears one, and only on a draft — a completed sale is a fact that takes no new
customer (`409`), and a discarded draft no longer exists (`404`). The customer
must exist (`404`) and be active (`409`): those checks reuse the customers
module's own rule, not a copy in sales SQL.

`SaleResponse.customer_name` and `SaleResponse.customer_tax_id` follow the live
registry while the sale is a draft — the sale is still editable, so both are
too. The moment the sale completes, the same `UPDATE` that flips `status` and
freezes `total` also freezes the name onto `sales.customer_name` and the tax ID
onto `sales.customer_tax_id`. After that the snapshot wins, so renaming the
customer or editing its tax ID never rewrites what a charged sale says. Closed
reads select `CASE WHEN status = 'draft' THEN c.tax_id ELSE s.customer_tax_id
END` (never `COALESCE`), so an anonymous sale or a customer without a tax ID at
completion stays `null` even if a tax ID is added later. The same discipline
applies as to `sale_items.unit_price`. The database pins the pair with
`sales_customer_tax_id_needs_its_customer` and
`sales_customer_tax_id_not_blank`.

A customer deactivated between the attach and the checkout does **not** block
a cash-paid sale: the goods already left, and the snapshot is still taken.

The registry itself — its fields, deactivation and what it does not have yet —
is documented in `docs/customers.md`.

## Completion idempotency

`POST /api/v1/sales/{id}/complete` accepts an optional `idempotency_key`
(string). The key is trimmed with the shared `normalize_idempotency_key` rules:
a blank string or one longer than 100 characters is rejected with `422` before
the completion transaction opens or locks any row. Callers that omit the key
keep the original behavior unchanged.

The key is stored on the completed `sales` row (`sales.idempotency_key`), pinned
by `sales_idempotency_key_not_blank` and
`sales_idempotency_key_only_when_completed` (non-null keys exist only on
`completed` rows), and made unique by the partial index
`sales_idempotency_key_unique`.

Inside the completion transaction the `sales` row is locked `FOR UPDATE`:

- **Completed row with the same key**: this is a retry, not a second sale. The
transaction rolls back without writing, and the API answers `200` with the
original `CompletedSaleResponse` reconstructed from persisted rows: `doc_number`,
`total`, and `completed_at` from the locked row (without advancing
`sales_doc_number_seq`), `movement_ids` from `stock_movements.sale_id`,
`payment_movement_ids` from the `sale_completion` journal entry's `cash_leg`
lines, `payment_id` and `payment_doc_number` from the `payments` header (when
upfront tenders were collected, without advancing `payments_doc_number_seq`),
and `credit_applied` from the allocations targeting that entry's
`charge` line whose source entry predates the sale entry. Later customer
receipts or return credits allocated to the same charge line are never
included, so `credit_applied` stays what checkout originally reported. No
second stock movement, journal entry, operational payment, or allocation is written.
- **Completed row with no key or a different key**: `409 Conflict` (the sale is
closed), as before. A discarded draft is physically deleted and returns `404`.
- **Draft row**: completion proceeds normally and stores the key. If another
completed sale already owns that key, the partial unique index violation is
mapped to `409 Conflict` and the entire transaction rolls back, leaving the
draft open with no stock or ledger writes.

Concurrent keyed completions of the same draft serialize on the `sales` row
lock: one commits the sale, and the waiting retry observes the completed row
with the matching key and replays the same response.

The POS screen generates one plain-HTTP-safe UUID per checkout attempt, reuses
it across retries of the same cart/payment snapshot, and clears it when the
attempt succeeds or the cart, customer, payment method, on-account amount, or
batch due date changes.

## Payment due date

Each sale carries an optional `due_date` (`YYYY-MM-DD`). Attaching a customer
with `payment_term_days = N` sets `due_date = business date + N` (clearing the
customer or attaching one with no default clears it). While `draft`, operators
can set or clear it via `PUT /api/v1/sales/{id}/due-date`
(`{"due_date": "YYYY-MM-DD" | null}`) or pass tri-state `due_date` in
`POST /api/v1/sales/{id}/complete` (omitted keeps the draft's value, explicit
`null` clears it, a date overrides it). Once closed, `due_date` is frozen with
the row.

## API

| Method | Route | What it does |
|---|---|---|
| POST | `/api/v1/sales/draft` | Opens a draft or returns the open one (`reused: true`) |
| GET | `/api/v1/sales/{id}` | Sale with `doc_number` (`null` while draft, sequential positive integer once completed), items (each carrying `product_name`, `product_sku`, `unit_code`, and its product's `unit`), total, `payments` (each tender as `{payment_method_id, payment_method_name, wallet_id, wallet_name, amount, reference_number, note}` ordered by `line_no`), `on_account`, `payment_id`, `payment_doc_number`, `customer_id`, `customer_name`, `customer_tax_id`, `due_date`, and `operator: { id, display_name } \| null` (`ActorRef` of the user who completed the sale, or its creator while draft; preserved if deactivated, `null` only if the user row is gone) |
| POST | `/api/v1/sales/{id}/items` | Adds; if it was already there, adds the quantity |
| PUT | `/api/v1/sales/{id}/items/{product_id}` | Sets the quantity; `0` removes it |
| DELETE | `/api/v1/sales/{id}/items/{product_id}` | Removes the item |
| POST | `/api/v1/sales/{id}/complete` | Charges and assigns `doc_number` from `sales_doc_number_seq`; takes the list of `payments` (each supporting optional `reference_number` <= 120 chars and `note` <= 500 chars; oversized values return `400`), the optional `on_account` part, an optional tri-state `due_date`, and an optional `idempotency_key`; when upfront tenders are collected, records one operational `payments` header (`sale_payment`) and `payment_tenders` rows and returns `payment_id` and `payment_doc_number` (`null` for 100% on-account or zero-total sales); repeating the same key on this sale replays `200` with the same `doc_number`, `payment_id`, and `payment_doc_number` without writing again, a different/missing key on a closed sale or a key owned by another sale is `409`, and a blank/overlong key is `422` |
| POST | `/api/v1/sales/{id}/cancel` | Cancels the draft (without consuming a `doc_number`) |
| PUT | `/api/v1/sales/{id}/customer` | Attaches or clears the draft's customer; body `{"customer_id": "<uuid>"}` or `{"customer_id": null}` |
| PUT | `/api/v1/sales/{id}/due-date` | Sets or clears the draft's `due_date` (`{"due_date": "YYYY-MM-DD"}` or `null`) |
| GET | `/api/v1/sales` | Charged sales, newest first, paginated with `limit` (1–200, default 50) and `offset`; returns `{items, limit, offset, total}`, where each sale carries its `doc_number`, `payments`, `on_account`, `payment_id`, `payment_doc_number`, and `operator: { id, display_name } \| null` (`ActorRef`) |
| GET | `/api/v1/sales/{id}/pdf` | On-demand sale PDF in `a4` (default) or `ticket80`; see [PDF documents](pdf-documents.md#endpoint-matrix) |

`GET /api/v1/sales` answers one page of charged sales plus the total number of
charged sales, so a client can walk the history without asking for an unbounded
result. Items and `payments` for every sale on the page are read in one batched
query each: listing 50 sales is a fixed number of statements, not one per sale.
The same screen in the app pages through that envelope
(`/operations/sales?page=N`).

## PDF document

`GET /api/v1/sales/{id}/pdf` renders a completed sale as a PDF with the public
business letterhead and logo, the standard non-fiscal notice, custom
`document_footer`, emission timestamp and locale formatting. It follows the
common PDF contract in [pdf-documents.md](pdf-documents.md):

- **Formats:** `format=a4` (default) or `format=ticket80`. The POS receipt
  defaults to the 80 mm ticket and offers an A4 toggle; the sales detail views
  default to A4 and offer the ticket switch.
- **Disposition and language:** `disposition=inline|attachment` and optional
  `lang=en|es` (defaults to `app_settings.locale`). Sale numbers localize
  (`S-42` / `V-42`).
- **Draft blocked:** a draft sale answers `409 Conflict`; no PDF action is
  shown for drafts.
- **No watermark state:** `sales.status` is `draft` or `completed` only, so a
  completed sale cannot be voided or cancelled and has no watermark path.
  Corrections are separate credit notes.
- **Content:** frozen customer name and tax ID (or `Walk-in customer`),
  operator, completion timestamp, optional due date, line items with name,
  SKU, unit, quantity, unit price and subtotal, total, tenders with method,
  wallet (A4 only; the ticket prints method, amount, reference and note),
  `on_account`, and linked `payment_doc_number`.
- **Auth and privacy:** any authenticated session may read it, matching
  `GET /api/v1/sales/{id}`; the public letterhead projection never includes
  `bank_*` fields.

## How the sale is paid

Charging requires that `Σ payments + on_account == sale.total`.

- **Walk-in sale (`customer_id IS NULL`)**: `on_account` must be `0`. Checkout
  posts one balanced `journal_entry` (`entry_type = 'sale_completion'`, `sale_id = sale.id`): `Dr Wallet (cash_leg)`
  for each tender and `Cr SalesRevenue (revenue_leg)` for `sale.total`.
- **Registered customer sale (`customer_id IS NOT NULL`, Option A)**: checkout
  posts one balanced `journal_entry` (`entry_type = 'sale_completion'`, `sale_id = sale.id`):
  `Dr CustomerAR (charge = sale.total)` / `Cr SalesRevenue (revenue_leg)`, plus
  for each upfront tender `Dr Wallet (cash_leg)` / `Cr CustomerAR (payment)`
  (paired 1:1 via `counterpart_line_id`) allocated immediately to `charge`.
  - When `on_account == 0`, the sale's full total is settled inside the same
    entry, so net balance impact is `0.00` while the customer's statement keeps
    complete invoice + payment history.
  - When `on_account > 0`, `authorize_credit` checks that the customer is active
    and that `balance + on_account` fits `credit_limit` (`NULL` unlimited, `0`
    cash only; refused whole with `409` naming remaining credit). After posting,
    `apply_available_credit` allocates unapplied customer credit oldest-first
    (`seq ASC, line_no ASC`) up to `min(on_account, available_credit, sale_outstanding)`.
    `CompletedSaleResponse.credit_applied` reports how much credit applied
    automatically; `on_account - credit_applied` is the net debt added.

- **Operational payment record (`payments` + `payment_tenders`)**: whenever at
  least one upfront tender is collected (`!payments.is_empty()`), completion
  atomically inserts one `payments` header (`kind = 'sale_payment'`,
  `direction = 'inflow'`, `total = Σ payments`, `sale_id = sale.id`,
  `customer_id = sale.customer_id`, `journal_entry_id`) and one `payment_tenders`
  row per tender (`line_no = 1..=N`, linked 1:1 to each wallet `cash_leg`
  `journal_line_id`, carrying optional trimmed `reference_number` and `note`).
  Sales paid 100% on account or with zero total skip the operational payment
  header (`payment_id = null`, `payment_doc_number = null`) and do not consume
  `payments_doc_number_seq`.

Reading a sale back reports the same split: `SaleResponse.payments` lists every
checkout tender (method, wallet, amount, reference_number, note) ordered by
`payment_tenders.line_no` (falling back to ledger `cash_leg` `line_no` if a
baseline completed sale predates operational payment headers),
`SaleResponse.payment_id` and `SaleResponse.payment_doc_number` link to the
operational payment header when present, and `SaleResponse.on_account` is the
part charged to the customer's account, so for a completed sale
`Σ payments + on_account == total`. A draft sale reports no payments, `"0.00"`
on account, and `null` payment header fields.
Credit-note refunds are separate documents and never rewrite the sale's original
payments.

Wallets, payment methods, and the unified double-entry core have their own
document: `docs/payments.md`. The receivables sub-ledger, collections, credit
refunds, statements, and aging are documented in `docs/customer-accounts.md`.

## Why a charged sale cannot be corrected

`completed` is neither edited nor cancelled. Correcting a charged sale is a
**credit note**: its own document, linked to the sale, with its own stock
movements and balanced journal entry. Allowing an `UPDATE` on a closed sale
would make the stock ledger and the accounting stop matching, with no trace.

Credit notes — including auditable contra-entry reversals of mistaken credit
notes (`POST /api/v1/credit-notes/{id}/reverse`) — are implemented; see
`docs/credit-notes.md` for the rules, the routes, and the refund ledger.

## What is missing

- **Cash shift / register close**: there is no shift opening or closing, so cash
  counts are not reconciled against the wallets of `docs/payments.md`.
- **VAT**: the sale stores the total; the tax is not broken out.
- **Mandatory customer**: the customer on a sale is optional
  (`docs/customers.md`; a walk-in buyer is still a sale). Registered customers
  now have full statement visibility of both cash and credit sales under Option A
  (`docs/customer-accounts.md`).
- **Orphan drafts**: there is no cleanup of old drafts.

## Lifecycle

`sales.status` is `text DEFAULT 'draft'::text NOT NULL`, guarded by
`sales_status_valid` (`CHECK (status IN ('draft', 'completed'))`)
(`migrations/0001_init.sql`). `SaleStatus::is_editable` is `true` for `draft`
alone (`src/sales/model.rs`), and every mutation of the row and its lines
consults that predicate. Discarding a draft physically deletes the row and
cascades its `sale_items`.

```mermaid
stateDiagram-v2
    [*] --> draft: POST /api/v1/sales/draft
    draft --> completed: POST /api/v1/sales/{id}/complete
    draft --> [*]: POST /api/v1/sales/{id}/cancel (DELETE)
    completed --> [*]
```

| Transition | Trigger | Guard | Code |
|---|---|---|---|
| (none) -> `draft` | `POST /api/v1/sales/draft` | one open draft per user: partial unique index `sales_one_open_draft_per_user_idx` with `INSERT ... ON CONFLICT (created_by) WHERE status = 'draft' DO NOTHING` | `src/sales/repository.rs` `open_or_find_draft`; `migrations/0001_init.sql` |
| `draft` -> `completed` | `POST /api/v1/sales/{id}/complete` | `sales FOR UPDATE` + `SaleStatus::is_editable()`; closing `UPDATE` repeats `status = 'draft'`; stock verified under `products FOR UPDATE` unless `allow_out_of_stock_sales` is true; `Σ payments + on_account == total`; registered customers on positive-total sales acquire `ledger_account_id` advisory lock through `lock_customer`, and `on_account > 0` runs `authorize_credit` (active + `credit_limit`) | `src/sales/repository.rs` (`lock_draft`, `lock_products_and_check_stock`, `close_sale`, `complete`) |
| `draft` -> (deleted) | `POST /api/v1/sales/{id}/cancel` | `DELETE FROM sales WHERE id = $1 AND status = 'draft'` (cascades `sale_items` via `ON DELETE CASCADE`); if 0 rows affected, checks `EXISTS`: existing completed row answers `NotEditable` (`409`), missing row answers `NotFound` (`404`) | `src/sales/repository.rs` `cancel` |
| `completed` -> anything | — | refused: trigger `sales_prevent_closed_mutation` (`sales_closed_are_immutable`) raises `closed sales are immutable` on every `UPDATE` and `DELETE` of a non-draft row (firing `BEFORE DELETE` so FK cascade never touches completed `sale_items`) | `migrations/0001_init.sql` `sales_closed_are_immutable` |

**Findings.** None found.
