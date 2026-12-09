---
title: Payments, wallets and the money ledger
owner: TBD
sources:
  - src/payments/**
  - migrations/0001_init_tables.sql
verified: b60b781
status: current
---

# Payments, wallets and the money ledger

## The idea

Money has a **place**, and every movement says which place it hit.

- A **wallet** is a place money sits: the cash box, the bank account.
- A **payment method** is how a customer pays, and it points at the wallet that
  money lands in by default.
- A **wallet movement** is the fact: this amount entered or left this wallet.

`wallets` and `payment_methods` are data. `wallet_movements` is a ledger.

## Payment methods are rows; movement kinds are an enum

A new payment method — "Mercado Pago", a second bank account — is a row the
operator creates from the settings screen. Making it an enum would mean a
migration, a deploy and a release note every time the business opens an account.

A new movement **kind**, on the other hand, always arrives with code: a writer, a
validation, a screen, a report. `wallet_movement_kind` is therefore an enum, like
`movement_reason`, and adding one is one migration line shipped with that code.

The distinction is business data versus code semantics, not taste.

## The wallet is copied onto every movement

`payment_methods.wallet_id` is the **default** used when charging. It is not the
path used to read history.

If balances were computed by following `method -> wallet`, fixing a
misconfigured method ("this card actually settles into Banco B") would rebucket
every past movement and change last month's balance. The ledger records where the
money actually went, at the moment it went. Re-pointing a method changes where
**future** money lands and nothing else.

## The balance is not a column

```sql
SELECT SUM(CASE kind
    WHEN 'sale_payment'            THEN amount
    WHEN 'account_payment'         THEN amount
    WHEN 'purchase_refund'         THEN amount
    WHEN 'supplier_account_refund' THEN amount
    WHEN 'adjustment_in'           THEN amount
    ELSE -amount
END)
FROM wallet_movements WHERE wallet_id = $1;
```

Same rule the stock ledger follows. A stored balance drifts the first time a
transaction forgets to update it, and after that nobody can say which number is
true. The index `wallet_movements (wallet_id, created_at DESC, id DESC)` makes
the sum cheap; a cache is a decision for the day a measurement asks for it.

A balance **can be negative**. An expense is recorded because it happened, not
because the wallet holds enough: refusing to record reality is how the books stop
matching the drawer.

## Amounts are positive; the kind has the sign

`amount` is always positive and the kind decides the direction:

| kind | direction | who writes it |
|---|---|---|
| `sale_payment` | inflow | charging a sale, never by hand |
| `sale_refund` | outflow | issuing a credit note, never by hand |
| `account_payment` | inflow | collecting against a customer's account (`POST /customers/{id}/receipts`), never by hand |
| `account_payment_refund` | outflow | handing back a customer's credit balance (`POST /customers/{id}/credit-refunds`), never by hand |
| `purchase_payment` | outflow | completing a purchase's upfront payment leg (`POST /purchases/{id}/complete`), never by hand |
| `purchase_refund` | inflow | returning a completed purchase with `surplus_mode = "wallet_refund"` (`POST /purchases/{id}/returns`), never by hand |
| `supplier_account_payment` | outflow | paying against a supplier's account (`POST /suppliers/{id}/payments`), never by hand |
| `supplier_account_refund` | inflow | receiving refunded advance credit back from a supplier (`POST /suppliers/{id}/credit-refunds`), never by hand |
| `expense` | outflow | the operator, from the wallet |
| `adjustment_in` | inflow | the operator, correcting a mistake |
| `adjustment_out` | outflow | the operator, correcting a mistake |

`-500` meaning "money entered" is a sign bug waiting to happen.

## Account and purchase movements carry their source document

An `account_payment` is the wallet side of a collection: money a customer
handed over against what their account owes (`POST /customers/{id}/receipts`,
see `docs/customer-accounts.md`). Its counterpart `account_payment_refund` is
the outflow written when collected credit is handed back
(`POST /customers/{id}/credit-refunds`). Both movements carry the
`customer_id` and `payment_method_id` used, copy the method's default
`wallet_id` at write time (the same attribution rule as `sale_payment`), impose
no wallet-balance floor (a wallet balance may go negative), and never carry a
`sale_id`, `credit_note_id`, or `purchase_id`. The same transaction writes the
movement and its ledger entry (`receipt` or `credit_refund`), so the wallet and
the debt ledger never disagree.

A `purchase_payment` is the wallet side of a purchase's upfront cash leg
(`POST /purchases/{id}/complete`, see `docs/purchases.md`): an outflow carrying
`purchase_id` and `payment_method_id`, copying the method's default `wallet_id`
at write time, written in the same transaction as the inbound `stock_movements`
and with no wallet-balance floor.

A `supplier_account_payment` (`0027_wallet_supplier_account_payment_kind.sql`)
is the wallet outflow written when paying down a supplier's account
(`POST /suppliers/{id}/payments`, see `docs/supplier-accounts.md`), and
`supplier_account_refund` (`0028_wallet_supplier_account_refund_kind.sql`) is
the wallet inflow written when a supplier refunds unapplied advance credit
(`POST /suppliers/{id}/credit-refunds`). Both movements carry `supplier_id`
(`0029_wallet_supplier_account_links.sql`, `ON DELETE RESTRICT`, partial index
`wallet_movements_supplier_idx`) and `payment_method_id`, copy the method's
default `wallet_id` at write time, impose no wallet-balance floor, and commit
in the same transaction as their supplier ledger entry (`payment` or
`credit_refund`).

The database keeps the attribution honest: only `account_payment` and
`account_payment_refund` may carry a customer
(`wallet_movements_customer_link_only_for_account_kinds`), and either kind
without its customer or its method is refused
(`wallet_movements_account_payment_is_complete`). Likewise, only `purchase_payment` and `purchase_refund` may carry a
`purchase_id` (`wallet_movements_purchase_link_only_for_purchase_kinds`), both
require `purchase_id` and `payment_method_id`
(`wallet_movements_purchase_kind_is_complete`), and `purchase_refund` must also
name its `purchase_return_id`
(`wallet_movements_purchase_refund_names_its_return`,
`wallet_movements_purchase_return_only_for_purchase_refunds`, see
`docs/purchase-returns.md`). For supplier
accounts (`0029_wallet_supplier_account_links.sql`), only
`supplier_account_payment` and `supplier_account_refund` may carry a
`supplier_id` (`wallet_movements_supplier_link_only_for_account_kinds`), both
require `supplier_id` and `payment_method_id`
(`wallet_movements_supplier_account_is_complete`), and
`wallet_movements_at_most_one_entity_link` enforces cross-column exclusivity
across `(sale_id, purchase_id, customer_id, supplier_id)` so a movement never
attributes money to more than one domain entity at once. None of these are
manual kinds: `POST /wallets/{id}/movements` refuses all non-manual kinds
(including `supplier_account_payment` and `supplier_account_refund`) with `422`,
because writing them by hand would move wallet money without its ledger or
source document counterpart.

## The ledger is append-only

A trigger rejects `UPDATE` and `DELETE` on `wallet_movements`, exactly as
`stock_movements` does. A mistake is corrected with an adjustment movement,
which is what an accountant does anyway.

Wallets and methods are never deleted either: `ON DELETE RESTRICT` plus
deactivation keeps the history readable and the balance explainable.

## Charging a sale

`POST /sales/{id}/complete` requires a list of payments:

```json
{ "payments": [ { "payment_method_id": "…", "amount": "15000.00" } ] }
```

A list, not a single method: half cash and half card is an ordinary way to pay.

The server checks that the payments plus the optional `on_account` amount add
up to the total **it** computed, and that every method is active and points at
an active wallet. Then, in the **same transaction** as the stock deduction and
the status update, it writes one `wallet_movement` per payment; the
`on_account` part writes its charge in the customer's account ledger instead.
A sale is never charged without its money record — the till's movements plus
the charge in the customer's ledger — and a rejected completion leaves the
sale as a draft with no stock movement, no money movement and no account
entry.

## Refunding a sale

A charged sale is not reversed or edited: a return is a credit note. When a
credit note is issued against a sale, it cancels open debt on the customer's
account first (`min(note, outstanding)`), and only the remaining cash surplus
writes `sale_refund` movements — outflows, never written by hand — naming the
sale reversed, the payment method that collected the money, and the credit note
that caused it. Money leaves the tenders that actually collected for that sale
(its original `sale_payment` movements plus receipts allocated to it), split
proportionally in integer cents with largest remainders across each tender's
remaining refundable capacity. A fully unpaid credit sale therefore writes no `sale_refund`
movement at all. The note reports the refunds it produced; see
`docs/credit-notes.md` and `docs/customer-accounts.md`.

## API

| Method | Route | What it does |
|---|---|---|
| GET | `/api/v1/wallets` | Wallets with their calculated balance |
| POST | `/api/v1/wallets` | Create a wallet |
| GET | `/api/v1/wallets/{id}` | One wallet with its balance |
| PATCH | `/api/v1/wallets/{id}` | Rename or (de)activate |
| GET | `/api/v1/wallets/{id}/movements?limit=&before_id=` | Recent movements, newest first (`limit` 1..=200, default 50); each `WalletMovementResponse` carries `operator: { id, display_name } \| null` (`ActorRef`, preserved if deactivated, `null` if the user row is gone) instead of a raw `created_by` UUID |
| POST | `/api/v1/wallets/{id}/movements` | Record an expense or an adjustment |
| GET | `/api/v1/payment-methods?include_inactive=` | Methods with the wallet each one pays into, and whether that wallet is still active. Default lists only methods whose wallet is active too |
| POST | `/api/v1/payment-methods` | Create a method |
| PATCH | `/api/v1/payment-methods/{id}` | Rename, re-point or (de)activate |

`GET /wallets/{id}/movements` pages by cursor: the first page sends no
`before_id`, and every later page sends the `id` of the last movement the
previous page returned. A full page means there may be more; a short page is
the end of the walk. An unknown `before_id` — one that names no movement of
this wallet — answers an empty page rather than an error, so a caller holding
a cursor that no longer resolves stops instead of paging into a hole.
Query parameters an endpoint does not declare are rejected with `400`,
not ignored: a client still sending `offset` fails loudly instead of silently
receiving the first page again.


`include_inactive=true` is for the settings screen, which must be able to bring a
row back. The POS never asks for inactive rows.

## What is missing

- **Transfers between wallets**: moving cash to the bank. The ledger can express
  it (two movements, one per wallet) but there is no endpoint yet.
- **Fiscal numbering**: refunds are recorded, but there is no numbered fiscal
  note. See `docs/credit-notes.md`.
- **Store credit from cash returns**: customer accounts hold credit balances
  from overpayments and apply them automatically to future on-account sales
  (`docs/customer-accounts.md`), but a credit note's cash surplus above debt
  still refunds the original tenders rather than staying as store credit.
- **Cash shift / register close**: there is no opening count, closing count or
  expected-vs-counted reconciliation per shift.
- **Multi-currency**: one implicit currency, no exchange rates.
- **Statements**: movements are listed, not exported.
