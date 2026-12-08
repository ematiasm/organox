---
title: Customer accounts (credit sales)
owner: TBD
sources:
  - src/customer_accounts/**
  - src/accounts/**
  - migrations/0001_init_tables.sql
verified: 6acaa1d
status: current
---

# Customer accounts (credit sales)

How organox tracks what a customer owes, collects against it, applies credit
balances, handles returns on credit sales, and reports receivables.

Related docs: `docs/sales.md` (checkout), `docs/payments.md` (wallets and
money movements), `docs/credit-notes.md` (returns), `docs/customers.md` (the
customer registry and `credit_limit`), `docs/supplier-accounts.md` (the
payables mirror for suppliers).

## The central decision: debt is its own append-only ledger

`customer_account_entries` measures **debt**; `wallet_movements` keeps
measuring **real money**. A wallet movement is written only when cash or bank
money actually enters or leaves a wallet — never when a sale goes on account.

Columns on `customer_account_entries` (`0015_customer_accounts.sql`,
extended by `0041`/`0042`): `id`, `customer_id` (`ON DELETE RESTRICT`), `kind`
(`customer_account_entry_kind`), `amount numeric(14,2)`, `sale_id`,
`credit_note_id`, `wallet_movement_id`, `idempotency_key`,
`idempotency_hash`, `note`, `created_by`, `created_at`. `created_by` carries no
foreign key to `users` for the same reason `wallet_movements.created_by` has
none: deleting a user account must never be able to rewrite or orphan ledger
history.

Unlike `wallet_movements` (where amounts are positive and the kind carries the
sign), `amount` here is **signed**, and the sign is its effect on the balance:

| kind | sign | meaning | required link | forbidden links |
|---|---|---|---|---|
| `sale_charge` | `+` | a sale left part of its total on account | `sale_id` (unique per sale) | `credit_note_id`, `wallet_movement_id` |
| `credit_refund` | `+` | collected credit handed back to the customer | `wallet_movement_id` (unique per movement) | `sale_id`, `credit_note_id` |
| `receipt` | `−` | money collected against the account | `wallet_movement_id` (unique per movement) | `sale_id`, `credit_note_id` |
| `credit_note` | `−` | a credit note cancelled part of a sale's debt | `sale_id` + `credit_note_id` (unique per note for `credit_note`) | `wallet_movement_id` |
| `credit_note_credit` | `−` | paid surplus of a credit note kept as advance customer credit | `credit_note_id` (unique per note for `credit_note_credit`) | `sale_id`, `wallet_movement_id` |

Note that `receipt` and `credit_refund` store their operator `note` on both
the ledger entry and the linked `wallet_movements` row; the collection log
displays the linked movement's `note` (`wm.note`), so the two copies stay the
text the operator typed.

A trigger refuses `UPDATE` and `DELETE` on `customer_account_entries`, matching
`wallet_movements` and `stock_movements`. Neither `customers` nor `sales`
stores a balance or paid flag: every balance and sale outstanding is derived
from the ledger.

## Two derived quantities and one invariant

Let `C` = sum of `sale_charge`, `N` = sum of `|credit_note|`, `R` = sum of
`|receipt| + |credit_note_credit|`, `F` = sum of `credit_refund`, and `A` = sum
of allocations in `customer_account_allocations`.

- **Balance**: `COALESCE(SUM(amount), 0)::numeric(14,2)`. Positive means the
  customer owes money; negative means the customer holds credit in their
  favour.
- **Available credit**: `R − A − F`, never negative. Money actually collected
  that has neither been allocated to a sale nor refunded back.
- **Outstanding of a sale**: `charge(sale) − allocations(sale) − cancel(sale)`,
  never negative.

Because receipts automatically settle open sales oldest-first before leaving
any surplus, and new on-account sales automatically consume available credit
oldest-first inside the same transaction, debt and credit never coexist. Every
write preserves:

```text
balance == outstanding_total - available_credit
available_credit >= 0
(outstanding_total == 0) || (available_credit == 0)
```

## Allocations are per sale with oldest-first fallback

`customer_account_allocations(id, entry_id, sale_id, amount, created_at)` links
a `receipt` or `credit_note_credit` entry to the completed sales of the same
customer that it pays (`UNIQUE (entry_id, sale_id)`, `amount > 0`). Explicit allocations are validated
and applied first; any remaining receipt amount is automatically allocated
oldest-first (`completed_at ASC, id ASC`) across open sales in the same locked
transaction. Only the surplus left after settling every open sale becomes
`available_credit`.

Enforced inside the write transaction and backed by the database (the
`customer_account_allocations_are_receipts` owner-kind check, redefined in
`0042`, plus the deferred constraint triggers
`customer_account_allocations_fit_receipt` and
`customer_account_allocations_fit_the_sale`):

- only a `receipt` or `credit_note_credit` entry may own allocations, and only
  against a completed sale of the same customer;
- `Σ allocations(entry) <= |entry.amount|`;
- `Σ allocations(sale) <= outstanding(sale)`;
- `Σ allocations + F <= R` per customer (`U >= 0`).

Any portion of a receipt that is not allocated stays as unapplied credit `U` —
never a second entry and never a second table. On `POST /customers/{id}/receipts`,
the operator's explicit allocations are validated and applied first, and any
remainder is then allocated automatically oldest-first across the customer's
open sales in the same locked transaction; only the surplus left after that
pass becomes available credit. The customer account UI offers an oldest-first
prefill purely as operator convenience; the server still validates whatever
allocations are submitted.

## One lock order, bounded wait

Every balance-changing transaction takes
`pg_advisory_xact_lock(hashtextextended(customer_id::text, 0))` as its
**first** lock, waiting under a local `lock_timeout` of 5 seconds. If another
writer holds the account longer than that, Postgres raises `55P03` and the API
answers `409` ("customer account is busy") so the operator retries instead of
queueing indefinitely. The bound covers only that wait: once the lock is held,
`RESET lock_timeout` puts the parameter back on the default the session
started with — the server, database, or role configuration, which is `0`
(unbounded) in this deployment because nothing sets it — so a deployment
that does configure a default keeps it for the row locks the rest of the
transaction takes.

Operations that also mutate or check the `customers` row (`authorize_credit`
during an on-account checkout, `POST /customers/{id}/deactivate`, and
`PATCH /customers/{id}` with `is_active: false`) take the customer advisory
lock **first** and lock the customer row `FOR UPDATE` **second**. One lock
order prevents deadlocks, stops concurrent collections from over-allocating,
stops concurrent checkouts from breaching a credit limit, and prevents a
deactivation from racing an on-account sale.

## Checkout on account, credit limit and automatic credit

`POST /api/v1/sales/{id}/complete` accepts an optional `on_account` amount
(default `0`, `>= 0`, at most two decimals). The completion invariant is:

```text
Σ wallet payments + on_account == sale.total
```

- `on_account == 0` follows the cash-sale path unchanged (a zero-total sale
  still requires `on_account == 0`).
- `on_account > 0` requires an active customer on the draft. Under the customer
  advisory lock and `customers` row lock, `authorize_credit` checks activity
  and exposure (`balance + on_account` against `customers.credit_limit`).
  `NULL` means unlimited, `0` means cash only, and the upper bound is
  `999999999999.99`. Exceeding the limit rejects the entire checkout with `409`
  naming the remaining credit; a customer holding negative balance spends their
  own credit before the limit applies.
- Inside the same transaction as stock deduction and wallet movements,
  checkout writes one `sale_charge` of `+on_account` (guarded by
  `customer_account_entries_one_charge_per_sale`) and immediately runs
  `apply_available_credit`, allocating from receipts and credit-note surplus
  credit (`credit_note_credit`) oldest-first (`created_at, id`) up to
  `min(on_account, U, sale_outstanding)`.
- `CompletedSaleResponse.credit_applied` reports how much available credit
  covered automatically; `on_account - credit_applied` is the net debt added.

## Credit notes cancel debt before refunding cash

When `POST /api/v1/sales/{id}/credit-notes` credits an amount `N` against a
sale with `outstanding = O`:

1. `cancel = min(N, O)` writes one `credit_note` entry of `−cancel` in the
   customer's ledger (nothing is written when `cancel == 0`).
2. `cash = N − cancel` is the paid surplus, disposed of according to the note's
   `surplus_mode` (`POST /api/v1/sales/{id}/credit-notes`):
   - **`wallet_refund`** (default): split across the tenders that actually
     collected money for that sale — its original `sale_payment` wallet
     movements plus the receipts allocated to it — in integer cents, in
     proportion to each tender's remaining capacity (what it collected minus
     what earlier notes already refunded), with the leftover cents going to
     the largest fractional remainders. When the tenders' remaining capacity
     cannot cover the surplus, the note is refused whole with `409` naming
     the wallet capacity left. Three notes of `33.33` on a `100.00` sale
     refund `99.99`, never a cent more.
   - **`customer_credit`**: writes one `credit_note_credit` entry
     (`credit_note_id` linked, no sale) and immediately allocates it
     oldest-first against the customer's other open sales, leaving only the
     remainder as `available_credit`. Refused with `422` on a walk-in sale
     with no customer.

A fully unpaid credit sale therefore writes zero `sale_refund` wallet
movements: no wallet ever collected money for it. See `docs/credit-notes.md`.

## Collections, credit refunds and deactivation

- **Collections (`POST /api/v1/customers/{id}/receipts`)**: writes one
  `account_payment` wallet movement (`+1`, carrying `customer_id`,
  `payment_method_id`, and the method's default `wallet_id` at write time) plus
  one `receipt` ledger entry (`-amount`) and its allocations in one
  transaction. `allocations` is optional (default `[]`): explicit allocations
  are validated and applied first, and any remaining amount is automatically
  allocated oldest-first (`completed_at ASC, id ASC`) across open sales before
  leaving any surplus as `available_credit`. Optional `idempotency_key`
  (trimmed; blank keys or keys over 100 trimmed characters return `422`, backed
  by a database `CHECK` constraint) makes retries safe: fresh writes answer
  `201`, matching-payload replays (verified via stored canonical SHA-256
  `idempotency_hash`) answer `200` with the original receipt paired with the
  account's **current** balance, available credit, and allocated sale
  outstandings at replay time, reusing a key with a different payload answers
  `409 Conflict` ("this idempotency key was already used with a different
  request payload"), and a key already recorded by another entry kind of this
  account is likewise refused with `409` ("that document is already recorded
  in the ledger").
- **Credit refunds (`POST /api/v1/customers/{id}/credit-refunds`)**: hands
  collected credit back to the customer by writing one `account_payment_refund`
  wallet movement (`-1`, copying the method's default `wallet_id` at write time
  and imposing no wallet-balance floor, matching the rest of `docs/payments.md`)
  plus one `credit_refund` ledger entry (`+amount`) in one transaction.
  Requires a non-blank `note` and is refused with `422` unless
  `amount <= available_credit` and `balance + amount <= 0` — money is only
  handed back against money actually held in the customer's favour. Accepts an
  optional `idempotency_key` with the same `201`/`200`/cross-kind `409`
  contract and current-position replay response; a reused key with a
  different payload answers `409` (`IdempotencyConflict`).
- **Deactivation guard (`POST /api/v1/customers/{id}/deactivate`,
  `PATCH /api/v1/customers/{id}` with `is_active: false`)**: acquires the
  customer advisory lock before the row update and refuses with `409` naming
  the open position while `balance != 0` or `available_credit != 0` (including
  on an already-inactive customer that still carries an open position).

## Read surfaces and receivables aging

- **`GET /api/v1/customers/{id}/account`**: opens a `REPEATABLE READ READ ONLY`
  transaction so customer existence, current position (`balance`,
  `available_credit`, `outstanding_total`), ledger `entries` (oldest first with
  `running_balance`), and `outstanding_sales` (oldest first with `charged`,
  `cancelled`, `allocated`, `outstanding`) all come from one consistent
  snapshot with zero write locks. Entries are paginated by default (`?limit=`
  default 100, clamped to `1..=500`, `?offset=` default 0) and ordered
  `oldest_first` unless `?order=newest_first` asks for the other end — which
  is what the panel passes, so it opens on recent activity in one request. `running_balance` is a window
  over the whole ledger in chronological order, so a later page still reports
  the balance the account really had at that entry, and `entries_total` always
  counts every entry.
- **`GET /api/v1/customers/{id}/receipts`**: write log of collections, newest
  first (`?limit=`, default 50, clamped to `1..=200`, paged by cursor with
  `?before_id=`), joining wallet, payment method, and note from
  `wallet_movements` and batch-loading allocations.
- **`GET /api/v1/customers/{id}/receipts/{receipt_id}`**: one collection by
  ledger entry id with the same detail, so a document older than the bounded log
  still opens in full. A receipt of another customer, or an entry of another
  kind on this account, answers `404`.
- **`GET /api/v1/accounts/receivables`**: every customer with `balance != 0` or
  `available_credit != 0`, plus portfolio totals (`total_balance`,
  `total_available_credit`, `total_outstanding`) and aging buckets (`0-30`,
  `31-60`, `61-90`, `90+`) computed from each open sale's `completed_at`
  timestamp in whole elapsed days (`FLOOR(EXTRACT(EPOCH FROM (NOW() -
  completed_at)) / 86400)`). Aging buckets remain `completed_at`-based in this
  delivery; individual open sales in `GET /api/v1/customers/{id}/account`
  expose `due_date`. `?search=mat`
  matches the customer name or tax id server-side (case-insensitive, `%` and
  `_` are text, and the term is trimmed, stripped of control characters and cut
  at 100 characters), so a customer who is not on the loaded page is still
  found;
  `items` is paginated by default (`?limit=` default 50, clamped to `1..=200`,
  `?offset=` default 0). Totals, aging and `items_total` always describe the
  whole matching report, never the page.
- **`GET /api/v1/customers` and `GET /api/v1/customers/{id}`**: include derived
  `balance` and `available_credit` alongside `credit_limit`.

## API

All routes require a session (`401` without a cookie) and no additional role
gate: collecting debts, issuing credit refunds, and reading statements or
receivables are operational work, matching the policy of catalog, sales,
payments, and customers. Errors are `application/problem+json` (RFC 7807).

| Method | Route | Result |
|---|---|---|
| GET | `/api/v1/customers/{id}/account` | `200` `CustomerAccountResponse` (position, entries with running balance, `operator: { id, display_name } \| null` `ActorRef` instead of raw `created_by`, and `entries_total`, open sales; `?limit=` default 100, 1..=500, `?offset=` default 0, `?order=` `oldest_first`/`newest_first`); `404` unknown customer; `400` unknown order |
| GET | `/api/v1/customers/{id}/receipts?limit=&before_id=` | `200` `ReceiptLogResponse[]` (newest first, `limit` 1..=200, default 50; each item carries `operator: { id, display_name } \| null` `ActorRef` instead of raw `created_by`, preserved even if the user is later deactivated); `404` unknown customer |
| GET | `/api/v1/customers/{id}/receipts/{receipt_id}` | `200` `ReceiptLogResponse` (wallet, method, allocations, note, `operator` `ActorRef`); `404` unknown customer, unknown receipt, or a receipt of another customer |
| POST | `/api/v1/customers/{id}/receipts` | `201` fresh / `200` replay `ReceiptResponse`; `404` unknown customer or sale; `409` busy account, reused key with a different payload, or cross-kind key collision; `422` invalid method, amount, key or allocation |
| POST | `/api/v1/customers/{id}/credit-refunds` | `201` fresh / `200` replay `CreditRefundResponse`; `404` unknown customer; `409` busy account, reused key with a different payload, or cross-kind key collision; `422` invalid method, blank note, bad amount or insufficient credit |
| GET | `/api/v1/accounts/receivables?limit=&offset=&search=` | `200` `ReceivablesResponse` (portfolio totals, aging buckets, open-position customers, `items_total`; `?limit=` default 50, 1..=200, `?offset=` default 0, `?search=` matches name or tax id) |

Checkout (`POST /api/v1/sales/{id}/complete`), credit notes
(`POST /api/v1/sales/{id}/credit-notes`), and customer management
(`GET/PATCH /api/v1/customers`, `POST /api/v1/customers/{id}/deactivate`)
participate in the same ledger and are summarized in their own docs.

`GET /customers/{id}/receipts` pages by cursor: the first page sends no
`before_id`, and every later page sends the `id` of the last entry the previous
page returned. A full page means there
may be more; a short page is the end of the walk. An unknown `before_id` —
one that names no entry of this customer — answers an empty page rather than
an error, so a caller holding a cursor that no longer resolves stops instead
of paging into a hole.
Query parameters an endpoint does not declare are rejected with `400`,
not ignored: a client still sending `offset` fails loudly instead of silently
receiving the first page again.


## What is missing

- **Due-date-based aging**: open sales expose `due_date` and customers carry
  `payment_term_days`, while receivables aging buckets still count elapsed days
  from `sales.completed_at`.
- **Interest or late fees**: balances do not accrue interest automatically.
- **Statement export**: statements and receivables are viewed in the UI or via
  JSON, not exported to PDF or CSV.
