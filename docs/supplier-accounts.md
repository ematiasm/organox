---
title: Supplier accounts (payables sub-ledger)
owner: TBD
sources:
  - src/ledger/**
  - src/supplier_accounts/**
  - src/accounts/**
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Supplier accounts (payables sub-ledger)

How OrganoX tracks every supplier's payable history, pays open purchases, applies
advance credit, handles purchase returns, and reports payables.

Related docs: `docs/purchases.md` (purchase completion), `docs/payments.md`
(wallets and the double-entry core), `docs/purchase-returns.md` (returns),
`docs/suppliers.md` (the supplier registry and informational `credit_limit`),
`docs/customer-accounts.md` (the receivables mirror for customers), and
`docs/adr/0015-unified-double-entry-sub-ledger.md`.

## The central decision: one double-entry sub-ledger under Option A

Every supplier owns a dedicated `ledger_accounts` row of kind `supplier_ap`
(normal side `credit`), linked 1:1 via `suppliers.ledger_account_id`. Wallets,
receivables (`customer_ar`), payables (`supplier_ap`), and system control
accounts (`sales_revenue`, `purchases_cost`, `operating_expenses`,
`manual_adjustments`) share the same four append-only tables (`ledger_accounts`,
`journal_entries`, `journal_lines`, `ledger_allocations`).

Under **Option A**, every completed purchase — whether paid upfront, on account,
or mixed — posts through the supplier's AP sub-ledger:

1. The full purchase total debits `purchases_cost` (`purchases_leg`) and credits
   `supplier_ap` (`charge`).
2. Each upfront tender debits `supplier_ap` (`payment`) and credits the method's
   `wallet` (`cash_leg`), paired 1:1 via `counterpart_line_id`, and allocates
   that `payment` directly to the purchase's `charge` in `ledger_allocations`.
3. Any remaining unpaid portion stays open on the `charge` and is immediately
   reduced oldest-first by any `available_credit`.

On the supplier statement (`GET /api/v1/suppliers/{id}/account`), `journal_lines`
on the supplier's AP account are projected with signed effect `credit - debit`
(positive increases what the business owes the supplier; negative reduces it) in
deterministic `(journal_entries.seq ASC, journal_lines.line_no ASC)` order:

| Statement kind | Line kind | Effect (`Cr - Dr`) | Meaning | Counterpart / link |
|---|---|---|---|---|
| `purchase_charge` | `charge` | `+` (`credit`) | full total of a completed purchase | `journal_entries.purchase_id = purchase_id`; opposite `purchases_leg` |
| `payment` | `payment` | `−` (`debit`) | upfront purchase tender or drawer payment | `counterpart_line_id` → wallet `cash_leg` (1:1); no document link |
| `purchase_return` | `return_credit` | `−` (`debit`) | full total of a purchase return | `journal_entries.purchase_return_id = purchase_return_id`; opposite `purchases_leg` |
| `return_refund` | `return_refund` | `+` (`credit`) | paid return surplus refunded into a wallet | `journal_entries.purchase_return_id = purchase_return_id`; `counterpart_line_id` → wallet `cash_leg` (1:1) |
| `credit_refund` | `credit_refund` | `+` (`credit`) | available advance credit refunded back by the supplier | `counterpart_line_id` → wallet `cash_leg` (1:1) |
| `reversal` | `reversal_leg` | `±` (`Cr - Dr`) | auditable contra-entry offsetting a reversed supplier payment, credit refund, or purchase return | `journal_entries.reverses_entry_id` → reversed entry; `counterpart_line_id` → reversed AP line |

`journal_entries.created_by` enforces `REFERENCES public.users(id) ON DELETE
RESTRICT` (`migrations/0001_init.sql:1403`), matching every operational and
ledger actor column (`sales.created_by`, `sales.completed_by`,
`purchases.created_by`, `purchases.completed_by`, `credit_notes.created_by`,
`purchase_returns.created_by`, `stock_movements.created_by`, and
`journal_entries.created_by`; `migrations/0001_init.sql:1391-1451`). Users are
soft-deactivated (`users.is_active`), never deleted while history points at
them, so attribution stays verifiable and ledger history is never rewritten or
orphaned; `login_attempts.username` remains intentionally unlinked from
`users`. Append-only
triggers (`ledger_accounts_append_only`, `journal_entries_append_only`,
`journal_lines_append_only`, `ledger_allocations_append_only`) refuse `UPDATE`
and `DELETE`, and deferred constraint triggers (`journal_entries_balance_check`,
`journal_lines_balance_check`) enforce `SUM(debit) = SUM(credit)` with at least
two lines on every committed entry; the `journal_entries_not_self_reversal`
check also refuses an entry whose `reverses_entry_id` points to itself. Neither
`suppliers` nor `purchases` stores a balance or paid flag.

## Derived quantities and the balance invariant

`ledger_party_balances` derives every supplier's position directly from
`journal_lines` and `ledger_allocations`:

- **Balance**: `SUM(credit - debit)` on the supplier's `supplier_ap` account.
  Positive means the business owes the supplier; negative means the business
  holds advance credit with the supplier.
- **Outstanding of a purchase**: `charge.credit - SUM(allocations targeting charge)`,
  never negative. Allocations targeting a `charge` come from `payment` and
  `return_credit` lines.
- **Available credit**: `SUM(credit_source.debit - SUM(allocations from credit_source))`
  across `payment` and `return_credit` lines on the account, never negative.
  (`return_refund` and `credit_refund` lines consume their source credit via
  explicit `ledger_allocations` rows, verified by the deferred trigger
  `journal_lines_refund_attribution_check`.)

Because payments and return credits automatically settle open purchases
oldest-first before leaving any surplus, and new purchases' on-account portions
automatically consume available credit oldest-first inside the same transaction,
open payables and available credit never coexist:

```text
balance == outstanding_total - available_credit
available_credit >= 0
(outstanding_total == 0) || (available_credit == 0)
```

`GET /api/v1/suppliers`, `GET /api/v1/suppliers/{id}`, `GET /api/v1/suppliers/{id}/account`,
and `GET /api/v1/accounts/payables` all read from the same `ledger_party_balances`
view, keeping every surface consistent.

## Allocations link journal lines with oldest-first fallback

`ledger_allocations(id, source_line_id, target_line_id, amount, created_at)` links
a credit-bearing line (`payment` or `return_credit` — `debit` side on `supplier_ap`)
to a payable-increasing line (`charge`, `return_refund`, or `credit_refund` —
`credit` side on `supplier_ap`) on the **same `ledger_account_id`**
(`UNIQUE (source_line_id, target_line_id)`, `amount > 0`).

Enforced inside the write transaction and backed by `ledger_allocations_validate_trigger`,
`ledger_allocations_bounds_check`, and `journal_lines_refund_attribution_check`:

- `source_line_id` and `target_line_id` must belong to the same `supplier_ap`
  account and valid line kinds;
- `SUM(allocations from source_line) <= source_line.debit`;
- `SUM(allocations to target_line) <= target_line.credit`;
- every `return_refund` and `credit_refund` line must be 100% covered by
  allocations from credit-source lines before `COMMIT`.

Any unallocated portion of a `payment` or `return_credit` stays as
`available_credit` — never a separate table or synthetic adjustment row. On
`POST /api/v1/suppliers/{id}/payments`, explicit purchase allocations are
validated and applied first, and any remainder is automatically allocated
oldest-first (`completed_at ASC, id ASC`) across open purchases in the same
locked transaction; only the surplus left after that pass becomes
`available_credit`.

## One lock order, bounded wait

Every write transaction touching a supplier's sub-ledger acquires a per-account
advisory lock through
`src/supplier_accounts/repository/writes.rs::lock_supplier`: it sets
`SET LOCAL lock_timeout = '5s'`, reads `suppliers.ledger_account_id`, and calls
`ledger::lock_account` in `src/ledger/repository.rs`. `lock_account` derives a
64-bit key from the account UUID and `LEDGER_LOCK_SEED` and issues
`pg_advisory_xact_lock($1)`; the timeout is transaction-local, so it ends with
the transaction. If another writer holds the account longer than five seconds,
Postgres raises `55P03` and the API answers `409` ("the supplier account is busy,
retry").

Supplier payments, credit refunds, positive-total purchase-return settlements,
purchase completion (for a positive total), and deactivation
(`POST /suppliers/{id}/deactivate`, `PATCH /suppliers/{id}` with
`is_active: false`) all go through `lock_supplier`. Purchase completion then
locks `suppliers FOR UPDATE`; deactivation and `PATCH` update the `suppliers`
row under the lock. One lock order prevents deadlocks, stops concurrent payments
from over-allocating, and prevents a deactivation from racing a purchase.
`suppliers.credit_limit` remains informational only (ADR 0013) and is never
enforced as a spending ceiling.

## Purchase completion, informational credit limit, and automatic credit

`POST /api/v1/purchases/{id}/complete` accepts an optional `on_account` amount
(default `0`, `>= 0`, at most two decimals). The completion invariant is:

```text
Σ wallet payments + on_account == purchase.total
```

- Every purchase requires an active supplier on the draft. A positive-total
  completion takes the supplier's `ledger_account_id` advisory lock and then
  locks `suppliers FOR UPDATE`; a zero-total completion still locks `suppliers
  FOR UPDATE` but skips the advisory lock and the journal entry. Completion
  verifies activity (`409` if deactivated) without enforcing `credit_limit`.
- Inside the same transaction as `stock_movements`, `product_supplier_costs`,
  and freezing `purchases`, a positive-total completion posts one balanced
  `journal_entry` (`entry_type = 'purchase_completion'`, `purchase_id = purchase.id`): `Dr PurchasesCost
  (purchases_leg)` / `Cr SupplierAP (charge = purchase.total)`, plus for each
  upfront tender `Dr SupplierAP (payment)` / `Cr Wallet (cash_leg)` (1:1
  `counterpart_line_id`) allocated to `charge`.
- When `on_account > 0`, completion immediately runs `apply_available_credit`
  oldest-first (`seq ASC, line_no ASC`) across open `payment` and `return_credit`
  sources up to `min(on_account, available_credit, purchase_outstanding)`.
- `CompletedPurchaseResponse.credit_applied` reports how much advance credit
  covered automatically; `on_account - credit_applied` is the net payable added.

## Supplier payments, credit refunds, and deactivation

- **Supplier payments (`POST /api/v1/suppliers/{id}/payments`)**: posts one
  balanced `journal_entry` (`entry_type = 'payment'`, no document source FK) with
  `Dr SupplierAP (payment)` and `Cr Wallet (cash_leg)` (no wallet-balance floor),
  paired 1:1 via `counterpart_line_id`, plus explicit and oldest-first
  `ledger_allocations` to open purchase `charge` lines, and records a unified
  operational payment header in `payments` (`kind = 'supplier_payment'`,
  `direction = 'outflow'`, sequential `doc_number` from
  `payments_doc_number_seq`) with one `payment_tenders` row paired 1:1 to the
  wallet `cash_leg`. Accepts an optional `reference_number` (trimmed; blank
  normalizes to `null`; >120 chars returns `400` with zero DB side effects).
  Optional `idempotency_key` (trimmed, 1..=100 chars, enforced by
  `journal_entries_idempotency_pair` and `journal_entries_idempotency_uniq`):
  fresh writes answer `201`, matching-payload replays (verified via canonical
  SHA-256 `idempotency_hash`, including normalized `reference_number` while
  preserving legacy hashes when omitted/blank) answer `200` with the original
  payment (`payment_id`, `wallet_movement_id`, `operational_payment_id`,
  `doc_number`, `reference_number`) and current account position without
  advancing `payments_doc_number_seq`, mismatched payload replays answer `409`,
  and cross-kind key collisions answer `409`.
- **Credit refunds (`POST /api/v1/suppliers/{id}/credit-refunds`)**: posts one
  balanced `journal_entry` (`entry_type = 'credit_refund'`, no document source FK)
  with `Dr Wallet (cash_leg)` and `Cr SupplierAP (credit_refund)`, attributes
  the refund against unapplied credit-source lines — same-wallet sources first,
  then oldest `(seq ASC, line_no ASC)` — so
  `journal_lines_refund_attribution_check` is satisfied, and records a unified
  operational payment header in `payments` (`kind = 'supplier_credit_refund'`,
  `direction = 'inflow'`, sequential `doc_number`) with one `payment_tenders`
  row paired 1:1 to the wallet `cash_leg`. Requires a non-blank `note` (capped
  at 500 chars) and `amount <= max(min(available_credit, -balance), 0)` (`422`
  otherwise). Accepts optional `reference_number` (trimmed; blank normalizes to
  `null`; >120 chars returns `400`) and supports the same `idempotency_key`
  contract (`201`/`200`/`409`).
- **Standalone payment reversals (`POST /api/v1/payments/{id}/reverse`)**:
  reverses a `supplier_payment` or `supplier_credit_refund` (authorized for
  both `owner` and `manager`) under the supplier's `ledger_account_id` advisory
  lock by posting a 1:1 mirrored contra-entry (`entry_type = 'reversal'`).
  Allocations touching reversed entries are ignored by `ledger_party_balances`,
  open-item queries, and allocation bounds: reversing a supplier payment
  reopens the allocated purchase charges and emits `reversal_in` on the wallet;
  reversing a supplier credit refund restores `available_credit` and emits
  `reversal_out`. Reversing a supplier payment is blocked with `409 Conflict`
  while an active `credit_refund` consumes its credit or while an active
  purchase return's wallet refund relies on its tender. See `docs/payments.md`
  for full validation, idempotency, and guard rules.
- **Deactivation guard (`POST /api/v1/suppliers/{id}/deactivate`,
  `PATCH /api/v1/suppliers/{id}` with `is_active: false`)**: acquires the
  supplier's `ledger_account_id` advisory lock, checks the account position, and
  refuses with `409` while `balance != 0` or `available_credit != 0`; otherwise
  it updates `suppliers.is_active = false` under the same lock.

## Read surfaces and payables aging

- **`GET /api/v1/suppliers/{id}/account`**: runs in a `REPEATABLE READ, READ ONLY`
  transaction so supplier existence, position (`balance`, `available_credit`,
  `outstanding_total`), statement `entries` with `running_balance`, optional
  `doc_number` (`purchases.doc_number` for `purchase_charge`,
  `purchase_returns.doc_number` for `purchase_return` and `return_refund`,
  `payments.doc_number` via `LEFT JOIN` for `payment` and `credit_refund`,
  `null` for legacy baseline entries lacking a `payments` header),
  `operational_payment_id` (for cash-paired lines and their reversals),
  `reference_number` (via `LEFT JOIN payment_tenders`), reversal metadata
  (`is_reversed`, `reverses_entry_id`), and `outstanding_purchases`
  (`doc_number`, `charged`, `cancelled`, `allocated`, `outstanding`, ignoring
  allocations from reversed entries) come from one consistent
  snapshot with zero write locks. Entries paginate with `?limit=` (default 100,
  `1..=500`) and `?offset=` (default 0), ordered deterministically by
  `(seq ASC, line_no ASC)` for `oldest_first` (default) or
  `(seq DESC, line_no DESC)` for `newest_first`. `running_balance` is a window
  over the entire AP account in chronological order, and `entries_total` counts
  every AP line.
- **`GET /api/v1/suppliers/{id}/payments`**: drawer-payment log
  (`entry_type = 'payment'`), newest first (`?limit=`, default 50, `1..=200`,
  cursor `?before_id=`), joining the paired wallet `cash_leg` line, `LEFT JOIN`
  on `payments`, `payment_tenders`, and `journal_entries` reversals
  (`operational_payment_id`, `doc_number`, `reference_number`, `is_reversed`,
  `reversal_entry_id`, `reversed_at`, `reversal_reason`), and batch-loading
  `ledger_allocations` (each carrying `purchase_doc_number`) inside a
  `REPEATABLE READ, READ ONLY` transaction.
- **`GET /api/v1/suppliers/{id}/payments/{payment_id}`**: single payment by
  `journal_lines.id` (`404` if unknown, another supplier, or another line kind);
  resolves any AP `payment` line, including an upfront purchase payment, with
  `operational_payment_id`, `doc_number`, `reference_number`, and
  `purchase_doc_number` on each allocation.
- **`GET /api/v1/accounts/payables`**: runs in a `REPEATABLE READ, READ ONLY`
  transaction and lists every supplier with `balance != 0` or
  `available_credit != 0` from `ledger_party_balances` (ordered by
  `balance DESC, lower(name) ASC, id ASC`), plus portfolio totals
  (`total_balance`, `total_available_credit`, `total_outstanding`) and aging
  buckets (`0-30`, `31-60`, `61-90`, `90+`) computed from `purchases.completed_at`
  in whole elapsed days. Supports `?search=` (name or tax id, case- and
  accent-insensitive, whitespace splits the box into words and every word must
  match in any order; trimmed, control chars stripped, whitespace collapsed and
  capped at 100 chars), `?limit=` (default 50, `1..=200`), and
  `?offset=` (default 0); totals, aging, and `items_total` reflect the full
  matching report.
- **`GET /api/v1/suppliers` and `GET /api/v1/suppliers/{id}`**: include derived
  `balance` and `available_credit` from `ledger_party_balances` alongside
  `credit_limit`.

## API

All routes require a session (`401` without a cookie) and no additional role
gate: paying suppliers, recording credit refunds, and reading statements or
payables are operational work, matching catalog, purchases, payments, and
suppliers. Errors use `application/problem+json` (RFC 7807).

| Method | Route | Result |
|---|---|---|
| GET | `/api/v1/suppliers/{id}/account` | `200` `SupplierAccountResponse` (position, entries with running balance, `doc_number`, `operational_payment_id`, `reference_number`, `operator: { id, display_name } \| null`, `entries_total`, open purchases; `?limit=` 1..=500, `?offset=`, `?order=` `oldest_first`/`newest_first`); `404` unknown supplier; `400` unknown order |
| GET | `/api/v1/suppliers/{id}/payments?limit=&before_id=` | `200` `SupplierPaymentLogResponse[]` (newest first, `limit` 1..=200, default 50, with `operational_payment_id`, `doc_number`, `reference_number`, `operator` `ActorRef`); `404` unknown supplier |
| GET | `/api/v1/suppliers/{id}/payments/{payment_id}` | `200` `SupplierPaymentLogResponse` (wallet, method, `operational_payment_id`, `doc_number`, `reference_number`, allocations, note, `operator` `ActorRef`); `404` unknown supplier, unknown payment, or payment of another supplier |
| POST | `/api/v1/suppliers/{id}/payments` | `201` fresh / `200` replay `SupplierPaymentResponse` (`payment_id`, `wallet_movement_id`, `operational_payment_id`, `doc_number`, `reference_number`, balances, allocations); `400` malformed body or oversized `reference_number`/`note`; `404` unknown supplier or purchase; `409` busy account, reused key with different payload, or cross-kind collision; `422` invalid method, amount, key, or allocation |
| POST | `/api/v1/suppliers/{id}/credit-refunds` | `201` fresh / `200` replay `SupplierCreditRefundResponse` (`refund_id`, `wallet_movement_id`, `operational_payment_id`, `doc_number`, `reference_number`, balances); `400` malformed body or oversized `reference_number`/`note`; `404` unknown supplier; `409` busy account, reused key with different payload, or cross-kind collision; `422` invalid method, blank note, bad amount, or insufficient credit |
| GET | `/api/v1/accounts/payables?limit=&offset=&search=` | `200` `PayablesResponse` (portfolio totals, aging buckets, open-position suppliers, `items_total`; `?limit=` 1..=200, `?offset=`, `?search=`) |

Purchase completion (`POST /api/v1/purchases/{id}/complete`), purchase returns
(`POST /api/v1/purchases/{id}/returns`), and supplier management
(`GET/POST/PATCH /api/v1/suppliers`, `POST /api/v1/suppliers/{id}/deactivate`)
participate in the same ledger and are summarized in `docs/purchases.md`,
`docs/purchase-returns.md`, and `docs/suppliers.md`.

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
