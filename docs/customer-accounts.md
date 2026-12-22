---
title: Customer accounts (receivables sub-ledger)
owner: TBD
sources:
  - src/ledger/**
  - src/customer_accounts/**
  - src/accounts/**
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Customer accounts (receivables sub-ledger)

How OrganoX tracks every registered customer's receivable history, collects against
open sales, applies advance credit, handles returns, and reports receivables.

Related docs: `docs/sales.md` (checkout), `docs/payments.md` (wallets and the
double-entry core), `docs/credit-notes.md` (returns), `docs/customers.md` (the
customer registry and `credit_limit`), `docs/supplier-accounts.md` (the payables
mirror for suppliers), and `docs/adr/0015-unified-double-entry-sub-ledger.md`.

## The central decision: one double-entry sub-ledger under Option A

Every registered customer owns a dedicated `ledger_accounts` row of kind
`customer_ar` (normal side `debit`), linked 1:1 via `customers.ledger_account_id`.
Money movements (`wallet` accounts), receivables (`customer_ar`), payables
(`supplier_ap`), and system control accounts (`sales_revenue`, `purchases_cost`,
`operating_expenses`, `manual_adjustments`) all live in the same four append-only
tables (`ledger_accounts`, `journal_entries`, `journal_lines`, `ledger_allocations`).

Under **Option A**, every sale for a registered customer — whether paid upfront,
on account, or mixed — posts through the customer's AR sub-ledger:

1. The full sale total debits `customer_ar` (`charge`) and credits `sales_revenue`
   (`revenue_leg`).
2. Each upfront tender credits `customer_ar` (`payment`) and debits the method's
   `wallet` (`cash_leg`), paired 1:1 via `counterpart_line_id`, and allocates that
   `payment` directly to the sale's `charge` in `ledger_allocations`.
3. Any remaining unpaid portion stays open on the `charge` and is immediately
   reduced oldest-first by any `available_credit`.

Walk-in sales (no `customer_id`) post directly `Dr Wallet / Cr SalesRevenue` with
no AR lines.

On the customer statement (`GET /api/v1/customers/{id}/account`), `journal_lines`
on the customer's AR account are projected with signed effect `debit - credit`
(positive increases what the customer owes; negative reduces it) in deterministic
`(journal_entries.seq ASC, journal_lines.line_no ASC)` order:

| Statement kind | Line kind | Effect (`Dr - Cr`) | Meaning | Counterpart / link |
|---|---|---|---|---|
| `sale_charge` | `charge` | `+` (`debit`) | full total of a completed sale | `journal_entries.sale_id = sale_id`; opposite `revenue_leg` |
| `receipt` | `payment` | `−` (`credit`) | upfront checkout tender or drawer collection | `counterpart_line_id` → wallet `cash_leg` (1:1); no document link |
| `credit_note` | `return_credit` | `−` (`credit`) | full total of a credit note | `journal_entries.credit_note_id = credit_note_id`; opposite `revenue_leg` |
| `return_refund` | `return_refund` | `+` (`debit`) | paid return surplus refunded out of a wallet | `journal_entries.credit_note_id = credit_note_id`; `counterpart_line_id` → wallet `cash_leg` (1:1) |
| `credit_refund` | `credit_refund` | `+` (`debit`) | available advance credit handed back to the customer | `counterpart_line_id` → wallet `cash_leg` (1:1) |
| `reversal` | `reversal_leg` | `±` (`Dr - Cr`) | auditable contra-entry offsetting a reversed receipt, credit refund, or credit note | `journal_entries.reverses_entry_id` → reversed entry; `counterpart_line_id` → reversed AR line |

`journal_entries.created_by` enforces `REFERENCES public.users(id) ON DELETE
RESTRICT` (`migrations/0001_init.sql:1403`), matching every operational and
ledger actor column (`sales.created_by`, `sales.completed_by`,
`purchases.created_by`, `purchases.completed_by`, `credit_notes.created_by`,
`purchase_returns.created_by`, `stock_movements.created_by`, and
`journal_entries.created_by`; `migrations/0001_init.sql:1391-1451`). Users are
soft-deactivated (`users.is_active`), never deleted while history points at
them, so attribution stays verifiable and ledger history is never rewritten or
orphaned; `login_attempts.username` remains intentionally unlinked from
`users`. Database triggers
(`ledger_accounts_append_only`, `journal_entries_append_only`,
`journal_lines_append_only`, `ledger_allocations_append_only`) refuse `UPDATE`
and `DELETE`, and deferred constraint triggers (`journal_entries_balance_check`,
`journal_lines_balance_check`) enforce `SUM(debit) = SUM(credit)` with at least
two lines on every committed entry; the `journal_entries_not_self_reversal`
check also refuses an entry whose `reverses_entry_id` points to itself. Neither
`customers` nor `sales` stores a balance or paid flag.

## Derived quantities and the balance invariant

`ledger_party_balances` derives every customer's position directly from
`journal_lines` and `ledger_allocations`:

- **Balance**: `SUM(debit - credit)` on the customer's `customer_ar` account.
  Positive means the customer owes money; negative means the customer holds
  advance credit.
- **Outstanding of a sale**: `charge.debit - SUM(allocations targeting charge)`,
  never negative. Allocations targeting a `charge` come from `payment` and
  `return_credit` lines.
- **Available credit**: `SUM(credit_source.credit - SUM(allocations from credit_source))`
  across `payment` and `return_credit` lines on the account, never negative.
  (`return_refund` and `credit_refund` lines consume their source credit via
  explicit `ledger_allocations` rows, verified by the deferred trigger
  `journal_lines_refund_attribution_check`.)

Because receipts and return credits automatically settle open sales oldest-first
before leaving any surplus, and new sales' on-account portions automatically
consume available credit oldest-first inside the same transaction, open debt and
available credit never coexist:

```text
balance == outstanding_total - available_credit
available_credit >= 0
(outstanding_total == 0) || (available_credit == 0)
```

`GET /api/v1/customers`, `GET /api/v1/customers/{id}`, `GET /api/v1/customers/{id}/account`,
and `GET /api/v1/accounts/receivables` all read from the same `ledger_party_balances`
view, eliminating balance or `available_credit` drift across surfaces.

## Allocations link journal lines with oldest-first fallback

`ledger_allocations(id, source_line_id, target_line_id, amount, created_at)` links
a credit-bearing line (`payment` or `return_credit`) to a debit-bearing line
(`charge`, `return_refund`, or `credit_refund`) on the **same `ledger_account_id`**
(`UNIQUE (source_line_id, target_line_id)`, `amount > 0`).

Enforced inside the write transaction and backed by `ledger_allocations_validate_trigger`,
`ledger_allocations_bounds_check`, and `journal_lines_refund_attribution_check`:

- `source_line_id` and `target_line_id` must belong to the same `customer_ar`
  account and valid line kinds;
- `SUM(allocations from source_line) <= source_line.credit`;
- `SUM(allocations to target_line) <= target_line.debit`;
- every `return_refund` and `credit_refund` line must be 100% covered by
  allocations from credit-source lines before `COMMIT`.

Any unallocated portion of a `payment` or `return_credit` line stays as
`available_credit` — never a separate table or synthetic adjustment row. On
`POST /api/v1/customers/{id}/receipts`, explicit sale allocations are validated
and applied first, and any remainder is automatically allocated oldest-first
(`completed_at ASC, id ASC`) across open sales in the same locked transaction;
only the remaining surplus becomes `available_credit`.

## One lock order, bounded wait

Every write transaction touching a customer's sub-ledger acquires a per-account
advisory lock through
`src/customer_accounts/repository/writes.rs::lock_customer`: it sets
`SET LOCAL lock_timeout = '5s'`, reads `customers.ledger_account_id`, and calls
`ledger::lock_account` in `src/ledger/repository.rs`. `lock_account` derives a
64-bit key from the account UUID and `LEDGER_LOCK_SEED` and issues
`pg_advisory_xact_lock($1)`; the timeout is transaction-local, so it ends with
the transaction. If another writer holds the account longer than five seconds,
Postgres raises `55P03` and the API answers `409` ("the customer account is
busy, retry").

This advisory lock serializes every account write and deactivation check:
collections, credit refunds, positive-total registered-customer sales,
positive-total credit-note settlements, and deactivation
(`POST /customers/{id}/deactivate` and `PATCH /customers/{id}` with
`is_active: false`) all go through `lock_customer`, and checkout's
`authorize_credit` runs under the lock it returns. The customer row is read or
updated under that lock; there is no separate `customers FOR UPDATE` lock. One
lock order prevents deadlocks, stops concurrent collections from
over-allocating, stops concurrent checkouts from breaching `credit_limit`, and
prevents deactivation from racing a sale.

## Checkout, credit limit, and automatic credit

`POST /api/v1/sales/{id}/complete` accepts an optional `on_account` amount
(default `0`, `>= 0`, at most two decimals). The completion invariant is:

```text
Σ wallet payments + on_account == sale.total
```

- **Walk-in sale (`customer_id IS NULL`)**: requires `on_account == 0` and posts
  directly `Dr Wallet / Cr SalesRevenue`.
- **Registered customer sale (`customer_id IS NOT NULL`, Option A)**:
  - For a positive-total sale, acquires the customer's `ledger_account_id`
    advisory lock through `lock_customer`.
  - When `on_account > 0`, runs `authorize_credit` under that lock to check
    activity and exposure (`balance + on_account <= credit_limit`, where `NULL`
    is unlimited, `0` is cash-only, and max is `999999999999.99`). Exceeding the
    limit rejects the entire checkout with `409` naming the remaining credit; a
    customer holding advance credit spends their own credit before the limit
    applies.
  - Inside the same transaction as stock deduction and closing `sales`, posts one
    balanced `journal_entry` (`entry_type = 'sale_completion'`, `sale_id = sale.id`): `Dr CustomerAR (charge = sale.total)` /
    `Cr SalesRevenue`, plus for each upfront tender `Dr Wallet (cash_leg)` /
    `Cr CustomerAR (payment)` allocated to `charge`.
  - When `on_account > 0`, immediately runs `apply_available_credit` oldest-first
    (`seq ASC, line_no ASC`) across open `payment` and `return_credit` sources up
    to `min(on_account, available_credit, sale_outstanding)`.
  - `CompletedSaleResponse.credit_applied` reports how much available credit
    covered automatically; `on_account - credit_applied` is the net debt added.

## Credit notes: debt cancellation, `return_refund`, and `customer_credit`

When `POST /api/v1/sales/{id}/credit-notes` credits `N` against a registered
customer's sale with `outstanding = O`, it posts one balanced `journal_entry`
(`entry_type = 'credit_note'`, `credit_note_id = note.id`):

1. Always posts `Dr SalesRevenue (N)` / `Cr CustomerAR (return_credit = N)`.
2. Cancels open debt first: allocates `cancel = min(N, O)` from `return_credit`
   to the sale's `charge` line.
3. Disposes of the paid surplus `surplus = N - cancel` according to `surplus_mode`:
   - **`wallet_refund`** (default): computes pro-rata shares in integer cents
     across the sale's refundable tenders (both upfront checkout payments and
     allocated drawer receipts, capped by each tender's remaining capacity). For
     each tender share, posts `Dr CustomerAR (return_refund)` / `Cr Wallet (cash_leg)`
     (paired 1:1 via `counterpart_line_id`) and allocates `return_credit -> return_refund`
     inside the same journal entry. Because `return_credit` (`-surplus`) and
     `return_refund` (`+surplus`) net to zero on `customer_ar`, the customer's
     balance stays exact and the statement shows both the return and the cash
     refund. Refused whole with `409` if remaining wallet capacity cannot cover
     `surplus`.
   - **`customer_credit`**: allocates `surplus` from `return_credit` oldest-first
     against the customer's other open sales, leaving any remainder as
     `available_credit`. Refused with `422` on a walk-in sale with no customer.

Walk-in sales (no customer) post `Dr SalesRevenue / Cr Wallet` directly. See
`docs/credit-notes.md`.

## Collections, credit refunds, and deactivation

- **Collections (`POST /api/v1/customers/{id}/receipts`)**: posts one balanced
  `journal_entry` (`entry_type = 'receipt'`, no document source FK) with
  `Dr Wallet (cash_leg)` and `Cr CustomerAR (payment)`, paired 1:1 via
  `counterpart_line_id`, plus explicit and oldest-first `ledger_allocations` to
  open sale `charge` lines, and records a unified operational payment header in
  `payments` (`kind = 'customer_receipt'`, `direction = 'inflow'`, sequential
  `doc_number` from `payments_doc_number_seq`) with one `payment_tenders` row
  paired 1:1 to the wallet `cash_leg`. Accepts an optional `reference_number`
  (trimmed; blank normalizes to `null`; >120 chars returns `400` with zero DB
  side effects). Optional `idempotency_key` (trimmed, 1..=100 chars, enforced by
  `journal_entries_idempotency_pair` and `journal_entries_idempotency_uniq`):
  fresh writes answer `201`, matching-payload replays (verified via canonical
  SHA-256 `idempotency_hash`, including normalized `reference_number` while
  preserving legacy hashes when omitted/blank) answer `200` with the original
  receipt (`receipt_id`, `wallet_movement_id`, `operational_payment_id`,
  `doc_number`, `reference_number`) and current account position without
  advancing `payments_doc_number_seq`, mismatched payload replays answer `409`,
  and cross-kind key collisions answer `409`.
- **Credit refunds (`POST /api/v1/customers/{id}/credit-refunds`)**: posts one
  balanced `journal_entry` (`entry_type = 'credit_refund'`, no document source FK)
  with `Dr CustomerAR (credit_refund)` and `Cr Wallet (cash_leg)` (no
  wallet-balance floor), attributes the refund against unapplied credit-source
  lines — same-wallet sources first, then oldest `(seq ASC, line_no ASC)` — so
  `journal_lines_refund_attribution_check` is satisfied, and records a unified
  operational payment header in `payments` (`kind = 'customer_credit_refund'`,
  `direction = 'outflow'`, sequential `doc_number`) with one `payment_tenders`
  row paired 1:1 to the wallet `cash_leg`. Requires a non-blank `note` (capped
  at 500 chars) and `amount <= max(min(available_credit, -balance), 0)` (`422`
  otherwise). Accepts optional `reference_number` (trimmed; blank normalizes to
  `null`; >120 chars returns `400`) and supports the same `idempotency_key`
  contract (`201`/`200`/`409`).
- **Standalone payment reversals (`POST /api/v1/payments/{id}/reverse`)**:
  reverses a `customer_receipt` or `customer_credit_refund` (authorized for
  both `owner` and `manager`) under the customer's `ledger_account_id` advisory
  lock by posting a 1:1 mirrored contra-entry (`entry_type = 'reversal'`).
  Allocations touching reversed entries are ignored by `ledger_party_balances`,
  open-item queries, and allocation bounds: reversing a receipt reopens the
  allocated sale charges and emits `reversal_out` on the wallet; reversing a
  credit refund restores `available_credit` and emits `reversal_in`. Reversing
  a receipt is blocked with `409 Conflict` while an active `credit_refund`
  consumes its credit or while an active credit note's wallet refund relies on
  its tender. See `docs/payments.md` for full validation, idempotency, and
  guard rules.
- **Deactivation guard (`POST /api/v1/customers/{id}/deactivate`,
  `PATCH /api/v1/customers/{id}` with `is_active: false`)**: acquires the
  customer's `ledger_account_id` advisory lock, checks the account position, and
  refuses with `409` while `balance != 0` or `available_credit != 0`; otherwise
  it updates `customers.is_active = false` under the same lock.

## Read surfaces and receivables aging

- **`GET /api/v1/customers/{id}/account`**: runs in a `REPEATABLE READ READ ONLY`
  transaction so customer existence, position (`balance`, `available_credit`,
  `outstanding_total`), statement `entries` with `running_balance`, optional
  `doc_number` (`sales.doc_number` for `sale_charge`, `credit_notes.doc_number`
  for `credit_note` and `return_refund`, `payments.doc_number` via `LEFT JOIN`
  for `receipt` and `credit_refund`, `null` for legacy baseline entries lacking
  a `payments` header), `operational_payment_id` (for cash-paired lines and
  their reversals),
  `reference_number` (via `LEFT JOIN payment_tenders`), reversal metadata
  (`is_reversed`, `reverses_entry_id`), and `outstanding_sales`
  (`doc_number`, `charged`, `cancelled`, `allocated`, `outstanding`, ignoring
  allocations from reversed entries) come from
  one consistent snapshot with zero write locks. Entries paginate with
  `?limit=` (default 100, `1..=500`) and `?offset=` (default 0), ordered
  deterministically by `(seq ASC, line_no ASC)` for `oldest_first` (default) or
  `(seq DESC, line_no DESC)` for `newest_first`. `running_balance` is a window
  over the entire AR account in chronological order, and `entries_total` counts
  every AR line.
- **`GET /api/v1/customers/{id}/receipts`**: drawer-collection log
  (`entry_type = 'receipt'`), newest first (`?limit=`, default 50, `1..=200`,
  cursor `?before_id=`), joining the paired wallet `cash_leg` line, `LEFT JOIN`
  on `payments`, `payment_tenders`, and `journal_entries` reversals
  (`operational_payment_id`, `doc_number`, `reference_number`, `is_reversed`,
  `reversal_entry_id`, `reversed_at`, `reversal_reason`), and batch-loading
  `ledger_allocations` (each carrying `sale_doc_number`).
- **`GET /api/v1/customers/{id}/receipts/{receipt_id}`**: single collection by
  `journal_lines.id` (`404` if unknown, another customer, or another line kind);
  resolves any AR `payment` line, including an upfront sale payment, with
  `operational_payment_id`, `doc_number`, `reference_number`, and
  `sale_doc_number` on each allocation.
- **`GET /api/v1/accounts/receivables`**: every customer with `balance != 0` or
  `available_credit != 0` from `ledger_party_balances`, plus portfolio totals
  (`total_balance`, `total_available_credit`, `total_outstanding`) and aging
  buckets (`0-30`, `31-60`, `61-90`, `90+`) computed from `sales.completed_at`
  in whole elapsed days. Supports `?search=` (name or tax id, case- and
  accent-insensitive, whitespace splits the box into words and every word must
  match in any order; trimmed, control chars stripped, whitespace collapsed and
  capped at 100 chars), `?limit=` (default 50, `1..=200`), and
  `?offset=` (default 0); totals, aging, and `items_total` reflect the full
  matching report.
- **`GET /api/v1/customers` and `GET /api/v1/customers/{id}`**: include derived
  `balance` and `available_credit` from `ledger_party_balances` alongside
  `credit_limit`.

## API

All routes require a session (`401` without a cookie) and no additional role
gate: collecting debts, issuing credit refunds, and reading statements or
receivables are operational work, matching catalog, sales, payments, and
customers. Errors are `application/problem+json` (RFC 7807).

| Method | Route | Result |
|---|---|---|
| GET | `/api/v1/customers/{id}/account` | `200` `CustomerAccountResponse` (position, entries with running balance, `doc_number`, `operational_payment_id`, `reference_number`, `operator: { id, display_name } \| null`, `entries_total`, open sales; `?limit=` 1..=500, `?offset=`, `?order=` `oldest_first`/`newest_first`); `404` unknown customer; `400` unknown order |
| GET | `/api/v1/customers/{id}/receipts?limit=&before_id=` | `200` `ReceiptLogResponse[]` (newest first, `limit` 1..=200, default 50, with `operational_payment_id`, `doc_number`, `reference_number`, `operator` `ActorRef`); `404` unknown customer |
| GET | `/api/v1/customers/{id}/receipts/{receipt_id}` | `200` `ReceiptLogResponse` (wallet, method, `operational_payment_id`, `doc_number`, `reference_number`, allocations, note, `operator` `ActorRef`); `404` unknown customer, unknown receipt, or receipt of another customer |
| POST | `/api/v1/customers/{id}/receipts` | `201` fresh / `200` replay `ReceiptResponse` (`receipt_id`, `wallet_movement_id`, `operational_payment_id`, `doc_number`, `reference_number`, balances, allocations); `400` malformed body or oversized `reference_number`/`note`; `404` unknown customer or sale; `409` busy account, reused key with different payload, or cross-kind collision; `422` invalid method, amount, key, or allocation |
| POST | `/api/v1/customers/{id}/credit-refunds` | `201` fresh / `200` replay `CreditRefundResponse` (`refund_id`, `wallet_movement_id`, `operational_payment_id`, `doc_number`, `reference_number`, balances); `400` malformed body or oversized `reference_number`/`note`; `404` unknown customer; `409` busy account, reused key with different payload, or cross-kind collision; `422` invalid method, blank note, bad amount, or insufficient credit |
| GET | `/api/v1/accounts/receivables?limit=&offset=&search=` | `200` `ReceivablesResponse` (portfolio totals, aging buckets, open-position customers, `items_total`; `?limit=` 1..=200, `?offset=`, `?search=`) |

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
