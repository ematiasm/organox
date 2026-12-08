---
title: Supplier accounts (on-account purchases)
owner: TBD
sources:
  - src/supplier_accounts/**
  - src/accounts/**
  - migrations/0001_init_tables.sql
verified: b60b781
status: current
---

# Supplier accounts (on-account purchases)

How organox tracks what the business owes a supplier, pays against it, applies
advance credit balances, records credit refunds, and reports payables.

Related docs: `docs/purchases.md` (purchase completion), `docs/payments.md`
(wallets and money movements), `docs/suppliers.md` (the supplier registry and
`credit_limit`), `docs/customer-accounts.md` (the receivables mirror for
customers).

## The central decision: payables are their own append-only ledger

`supplier_account_entries` measures **what we owe** (payables);
`wallet_movements` keeps measuring **real money**. A wallet movement is written
only when cash or bank money actually enters or leaves a wallet — never when a
purchase goes on account.

Columns on `supplier_account_entries` (`0025_supplier_accounts.sql`,
extended by `0031`/`0040`/`0042`): `id`, `supplier_id` (`ON DELETE
RESTRICT`), `kind` (`supplier_account_entry_kind`), `amount numeric(14,2)`,
`purchase_id` (`ON DELETE RESTRICT`), `purchase_return_id`,
`wallet_movement_id` (`ON DELETE RESTRICT`), `idempotency_key`,
`idempotency_hash`, `note`, `created_by`, `created_at`. `created_by` carries no foreign key to `users` for
the same reason `customer_account_entries.created_by` and
`wallet_movements.created_by` have none: deleting a user account must never
rewrite or orphan ledger history.

Unlike `wallet_movements` (where amounts are positive and the kind carries the
sign), `amount` here is **signed**, and the sign is its effect on what we owe:

| kind | sign | meaning | required link | forbidden links |
|---|---|---|---|---|
| `purchase_charge` | `+` | a purchase left part of its total on account | `purchase_id` (unique per purchase) | `wallet_movement_id`, `purchase_return_id` |
| `credit_refund` | `+` | available advance credit refunded back by the supplier | `wallet_movement_id` (unique per movement), non-blank `note` | `purchase_id`, `purchase_return_id` |
| `payment` | `−` | money paid against the supplier's account | `wallet_movement_id` (unique per movement) | `purchase_id`, `purchase_return_id` |
| `purchase_return` | `−` | returned merchandise cancelled open payable on a purchase | `purchase_id`, `purchase_return_id` (unique per return) | `wallet_movement_id` |
| `purchase_return_credit` | `−` | paid surplus from a purchase return applied oldest-first to open purchases, leaving any excess as `available_credit` | `purchase_return_id` (unique per return) | `purchase_id`, `wallet_movement_id` |

Purchase returns and return credits (`0030_purchase_return_enums.sql` and
`0031_purchase_returns.sql`) are written exclusively by
`POST /api/v1/purchases/{id}/returns` (see `docs/purchase-returns.md`).

Database constraints in `0025_supplier_accounts.sql` (updated in
`0040_remove_account_adjustments.sql`) enforce these invariants:
`supplier_account_entries_amount_not_zero`,
`supplier_account_entries_sign_matches_kind`,
`supplier_account_entries_purchase_link`,
`supplier_account_entries_purchase_return_link`, and
`supplier_account_entries_wallet_link`, together with partial unique indexes
`supplier_account_entries_one_charge_per_purchase`,
`supplier_account_entries_one_entry_per_movement`, and
`supplier_account_entries_idempotency` on `(supplier_id, idempotency_key) WHERE
idempotency_key IS NOT NULL`.

Triggers (`supplier_account_entries_no_update` and
`supplier_account_allocations_no_update`, backed by
`supplier_accounts_are_append_only()`) refuse `UPDATE` and `DELETE`, matching
`customer_account_entries`, `wallet_movements`, and `stock_movements`. Neither
`suppliers` nor `purchases` stores a balance or paid flag: every balance and
purchase outstanding is derived from the ledger.

## Two derived quantities and one invariant

Let `C` = sum of `purchase_charge`, `R` = sum of `|purchase_return|`, `P` = sum
of `|payment| + |purchase_return_credit|`, `F` = sum of `credit_refund`, and
`A` = sum of allocations in `supplier_account_allocations`.

- **Balance**: `COALESCE(SUM(amount), 0)::numeric(14,2)`. Positive means the
  business owes the supplier; negative means the business holds advance credit
  with the supplier.
- **Available credit**: `P − A − F`, never negative. Advance payments and
  `purchase_return_credit` balances that have neither been allocated to a
  purchase nor refunded back.
- **Outstanding of a purchase**: `charge(purchase) − cancelled(purchase) −
  allocations(purchase)`, never negative (backed by deferred triggers
  `supplier_account_allocations_fit_the_purchase` and
  `supplier_account_return_fits_the_purchase`).

Because payments and `purchase_return_credit` entries automatically settle open
purchases oldest-first before leaving any surplus, and new on-account purchases
automatically consume available credit oldest-first inside the same
transaction, open payables and available credit never coexist. Every write
preserves:

```text
balance == outstanding_total - available_credit
available_credit >= 0
(outstanding_total == 0) || (available_credit == 0)
```

## Allocations are per purchase with oldest-first fallback

`supplier_account_allocations(id, entry_id, purchase_id, amount, created_at)`
links a `payment` or `purchase_return_credit` entry to the completed purchases
of the same supplier that it pays (`supplier_account_allocations_once_per_purchase` `UNIQUE (entry_id,
purchase_id)`, `supplier_account_allocations_amount_positive` `CHECK (amount >
0)`).

Enforced inside the write transaction and backed by triggers in
`0025_supplier_accounts.sql` (`supplier_account_allocations_payment_only`, plus
deferred constraint triggers `supplier_account_allocations_fit_payment` and
`supplier_account_allocations_fit_the_purchase`):

- only a `payment` or `purchase_return_credit` entry may own allocations, and
  only against a completed purchase of the same supplier;
- `Σ allocations(entry) <= |entry.amount|`;
- `Σ allocations(purchase) <= charge(purchase) − cancelled(purchase)`
  (`supplier_account_allocations_fit_the_purchase`, redefined in `0031`);
- `Σ allocations + F <= P` per supplier (`U >= 0`).

Any portion of a payment that is not allocated stays as unapplied advance credit
`U` — never a second entry and never a second table. On
`POST /api/v1/suppliers/{id}/payments`, the operator's explicit allocations are
validated and applied first, and any remainder is then allocated automatically
oldest-first across the supplier's open purchases in the same locked
transaction; only the surplus left after that pass becomes available advance
credit. The supplier drawer UI offers an oldest-first prefill purely as
operator convenience; the server still validates whatever allocations are
submitted.

## One lock order, bounded wait

Every balance-changing transaction takes
`pg_advisory_xact_lock(hashtextextended(supplier_id::text, 1))` as its
**first** lock — seed `1`, disjoint from `customer_accounts`'s seed `0` —
waiting under `SET LOCAL lock_timeout = '5s'`. If another writer holds the
account longer than that, Postgres raises `55P03` and the API answers `409`
("the supplier account is busy, retry") so the operator retries instead of
queueing indefinitely. The bound covers only that wait: once the lock is
held, `RESET lock_timeout` puts the parameter back on the default the session
started with — the server, database, or role configuration, which is `0`
(unbounded) in this deployment because nothing sets it — so a deployment
that does configure a default keeps it for the row locks the rest of the
transaction takes.

Operations that also check or mutate the `suppliers` row (`authorize_credit`
during an on-account purchase completion, `POST /suppliers/{id}/deactivate`,
and `PATCH /suppliers/{id}` with `is_active: false`) always take the supplier
advisory lock **first** and lock the `suppliers` row `FOR UPDATE` **second**.
One lock order prevents deadlocks, stops concurrent payments from
over-allocating, and prevents a deactivation from racing an on-account
purchase. It does not arbitrate a spending ceiling: `suppliers.credit_limit`
is informational only and is never enforced as an on-account cap (unlike the
customer side), so there is no limit for the lock to keep concurrent
completions inside — what it serializes is who writes the ledger next.

## On-account purchase completion, credit limit and automatic credit

`POST /api/v1/purchases/{id}/complete` accepts an optional `on_account` amount
(default `0`, `>= 0`, at most two decimals). The completion invariant is:

```text
Σ wallet payments + on_account == purchase.total
```

- `on_account == 0` follows the cash-purchase path unchanged (a zero-total
  purchase still requires `on_account == 0`).
- `on_account > 0` requires an active supplier on the draft. Under the supplier
  advisory lock (seed `1`) and `suppliers FOR UPDATE`, `authorize_credit` checks
  that the supplier is active (`409` if deactivated). `suppliers.credit_limit`
  (`0026_supplier_credit_limit.sql`) is stored and validated as an informational
  reference cap and does not hard-block on-account purchases.
- Inside the same transaction as `stock_movements`, `purchase_payment` wallet
  outflows, and freezing `purchases` (`status = 'completed'`, `total`,
  `supplier_name`), completion writes one `purchase_charge` of `+on_account`
  (guarded by `supplier_account_entries_one_charge_per_purchase`) and
  immediately runs `apply_available_credit`, planning allocations from
  unallocated payments and purchase-return credits oldest-first
  (`created_at, id`) up to `min(on_account, U, purchase_outstanding)` and
  inserting them in a single batched query.
- `CompletedPurchaseResponse.credit_applied` reports how much advance credit
  covered automatically; `on_account - credit_applied` is the net payable added.

## Supplier payments, credit refunds and deactivation

- **Supplier payments (`POST /api/v1/suppliers/{id}/payments`)**: writes one
  `supplier_account_payment` wallet movement (`-1` outflow, carrying
  `supplier_id`, `payment_method_id`, and the method's default `wallet_id` at
  write time, with no wallet-balance floor) plus one `payment` ledger entry
  (`-amount`) and its allocations in one transaction. `allocations` is optional
  (default `[]`): explicit allocations are validated and applied first, and any
  remaining payment amount is automatically allocated oldest-first
  (`completed_at ASC, id ASC`) across open purchases before leaving any surplus
  as `available_credit`. Optional `idempotency_key` (trimmed; blank keys or
  keys over 100 trimmed characters return `422`, backed by a database `CHECK`
  constraint) makes retries safe: fresh writes answer `201`, matching-payload
  replays (verified via stored canonical SHA-256 `idempotency_hash`) answer
  `200` with the original payment paired with the account's **current** balance,
  available credit, and allocated purchase outstandings at replay time,
  reusing a key with a different payload answers `409 Conflict` ("this
  idempotency key was already used with a different request payload"), and a
  key already recorded by another entry kind of this account is likewise
  refused with `409` ("that document is already recorded in the ledger").
- **Credit refunds (`POST /api/v1/suppliers/{id}/credit-refunds`)**: receives
  available advance credit back from a supplier by writing one
  `supplier_account_refund` wallet movement (`+1` inflow, copying the method's
  default `wallet_id` at write time) plus one `credit_refund` ledger entry
  (`+amount`) in one transaction. Requires a non-blank `note` and is refused
  with `422` unless `amount <= min(available_credit, -balance)` (equivalently
  `amount <= available_credit` and `balance + amount <= 0`) — a refund is only
  booked against advance money actually held with the supplier. Accepts an
  optional `idempotency_key` with the same `201`/`200`/cross-kind `409`
  contract and current-position replay response; a reused key with a
  different payload answers `409` (`IdempotencyConflict`).
- **Deactivation guard (`POST /api/v1/suppliers/{id}/deactivate`,
  `PATCH /api/v1/suppliers/{id}` with `is_active: false`)**: acquires the
  supplier advisory lock (seed `1`) before the row update and refuses with
  `409` naming the open position while `balance != 0` or `available_credit != 0`
  (including on an already-inactive supplier that still carries an open
  position).

## Read surfaces and payables aging

- **`GET /api/v1/suppliers/{id}/account`**: opens a `REPEATABLE READ, READ
  ONLY` transaction so supplier existence, current position (`balance`,
  `available_credit`, `outstanding_total`), ledger `entries` with
  `running_balance`, and `outstanding_purchases` (oldest first with `charged`,
  `cancelled`, `allocated`, `outstanding`) all come from one consistent snapshot with zero
  write locks. Entries are paginated by default (`?limit=` default 100, clamped
  to `1..=500`, `?offset=` default 0) and ordered `oldest_first` unless
  `?order=newest_first` asks for the other end — which is what the panel
  passes, so it opens on recent activity in one request. `running_balance` is a window over the whole ledger
  in chronological order, so a later page still reports the balance the account
  really had at that entry, and `entries_total` always counts every entry.
- **`GET /api/v1/suppliers/{id}/payments`**: write log of supplier payments,
  newest first (`?limit=`, default 50, clamped to `1..=200`, paged by cursor
  with `?before_id=`), joining wallet, payment method, and note from
  `wallet_movements` and batch-loading allocations inside a `REPEATABLE READ,
  READ ONLY` transaction.
- **`GET /api/v1/suppliers/{id}/payments/{payment_id}`**: one payment by ledger
  entry id with the same detail, so a document older than the bounded log still
  opens in full. A payment of another supplier, or an entry of another kind on
  this account, answers `404`.
- **`GET /api/v1/accounts/payables`**: opens a `REPEATABLE READ, READ ONLY`
  transaction and lists every supplier with `balance != 0` or
  `available_credit != 0` (ordered by `balance DESC, lower(name) ASC, id ASC`;
  `items` paginated by default with `?limit=` default 50, clamped to `1..=200`,
  and `?offset=` default 0, while totals, aging and `items_total` always
  describe the whole matching report; `?search=` matches the supplier name or
  tax id case-insensitively, server-side, after the same trim, control-character
  strip and 100-character cut every list search applies),
  plus portfolio totals (`total_balance`, `total_available_credit`,
  `total_outstanding`) and 4 aging buckets (`0-30`,
  `31-60`, `61-90`, `90+`) computed from each open purchase's
  `purchases.completed_at` timestamp in whole elapsed days
  (`FLOOR(EXTRACT(EPOCH FROM (NOW() - completed_at)) / 86400)`). Aging buckets
  remain `completed_at`-based in this delivery; individual open purchases in
  `GET /api/v1/suppliers/{id}/account` expose `due_date`.
- **`GET /api/v1/suppliers` and `GET /api/v1/suppliers/{id}`**: include derived
  `balance` and `available_credit` alongside `credit_limit`.

## API

All routes require a session (`401` without a cookie) and no additional role
gate: paying suppliers, recording credit refunds, and reading statements or
payables are operational work, matching catalog, purchases, payments, and
suppliers. Errors use `application/problem+json` (RFC 7807).

| Method | Route | Result |
|---|---|---|
| GET | `/api/v1/suppliers/{id}/account` | `200` `SupplierAccountResponse` (position, entries with running balance, `operator: { id, display_name } \| null` `ActorRef` instead of raw `created_by`, and `entries_total`, open purchases; `?limit=` default 100, 1..=500, `?offset=` default 0, `?order=` `oldest_first`/`newest_first`); `404` unknown supplier; `400` unknown order |
| GET | `/api/v1/suppliers/{id}/payments?limit=&before_id=` | `200` `SupplierPaymentLogResponse[]` (newest first, `limit` 1..=200, default 50; each item carries `operator: { id, display_name } \| null` `ActorRef` instead of raw `created_by`, preserved even if the user is later deactivated); `404` unknown supplier |
| GET | `/api/v1/suppliers/{id}/payments/{payment_id}` | `200` `SupplierPaymentLogResponse` (wallet, method, allocations, note, `operator` `ActorRef`); `404` unknown supplier, unknown payment, or a payment of another supplier |
| POST | `/api/v1/suppliers/{id}/payments` | `201` fresh / `200` replay `SupplierPaymentResponse`; `404` unknown supplier or purchase; `409` busy account, reused key with a different payload, or cross-kind key collision; `422` invalid method, amount, key or allocation |
| POST | `/api/v1/suppliers/{id}/credit-refunds` | `201` fresh / `200` replay `SupplierCreditRefundResponse`; `404` unknown supplier; `409` busy account, reused key with a different payload, or cross-kind key collision; `422` invalid method, blank note, bad amount or insufficient credit |
| GET | `/api/v1/accounts/payables?limit=&offset=&search=` | `200` `PayablesResponse` (portfolio totals, aging buckets, open-position suppliers, `items_total`; `?limit=` default 50, 1..=200, `?offset=` default 0, `?search=` matches name or tax id) |

Purchase completion (`POST /api/v1/purchases/{id}/complete`) and supplier
management (`GET/POST/PATCH /api/v1/suppliers`,
`POST /api/v1/suppliers/{id}/deactivate`) participate in the same ledger and
are summarized in `docs/purchases.md` and `docs/suppliers.md`.

`GET /suppliers/{id}/payments` pages by cursor: the first page sends no
`before_id`, and every later page sends the `id` of the last entry the previous
page returned. A full page means there may be more; a short page is the end of
the walk. An unknown `before_id` — one that names no entry of this supplier —
answers an empty page rather than an error, so a caller holding a cursor that
no longer resolves stops instead
of paging into a hole.
Query parameters an endpoint does not declare are rejected with `400`,
not ignored: a client still sending `offset` fails loudly instead of silently
receiving the first page again.

## What is missing

- **Due-date-based aging**: open purchases expose `due_date` and suppliers carry
  `payment_term_days`, while payables aging buckets still count elapsed days
  from `purchases.completed_at`.
- **Interest or late fees**: balances do not accrue interest automatically.
- **Statement export**: statements and payables are viewed in the UI or via
  JSON, not exported to PDF or CSV.
