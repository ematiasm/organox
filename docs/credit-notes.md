---
title: Credit notes
owner: TBD
sources:
  - src/credit_notes/**
  - src/ledger/**
  - src/customer_accounts/**
  - src/payments/**
  - src/debit_notes/**
  - migrations/0001_init.sql
  - migrations/0010_debit_notes_enum.sql
  - migrations/0011_debit_notes.sql
  - migrations/0012_credit_note_line_reconciliation.sql
  - migrations/0016_stock_adjustments.sql
  - migrations/0017_stock_movements_require_source.sql
verified: 13ca126
status: current
---

# Credit notes

## The central decision: the note is a document, the sale is a fact

A completed sale is never edited, cancelled or re-opened. A return is recorded
as a **credit note**: its own document, linked to the sale, with its own lines,
reason, stock movements, and one balanced double-entry journal entry.

Why:

1. **One sale can be returned several times.** Each note credits a subset of
   the charged lines, with a quantity per line. Several notes may be issued
   against the same sale; summing what each note credited can never exceed the
   quantity sold per product. A second return is another document, not a rewrite
   of the first one. The same ceiling applies to money: the totals of all active
   notes can never add up to more than the sale's effective charged total
   (`sales.total + Σ active debit notes.total`, floored at zero), however many
   notes the return is split into; per-line credits are also capped by the line's
   effective total after active debit-note deltas. Per-note cent rounding must
   not turn a charged 66.66 into 70.00 of refunds; a note that would cross that
   line is rejected with a 409 that names the money allowance left, and the note
   is refused whole — never clamped into a smaller one.
2. **Returned goods always go back to stock.** Every credited line writes a new
   `stock_movements` row with reason `return` and `credit_note_id = note.id`, in
   the same transaction as the note. `stock_movements` stays append-only: stock
   is still the signed sum of its ledger, not a column to adjust. Its `unit_cost`
   copies the original sale movement's `unit_cost` (falling back to
   `products.cost` for a legacy sale movement with `NULL`); the sale itself
   snapshots `products.cost`, not the retail `unit_price`. Reversing the note
   carries that return movement's `unit_cost` into `credit_note_reversal`.
3. **Debt is cancelled before any paid surplus is settled (unified double-entry).**
   - **Registered customer sale (Option A)**: the note posts one balanced
     `journal_entry` (`entry_type = 'credit_note'`, `credit_note_id = note.id`) with `Dr SalesRevenue (N)`
     and `Cr CustomerAR (return_credit = N)`, then allocates
     `cancel = min(N, sale_outstanding)` from `return_credit` oldest-first across
     the sale's open `charge` lines — the original `sale_completion` charge and
     every active linked `debit_note` charge, in
     `(journal_entries.seq ASC, journal_lines.line_no ASC)` order — and settles
     `surplus = N - cancel` according to `surplus_mode`:
     - **`wallet_refund`** (default): splits `surplus` in integer cents across
       the tenders `(wallet_id, payment_method_id)` that actually collected cash
       for that sale (upfront checkout payments plus allocated drawer receipts
       allocated to the sale's original charge or any active linked debit-note
       charge, via `allocated_tenders_for_sale`; never prior credit-note
       surplus), each capped at its remaining refundable capacity
       (`collected - prior_refunded`), with rounding leftovers going to
       the largest fractional remainders. For each positive tender share, posts
       `Dr CustomerAR (return_refund)` / `Cr Wallet (cash_leg)` (paired 1:1 via
       `counterpart_line_id`) and allocates `return_credit -> return_refund`
       inside the same entry. That keeps the customer's balance net-zero on the
       refunded portion while leaving full statement traceability (`credit_note`
       + `return_refund`). When at least one cash refund tender is posted, the
       same transaction inserts one `payments` header
       (`kind = 'credit_note_refund'`, `direction = 'outflow'`,
       `credit_note_id = note.id`) and `payment_tenders` 1:1 with each
       `cash_leg` `journal_line_id`. If remaining wallet capacity is smaller
       than `surplus` (for instance, because the sale was settled via prior
       customer credit), the note is refused whole with `409 Conflict` naming
       the available wallet capacity so the operator can choose
       `customer_credit` instead.
     - **`customer_credit`**: allocates `surplus` from `return_credit`
       oldest-first against other open sales of that customer and leaves only
       the remainder as `available_credit`. Inactive customers are not blocked
       so credit-paid sales remain returnable and refundable via
       `POST /api/v1/customers/{id}/credit-refunds`. No `payments` row is
       created for `customer_credit`, debt-only, or zero-total credit notes.
   - **Walk-in sale (no customer)**: `customer_credit` is refused with `422`.
     `wallet_refund` posts `Dr SalesRevenue (N)` / `Cr Wallet (cash_leg)` directly
     across the original tenders within their remaining refundable capacities,
     and records one `payments` header (`credit_note_refund`/`outflow`,
     `customer_id = NULL`) plus `payment_tenders` 1:1 with the `cash_leg` lines.
4. **The total is the server's number.** On a sale without active debit notes,
   the note uses the `unit_price` frozen on each `sale_items` line verbatim and
   computes the subtotals and total from it. On a revalued sale (one with active
   debit notes), each line is valued at its effective adjusted price for the
   requested remaining quantity, with `credit_note_items.line_total` storing the
   exact remaining line value for a final return when cent rounding cannot
   represent it as `quantity * unit_price`; the note computes the subtotals and
   total from that effective valuation and stores them. The client sends only an
   optional reason, `{product_id, quantity}` lines, and the optional
   `surplus_mode` and `idempotency_key`: no price, no total, no way to decide
   what the customer is owed.
5. **Only a `completed` sale can be credited.** A draft sale is a `409` whose
   detail says the sale is not completed; an unknown or discarded draft sale is
   `404`. An empty line list, a product that is not on the sale, a
   non-positive quantity or a reason longer than 200 characters is `422`; a
   quantity above what is still returnable is a `409` whose detail names what is
   left, and so is a note whose refunds would cross the sale's effective
   charged total (`sales.total + Σ active debit notes.total`), naming the money
   allowance left.
   Errors are RFC 7807 documents: a client matches the status and shows the
   `detail`, never a machine code. A rejected note writes nothing: no note, no
   stock movement, no ledger entry. The create transaction locks the sale row
   (`FOR NO KEY UPDATE`), locks the affected products `FOR SHARE` in
   `product_id ASC` order (matching the `product_quantities_are_valid` trigger
   up front so concurrent returns, sales, and reversals follow the global
   `document -> products -> party ledger account` hierarchy without AB-BA
   deadlocks), and, for a positive-total note on a registered customer's sale,
   takes the customer's `ledger_account_id` advisory lock through
   `src/customer_accounts/repository/writes.rs::lock_customer`. Under those
   locks it re-checks what is left to return and the total already refunded,
   and commits once.

The sale's own total, lines and status stay untouched throughout. The note is
the evidence of what came back and where the money went.

## Historical snapshots

Issued credit-note lines never read the live catalog for display. When a note
is created, each `credit_note_items` row copies the parent completed sale
line's frozen snapshot: `product_name`, optional `sku` (`NULL` preserved), and
`unit_code`, alongside the frozen `unit_price` (or the effective adjusted unit
price on a revalued sale, with optional `line_total`). `item_rows` reads those
stored columns directly, so renaming a product, changing its SKU, or changing
its unit later never rewrites a historical note.

The return screen has the same discipline: `creditable_lines` reads
`product_name`, `sku`, and `unit_code` from the completed parent `sale_items`
row. It still joins `products`/`product_units` only for the live
`allows_fractional` flag that validates fractional-quantity returns. The
credit-note summary header exposes `customer_tax_id` read directly from the
frozen `sales.customer_tax_id` (never `COALESCE` with the live customer row), so
a `NULL` tax ID at sale completion stays `null` even if a tax ID is added later.

The database pins the snapshot text with
`credit_note_items_product_name_not_blank`, `credit_note_items_sku_not_blank`,
and `credit_note_items_unit_code_not_blank`.

## Database line-item integrity

`credit_note_items` carries `sale_id` and `sale_item_id` alongside
`credit_note_id` and `product_id` (`migrations/0001_init.sql:530-540`) so the
schema itself binds every credited line to the sale line it reverses:

- `UNIQUE (credit_note_id, sale_item_id)`
  (`credit_note_items_unique_sale_item`, `migrations/0001_init.sql:1045`): one
  note names each sale line at most once.
- Composite foreign key `(credit_note_id, sale_id) REFERENCES
  credit_notes(id, sale_id)` (`credit_note_items_credit_note_sale_fkey`,
  `migrations/0001_init.sql:1245`), backed by `UNIQUE (id, sale_id)` on
  `credit_notes` (`:1061`), keeps the credited line on the note's own sale.
- Composite foreign key `(sale_id, sale_item_id, product_id) REFERENCES
  sale_items(sale_id, id, product_id)` (`credit_note_items_sale_item_fkey`,
  `migrations/0001_init.sql:1253`), backed by `UNIQUE (sale_id, id,
  product_id)` on `sale_items` (`:1189`), rejects any line whose sale, sale
  item and product disagree.
- The lookup index `credit_note_items_sale_item_idx`
  (`migrations/0001_init.sql:1505`) backs the per-line quantity sum and the
  composite foreign-key lookup.
- Deferred constraint trigger `credit_note_items_fit_sale_line_check`
  (`migrations/0001_init.sql:2724-2727`, redefined by
  `migrations/0011_debit_notes.sql` and
  `migrations/0012_credit_note_line_reconciliation.sql`) runs at commit, caps
  `SUM(credit_note_items.quantity)` per `sale_item_id` at
  `sale_items.quantity` across every active note of the sale, and enforces the
  effective-price ceiling described below.

Both composite foreign keys use `ON DELETE RESTRICT`. The service already
enforces these rules and answers `409`/`422`; the schema is the backstop. The
active-note money ceiling is `credit_notes_total_ceiling_check`
(`migrations/0001_init.sql:2714-2717`, function `credit_notes_fit_sale_total()`
redefined by `migrations/0011_debit_notes.sql`).

## Revalued sales: effective prices and debit notes

A sale with one or more active (non-reversed) debit notes is valued at its
effective adjusted price. Reversed debit notes are ignored, so a sale with no
active debit note keeps the exact original `sale_items.unit_price` behavior.

### Effective price calculation

For a sale line, let `active_item_deltas` be the sum of
`debit_note_items.delta_amount` from active debit notes of that sale, and
`line_effective_total = max(round(sale_items.unit_price * sale_items.quantity) + active_item_deltas, 0)`.
Already-credited amounts on the line use the stored `credit_note_items.line_total`
when present, otherwise `round(quantity * unit_price)`. For a remaining quantity
`q = sale_items.quantity - credited_quantity` and
`remaining_value = max(line_effective_total - credited_amount, 0)`, the
service computes:

- `exact = remaining_value / q`;
- the database window `[floor_cents(exact), ceil_cents(exact)]`;
- `effective_unit_price_for(q)` prefers `round_money(exact)` clamped to that
  window, and falls back to `floor_cents(remaining_value / q)` clamped to the
  same window when `round_money(q * candidate)` would exceed `remaining_value`;
  this never overshoots the line total.
- `effective_line_pricing_for(q)` returns an explicit `line_total` when the line
  is revalued (an active delta or a prior credit used a price other than the
  raw sale `unit_price`) and `q` equals the whole remaining quantity and
  `round_money(q * unit_price) != remaining_value`. The explicit value is
  `remaining_value`, so a final return settles the odd-cent residue exactly
  (for example, a 100-unit line whose effective total is 1000.50 and whose
  rounded price would yield 1000.00 credits the exact 1000.50 rather than
  drifting by a cent). Otherwise `line_total` is
  `NULL` and `subtotal = round(quantity * unit_price)`.

`credit_note_items.line_total` is nullable `numeric(12,2)` (`>= 0`) added by
`migrations/0012_credit_note_line_reconciliation.sql`. It is allowed only after
a debit-note revaluation; on an unrevalued line the trigger rejects a non-null
value and requires `unit_price = sale_items.unit_price`.

### Database ceilings and guards

- **Sale total (`credit_notes_fit_sale_total`)**: requires a completed sale and
  caps active credit-note totals at
  `GREATEST(sales.total + Σ active debit_notes.total, 0)`. Active means the
  document's journal entry has no reversal entry.
- **Line (`credit_note_items_fit_sale_line`)**: always enforces
  `Σ active credited quantity <= sale_items.quantity`. When
  `active_item_deltas = 0` and no prior active credit on the line used a
  revalued price, it requires `unit_price = sale_items.unit_price` and
  `line_total IS NULL`. Revalued lines require `unit_price` inside the
  `[floor_cents, ceil_cents]` window above, allow `line_total` only when the
  requested quantity is the whole remaining quantity and equals
  `remaining_value`, and cap
  `prior_credited_amount + COALESCE(line_total, round(quantity * unit_price)) <= line_effective_total`.
  Reversed notes and reversed debit notes are excluded, matching the service
  predicate (`active_item_deltas == 0 && !has_revalued_prior_credits`).
- **Debit-note reversal (`debit_note_reversal_fits_credit_notes`)**: deferred
  trigger on `journal_entries`; when a reversal entry reverses a `debit_note`
  journal entry, it rejects the reversal if active credit-note totals would
  exceed the restored `sales.total + remaining active debit notes.total`, or if
  any affected sale line's active credited amount would exceed its restored
  effective cap. SQLSTATE `23514` surfaces as `409 Conflict` on
  `POST /api/v1/customers/{id}/debit-notes/{debit_note_id}/reverse`.

### Multi-charge debt cancellation and refund capacity

Debt cancellation and wallet refund capacity span every active charge of the
sale, not just the original sale charge:

- `open_charge_lines_for_sale` returns open `charge` lines for the original
  `sale_completion` entry and active `debit_note` entries, ordered by
  `(journal_entries.seq ASC, journal_lines.line_no ASC)`. The credit note's
  `return_credit` cancels `min(note_total, open_outstanding)` across those
  charges in that order before any surplus is refunded or converted to
  customer credit.
- `debt_cancelled` / `credit_granted` read `ledger_allocations` and count a
  target `charge` when `COALESCE(target_debit_note.sale_id, target_entry.sale_id)`
  equals the credited sale, so allocations to both the original charge and
  active debit-note charges are reported.
- `allocated_tenders_for_sale` computes refundable capacity per
  `(wallet_id, payment_method_id)` as active `payment` allocations targeting any
  active charge of the sale (original `sale_completion` charge or active
  `debit_note` charge; upfront or drawer receipts), minus active `credit_note`
  `cash_leg` refunds already issued for that sale, in
  `(first journal entry seq, first line_no, wallet_id, payment_method_id)`
  order. Only positive remaining capacity is returned. Walk-in sales keep
  `walkin_tenders_for_sale` on their `sale_completion` cash legs.
- Reversing a credit note that cancelled debt across charges restores both the
  original sale charge and the debit-note charges; reversing the debit note is
  still blocked while active effective-price credit notes would not fit under
  the restored cap.

## Contra-entry reversals (`POST /api/v1/credit-notes/{id}/reverse`)

An issued credit note is append-only and never deleted or edited. When a credit
note was issued in error, either an `owner` or a `manager` (`AuthUser`) can
reverse it via `POST /api/v1/credit-notes/{id}/reverse` with
`{ reason, idempotency_key? }`:

- **Validation (`422`)**: `reason` is required, trimmed, and bounded to `1..=500`
  characters (`crate::ledger::normalize_reversal_reason`). Optional
  `idempotency_key` is trimmed and bounded to `1..=100` characters.
- **Zero-total policy (`409`)**: a zero-total credit note posts no
  `journal_entries` row and therefore has no ledger entry to reverse; requests
  targeting it return `409 Conflict` (`zero-total credit notes have no ledger
  entry to reverse`).
- **Global lock order (`SET LOCAL lock_timeout = '5s'`, SQLSTATE `55P03` -> `409`)**:
  1. Parent `sales` row `FOR NO KEY UPDATE`.
  2. Affected `products` rows `FOR NO KEY UPDATE` in deterministic
     `product_id ASC` order (from the credit note's `stock_movements` where
     `reason = 'return'`; serializes stock outflows while remaining compatible
     with PostgreSQL `FOR KEY SHARE` FK checks from concurrent
     `credit_notes::create`).
  3. Customer AR `ledger_account_id` advisory lock (`ledger::lock_account`) when
     the parent sale belongs to a registered customer.
  4. Target `journal_entries` row `FOR UPDATE` inside `ledger::post_reversal`.
- **Scoped idempotency (`200` / `409`)**: checked before `already_reversed`,
  downstream refund, and stock availability guards using
  `(idempotency_scope = cn_entry_id, entry_type = 'reversal', idempotency_key)`
  and a canonical SHA-256 hash of `(cn_entry_id, reason)`. Repeating the exact
  same key and reason returns `200 OK` with the reversed `CreditNoteResponse`
  even if stock has since dropped to zero. Reusing a key with a different reason
  returns `409 Conflict`. Reversing an already-reversed credit note without a
  matching idempotency key returns `409 Conflict`.
- **Safety guards (`409`)**:
  - **Downstream credit refund guard**: if unapplied customer credit granted by
    this credit note was refunded via `POST /api/v1/customers/{id}/credit-refunds`
    and that `credit_refund` entry is still active, reversal is rejected until
    the credit refund is reversed first (`POST /api/v1/payments/{id}/reverse`).
  - **Stock availability guard**: reversing a credit note subtracts the returned
    units back out of inventory (`MovementReason::CreditNoteReversal`, sign `-1`).
    Quantities are aggregated per `product_id`; if any affected product has
    `available < required`, the request is rejected with `409 Conflict`
    (`InsufficientStock`) and mutates neither stock nor the ledger.
- **Atomic writes**: inside the same transaction, `ledger::post_reversal` posts
  one 1:1 mirrored `entry_type = 'reversal'` journal entry (`reverses_entry_id =
  cn_entry_id`, `note = reason`), reversing sales revenue, customer AR, and any
  `credit_note_refund` wallet `cash_leg` lines (visible as `reversal_in` on
  `GET /api/v1/wallets/{id}/movements`), and inserts one `stock_movements` row
  with `reason = 'credit_note_reversal'`, `credit_note_id = cn.id`,
  `unit_cost` copied from the original `return` movement, and `note = reason`
  mirroring every original `return` movement.
- **Freed return ceilings**: both read projections (`for_sale`,
  `creditable_lines`, `remaining_tenders`) and write-side ceilings
  (`refunded_so_far`, `creditable_lines`, `remaining_tenders`, and the DB
  triggers `credit_notes_fit_sale_total` / `credit_note_items_fit_sale_line`)
  exclude reversed credit notes, so freed quantities, amounts, and wallet tender
  refund capacities can be re-credited on a new credit note. Active debit notes
  raise the effective ceilings, and reversing a debit note is refused while
  active effective-price credit notes would exceed the restored ceiling
  (`debit_note_reversal_fits_credit_notes`).

## API

| Method | Route | What it does |
|---|---|---|
| POST | `/api/v1/sales/{id}/credit-notes` | Creates the note from `{reason?, items: [{product_id, quantity}], surplus_mode?, idempotency_key?}` (`reason` may be omitted, `null` or blank); `201` → `CreditNoteResponse`, or `200` with the same document when the key was already used |
| GET | `/api/v1/sales/{id}/credit-notes` | `200` → `SaleCreditNotesResponse`: sale status/customer, totals, `sale_outstanding`, `wallet_refundable_capacity`, returnable lines, and every note already issued in a `REPEATABLE READ, READ ONLY` snapshot |
| POST | `/api/v1/credit-notes/{id}/reverse` | Reverses a credit note via a contra journal entry and `credit_note_reversal` stock movements from `{reason, idempotency_key?}`; `200` → `CreditNoteResponse` (reversed or idempotent replay), `404` missing, `409` zero-total / already reversed / idempotency conflict / active downstream credit refund / insufficient stock / busy lock, `422` invalid reason or key |

All routes require a session (`owner` or `manager`). Decimals are strings in
both directions; money has exactly two decimals and quantities drop trailing
zeros.

`idempotency_key` is optional. The server trims it; a blank key or one longer
than 100 characters is `422`. A key is unique per sale: resending a create with
the same key returns the first note with `200` and writes nothing new — no
second document, no second stock movement, no second refund. A fresh key (or no
key) produces a new note with `201`. Retrying with the same key is safe even if
the first response was lost or the two requests arrive at the same time.

`CreditNoteResponse` fields:

- `id`, `doc_number` (sequential positive integer assigned from
  `credit_notes_doc_number_seq` on insert; preserved on idempotent replays
  without consuming sequence values), `sale_id`, `surplus_mode`, `reason`
  (`null` when the operator gave none), `total`, `debt_cancelled`,
  `credit_granted`, `payment_id` (`payments.id` when wallet refunds were posted;
  `null` for debt-only, `customer_credit`, zero-total, or legacy notes),
  `payment_doc_number` (`payments.doc_number` when an operational payment was
  recorded, preserved on idempotent replays without consuming
  `payments_doc_number_seq`; `null` otherwise), `is_reversed` (boolean),
  `reversal_entry_id` (`journal_entries.id` of the contra-entry reversal, or
  `null` when active), `reversed_at` (reversal timestamp, or `null` when
  active), `reversal_reason` (reversal note, or `null` when active or omitted),
  `operator` (`{ id, display_name } | null` — `ActorRef` of the issuing user,
  populated on both fresh `201` responses and `GET`/`200` replays, preserved
  even if the user is later deactivated), `created_at`.
- `items[]`: `product_id`, `product_name`, `product_sku` (`null` when the sale
  line had no SKU), `unit_code`, `quantity`, `unit_price`, `subtotal`.
- `refunds[]`: `wallet_id`, `wallet_name`, `payment_method_id`,
  `payment_method_name`, `amount`.

`SaleCreditNotesResponse` fields:

- `sale_id`, `sale_doc_number` (`sales.doc_number`, `null` while draft),
  `sale_status`, `customer_id`, `customer_name`, `customer_tax_id`
  (frozen on the parent completed sale; `null` for anonymous sales or
  customers without a tax ID at completion), `sale_total` (effective charged
  total: `max(sales.total + Σ active debit notes.total, 0)`), `refunded_total`
  (active notes' totals, never more than `sale_total`), `refundable_total`
  (`max(sale_total − refunded_total, 0)`: the money allowance create still
  enforces, so a client sees the same limit the 409 raises), `sale_outstanding`
  (across the sale's original charge and active debit-note charges),
  `wallet_refundable_capacity`.
- `items[]`: `product_id`, `product_name`, `product_sku`, `unit_code`,
  `quantity`, `unit_price`, `credited_quantity`, `returnable_quantity`.
- `credit_notes[]`: `CreditNoteResponse`.

Quantities and money are two budgets, and a fractional sale can exhaust them
together before either is fully spent: 0.002 units still returnable against
0.04 of allowance, when the smallest note the price allows is worth 0.07. The
cap refuses rather than clamps — a note's total is always the sum of its
lines — so `refundable_total` is the honest number a client should show.
Once the allowance reaches zero, further notes are refused even if units
remain. The residue such a sale is left with — a money allowance smaller
than the smallest note the prices allow — is permanent: nothing in the
credit-note flow can refund it, so it stays on the sale until an operator
writes it off by hand. A close-out flow that resolves the residue is
explicitly future work.

## UI

- Credit-note views (`/operations/sales/{id}/credit-note`, the customer account
  dialog, and account statements) show `is_reversed` / `reversal_reason`
  metadata and, for active notes, a **Reverse** action with a mandatory reason
  input that calls `POST /api/v1/credit-notes/{id}/reverse` and refreshes the
  views. Reversed notes render a `Reversed` badge and hide the action.

## What is missing

- **Fiscal numbering**: a note carries an internal sequential `doc_number`, not
  a tax-authority-issued fiscal document number.
- **VAT breakdown**: totals are stored without a tax breakdown.
