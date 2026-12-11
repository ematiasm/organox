---
title: Credit notes
owner: TBD
sources:
  - src/credit_notes/**
  - src/customer_accounts/**
  - src/payments/**
  - migrations/0001_init_tables.sql
verified: b60b781
status: current
---

# Credit notes

## The central decision: the note is a document, the sale is a fact

A completed sale is never edited, cancelled or re-opened. A return is recorded
as a **credit note**: its own document, linked to the sale, with its own lines,
reason, stock movements and wallet movements.

Why:

1. **One sale can be returned several times.** Each note credits a subset of
   the charged lines, with a quantity per line. Several notes may be issued
   against the same sale; summing what each note credited can never exceed the
   quantity sold per product. A second return is another document, not a rewrite
   of the first one. The same ceiling applies to money: the refunds of all notes
   can never add up to more than the sale charged, however many notes the return
   is split into. Per-note cent rounding must not turn a charged 66.66 into 70.00
   of refunds; a note that would cross that line is rejected with a 409 that
   names the money allowance left, and the note is refused whole — never
   clamped into a smaller one.
2. **Returned goods always go back to stock.** Every credited line writes a new
   `stock_movements` row with reason `return`, in the same transaction as the
   note. `stock_movements` stays append-only: stock is still the signed sum of
   its ledger, not a column to adjust.
3. **Debt is cancelled before any paid surplus is settled.** The note first
   cancels what the sale still owes on the customer's account — `min(note,
   outstanding)` written as one `credit_note` entry, nothing when the sale
   owes nothing — and handles the remaining paid surplus according to
   `surplus_mode`:
   - **`wallet_refund`** (default): refunds the surplus through the tenders that
     actually collected money for that sale (`sale_payment` movements plus
     allocated `receipt` entries, never `credit_note_credit`), grouped by
     `(wallet, payment_method)` and each capped at its remaining refundable
     capacity (`collected - prior_refunded`). The split is computed in integer
     cents in proportion to each tender's remaining capacity, with the rounding
     leftovers going to the largest fractional remainders. Zero shares are never
     written; if remaining wallet capacity is smaller than the surplus (for
     instance, because the sale was settled via prior customer credit), the
     note is refused whole with `409 Conflict` naming the available wallet
     capacity so the operator can choose `customer_credit` instead.
   - **`customer_credit`**: requires a customer on the sale (`422` for walk-in
     sales) and writes one negative `credit_note_credit` entry on
     `customer_account_entries` (`sale_id = NULL`, `credit_note_id = note.id`),
     immediately auto-allocating oldest-first against other open sales of that
     customer and leaving only the remainder as `available_credit`. Inactive
     customers are not blocked so credit-paid sales remain returnable and
     refundable via `POST /api/v1/customers/{id}/credit-refunds`.
4. **The total is the server's number.** The note copies the `unit_price`
   frozen on each `sale_items` line, computes the subtotals and the total, and
   stores it. The client sends only an optional reason, `{product_id, quantity}` lines,
   and the optional `surplus_mode` and `idempotency_key`: no price, no total,
   no way to decide what the customer is owed.
5. **Only a `completed` sale can be credited.** A draft or a cancelled sale is
   a `409` whose detail says the sale is not completed; an unknown sale is
   `404`. An empty line list, a product that is not on the sale, a
   non-positive quantity or an over-long reason is `422`; a quantity
   above what is still returnable is a `409` whose detail names what is left,
   and so is a note whose refunds would cross the sale total, naming the money
   allowance left.
   Errors are RFC 7807 documents: a client matches the status and shows the
   `detail`, never a machine code. A rejected note writes nothing: no note, no
   stock movement, no wallet movement. The create transaction locks the sale,
   re-checks what is left to return and the total already refunded, and commits
   once.

The sale's own total, lines and status stay untouched throughout. The note is
the evidence of what came back and where the money went.

## API

| Method | Route | What it does |
|---|---|---|
| POST | `/api/v1/sales/{id}/credit-notes` | Creates the note from `{reason?, items: [{product_id, quantity}], surplus_mode?, idempotency_key?}` (`reason` may be omitted, `null` or blank); `201` → `CreditNoteResponse`, or `200` with the same document when the key was already used |
| GET | `/api/v1/sales/{id}/credit-notes` | `200` → `SaleCreditNotesResponse`: sale status/customer, totals, `sale_outstanding`, `wallet_refundable_capacity`, returnable lines, and every note already issued in a `REPEATABLE READ, READ ONLY` snapshot |

Both routes require a session. Decimals are strings in both directions; money
has exactly two decimals and quantities drop trailing zeros.

`idempotency_key` is optional. The server trims it; a blank key or one longer
than 100 characters is `422`. A key is unique per sale: resending a create with
the same key returns the first note with `200` and writes nothing new — no
second document, no second stock movement, no second refund. A fresh key (or no
key) produces a new note with `201`. Retrying with the same key is safe even if
the first response was lost or the two requests arrive at the same time.

`CreditNoteResponse` fields:

- `id`, `sale_id`, `surplus_mode`, `reason` (`null` when the operator gave none), `total`, `debt_cancelled`,
  `credit_granted`, `operator` (`{ id, display_name } | null` — `ActorRef` of
  the issuing user, populated on both fresh `201` responses and `GET`/`200`
  replays, preserved even if the user is later deactivated), `created_at`.
- `items[]`: `product_id`, `product_name`, `quantity`, `unit_price`, `subtotal`.
- `refunds[]`: `wallet_id`, `wallet_name`, `payment_method_id`,
  `payment_method_name`, `amount`.

`SaleCreditNotesResponse` fields:

- `sale_id`, `sale_status`, `customer_id`, `customer_name`, `sale_total`,
  `refunded_total` (the notes' totals, never more than `sale_total`),
  `refundable_total` (`max(sale_total − refunded_total, 0)`: the money
  allowance create still enforces, so a client sees the same limit the 409
  raises), `sale_outstanding`, `wallet_refundable_capacity`.
- `items[]`: `product_id`, `product_name`, `quantity`, `unit_price`,
  `credited_quantity`, `returnable_quantity`.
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

## What is missing

- **Fiscal numbering**: a note has an internal id, not a numbered fiscal
  document.
- **Customer on the note**: the sale may name a customer (`docs/customers.md`),
  and any debt cancelled or credit granted by a note appears as a `credit_note`
  or `credit_note_credit` entry on that customer's account statement
  (`docs/customer-accounts.md`), but the note document itself carries no
  separate customer column and there is no per-customer list of cash-only
  returns.
- **VAT breakdown**: totals are stored without a tax breakdown.
