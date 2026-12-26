---
title: Payments, wallets and the money ledger
owner: TBD
sources:
  - src/payments/**
  - src/ledger/**
  - src/expenses/**
  - migrations/0001_init.sql
  - migrations/0005_expenses_enum.sql
  - migrations/0006_expenses.sql
  - docs/adr/0015-unified-double-entry-sub-ledger.md
verified: ca767d5
status: current
---

# Payments, wallets and the money ledger

## The idea

Money has a **place**, and every movement records both where cash moved and the
accounting leg that explains why.

- A **wallet** is a place money sits (cash box, bank account) backed 1:1 by a
  `ledger_accounts` row of kind `wallet`.
- A **payment method** is how a party pays, and it points at the wallet that
  money lands in by default.
- A **wallet movement** in the API is a read-model projection over the
  `journal_lines` posted to that wallet's `ledger_account_id` (see
  `docs/adr/0015-unified-double-entry-sub-ledger.md`).

`wallets` and `payment_methods` are mutable configuration data.
`ledger_accounts`, `journal_entries`, `journal_lines`, and `ledger_allocations`
form the append-only double-entry ledger.

## Payment methods are rows; movement kinds are derived from journal entries

A new payment method — "Mercado Pago", a second bank account — is a row the
operator creates from the settings screen.

Movement kinds (`WalletMovementKind`) remain a closed enum at the HTTP layer,
mapped deterministically from `(journal_entries.entry_type, journal_lines.debit/credit)`
for every line targeting a `wallet` account, with `expense_id` distinguishing
expense payments from supplier account payments. Operational `expense`
movements are written by the Expenses module against the `expenses_payable`
control account (`Dr expenses_payable / Cr wallet`), and manual entries
(`adjustment_in`, `adjustment_out`) post against `manual_adjustments`
(`Dr wallet / Cr manual_adjustments` and its mirror).

## The wallet is copied onto every journal line

`payment_methods.wallet_id` is the **default** used when recording a payment.
History is never read through `payment_method -> wallet`: every `cash_leg` line
in `journal_lines` carries the wallet's `ledger_account_id` directly at write
time. Re-pointing a payment method changes where **future** money lands and
leaves past balances untouched.

## The balance is not a column

Wallet balances are derived from the unified ledger via the
`ledger_wallet_balances` view:

```sql
SELECT w.id AS wallet_id,
       COALESCE(SUM(jl.debit - jl.credit), 0)::numeric(14, 2) AS balance
FROM wallets w
LEFT JOIN journal_lines jl ON jl.account_id = w.ledger_account_id
GROUP BY w.id;
```

Wallet accounts carry a **debit** normal side (`debit` = inflow, `credit` =
outflow). A balance **can be negative**: an expense or purchase payment is
recorded because it happened, not because the wallet holds enough.

## Amounts are positive; debit vs credit decides direction

Every `journal_lines` row has `debit >= 0`, `credit >= 0`, and strictly one side
positive (`(debit > 0) <> (credit > 0)`). The HTTP API projects 13
`WalletMovementKind` values:

| kind | direction | journal entry type | who writes it |
|---|---|---|---|
| `sale_payment` | inflow (Dr wallet) | `sale_completion` | completing a sale, never by hand |
| `sale_refund` | outflow (Cr wallet) | `credit_note` | issuing a credit note with `wallet_refund` surplus, never by hand |
| `account_payment` | inflow (Dr wallet) | `receipt` | collecting against a customer account (`POST /customers/{id}/receipts`) |
| `account_payment_refund` | outflow (Cr wallet) | `credit_refund` | handing back customer credit (`POST /customers/{id}/credit-refunds`) |
| `purchase_payment` | outflow (Cr wallet) | `purchase_completion` | completing a purchase upfront payment leg (`POST /purchases/{id}/complete`) |
| `purchase_refund` | inflow (Dr wallet) | `purchase_return` | returning a purchase with `wallet_refund` surplus (`POST /purchases/{id}/returns`) |
| `supplier_account_payment` | outflow (Cr wallet) | `payment` | paying down a supplier account (`POST /suppliers/{id}/payments`) |
| `supplier_account_refund` | inflow (Dr wallet) | `credit_refund` | receiving refunded advance credit from a supplier (`POST /suppliers/{id}/credit-refunds`) |
| `reversal_in` | inflow (Dr wallet) | `reversal` | contra-entry reversal offsetting an earlier wallet outflow, never by hand |
| `reversal_out` | outflow (Cr wallet) | `reversal` | contra-entry reversal offsetting an earlier wallet inflow, never by hand |
| `expense` | outflow (Cr wallet) | `payment` or `expense` | the Expenses module, never by hand (`Dr expenses_payable / Cr wallet` for an `expense_payment`; the retired unlinked manual `expense` kind is rejected) |
| `adjustment_in` | inflow (Dr wallet) | `wallet_adjustment` | the operator, correcting a mistake (`Dr wallet / Cr manual_adjustments`) |
| `adjustment_out` | outflow (Cr wallet) | `wallet_adjustment` | the operator, correcting a mistake (`Dr manual_adjustments / Cr wallet`) |

## Double-entry coupling replaces cross-table attribution checks

Because every cash movement is posted as part of a balanced `journal_entries`
transaction alongside its counterparty or control-account leg:

- A customer receipt (`receipt`), customer credit refund (`credit_refund`),
  supplier payment (`payment`), or supplier credit refund (`credit_refund`)
  posts the `cash_leg` and the party's sub-ledger line in the **same journal
  entry** linked 1:1 by `counterpart_line_id`.
- `POST /wallets/{id}/movements` accepts only manual kinds (`adjustment_in`,
  `adjustment_out`) and rejects operational and retired system-owned kinds
  (including unlinked `expense`) with `422`.
- Database triggers guarantee every journal entry has at least two lines and
  `SUM(debit) = SUM(credit)` on commit (`DEFERRABLE INITIALLY DEFERRED`).

## The ledger is append-only

Triggers reject `UPDATE` and `DELETE` on `ledger_accounts`, `journal_entries`,
`journal_lines`, and `ledger_allocations`, matching `stock_movements`. Mistakes
are corrected with compensating entries; a reversal uses `entry_type =
'reversal'`, a unique non-self `reverses_entry_id` (enforced by
`journal_entries_not_self_reversal`), and `line_kind = 'reversal_leg'` on every
line, which a commit-time trigger checks to exactly mirror the reversed entry.
Wallets and methods use `ON DELETE RESTRICT` plus soft deactivation (`is_active`).

## Charging a sale

`POST /sales/{id}/complete` accepts upfront `payments` plus an optional
`on_account` portion that sum to the server-computed total:

- **Anonymous walk-in sale**: posts directly `Dr Wallet(cash_leg) / Cr SalesRevenue(revenue_leg)` in one `sale_completion` journal entry.
- **Registered customer sale (Option A)**: posts `Dr CustomerAR(charge)` for the
  full sale total (`Cr SalesRevenue(revenue_leg)`), plus for each upfront tender
  `Dr Wallet(cash_leg) / Cr CustomerAR(payment)` linked via `counterpart_line_id`
  and allocated (`ledger_allocations`) to the sale's `charge` line. Any
  remaining debt automatically consumes oldest-first unapplied customer credit.

A rejected completion rolls back completely: the sale stays `draft` with no
stock movement and no journal entry.

## Refunding a sale or purchase

A completed sale or purchase is never mutated: returns create a `credit_notes`
or `purchase_returns` document and one balanced journal entry:

- Open debt on the originating document is cancelled first via
  `return_credit -> charge` allocation.
- Any paid surplus above open debt follows `surplus_mode`:
  - `wallet_refund`: posts `return_refund` on the party sub-ledger paired 1:1
    with `cash_leg` on the original tenders (proportional in integer cents with
    largest remainders across each tender's remaining refundable capacity —
    covering both upfront payments and later allocated drawer receipts/payments),
    and allocates `return_credit -> return_refund` inside the same entry.
  - `customer_credit` / `supplier_credit`: leaves the unallocated remainder of
    `return_credit` as usable credit on the party's sub-ledger account.

## Operational payments read API

Every operational cash event (`sale_payment`, `purchase_payment`,
`customer_receipt`, `supplier_payment`, `credit_note_refund`,
`purchase_return_refund`, `customer_credit_refund`, `supplier_credit_refund`,
and `expense_payment` written by the Expenses module) persists a unified header
in `payments` (with its sequential `doc_number` formatted as `PAY-`/`PAG-`) and
one row per cash tender in `payment_tenders`. Manual wallet movements
(`adjustment_in`, `adjustment_out`) and zero-cash/100%-on-account documents
never create a `payments` row.

- **`GET /api/v1/payments`** returns a paginated list (`items`, `total`,
  `limit`, `offset`) ordered newest first (`created_at DESC, id DESC`). It
  supports optional filters:
  - `kind`: one of the 9 `OperationalPaymentKind` values
  - `direction`: `inflow` or `outflow`
  - `wallet_id`: payments with at least one tender targeting this wallet
  - `payment_method_id`: payments with at least one tender using this method
  - `customer_id` / `supplier_id`: counterparty filter
  - `from` / `to`: inclusive RFC 3339 timestamp bounds on `created_at`
  - `q`: case- and accent-insensitive, word-order-insensitive search across
    `doc_number` (raw or `PAY-`/`PAG-` prefixed), tender `reference_number`,
    tender or payment `note`, customer name, and supplier name; whitespace
    splits the box into words, every word must match somewhere in those fields
    in any order, and `%`, `_` and `\` are literal text, never wildcards (a
    blank box means no filter)
  - `limit` (default 50, clamped to 1..=200) and `offset` (default 0, clamped >= 0)
- **`GET /api/v1/payments/{id}`** returns the full payment header
  (`journal_entry_id`, counterparty, linked document ID and `doc_number` —
  including `expense_id` and `expense_doc_number` for `expense_payment` —
  reversal metadata `is_reversed`, `reversal_entry_id`, `reversed_at`,
  `reversal_reason`, `operator`) plus its ordered `tenders[]` (`line_no ASC`).
  List items (`GET /api/v1/payments`) expose the same linked-document and
  reversal metadata fields.
- **`POST /api/v1/payments/{id}/reverse`** posts an auditable 1:1 mirrored
  contra-entry (`entry_type = 'reversal'`, `reverses_entry_id =
  payment.journal_entry_id`) and returns `200 OK` with the updated
  `OperationalPaymentDetailResponse`.
  - **Roles**: both `owner` and `manager` (`401` without a session).
  - **Request body** (`ReversePaymentRequest`): required non-blank `reason`
    (trimmed, 1..=500 chars; `422` if blank or oversized) and optional
    `idempotency_key` (trimmed, 1..=100 chars; `422` if blank or oversized).
  - **Allowed kinds**: standalone counterparty payments and documented expense
    payments (`customer_receipt`, `customer_credit_refund`, `supplier_payment`,
    `supplier_credit_refund`, `expense_payment`). Document-coupled kinds are
    rejected with `409 Conflict` (`sale_payment` / `purchase_payment` must be
    corrected via credit notes / purchase returns; `credit_note_refund` /
    `purchase_return_refund` must be reversed via their parent credit note /
    purchase return).
  - **Expense payments**: reverses the `payment` entry (locking
    `EXPENSES_PAYABLE_ACCOUNT_ID`), reopening the expense balance by lowering
    `paid_total`/raising `outstanding_total` and unblocking void when no active
    payments remain. The downstream credit-refund and return-tender guards apply
    to customer/supplier payments only.
  - **Concurrency & idempotency**: acquires the counterparty AR/AP or
    `expenses_payable` account advisory lock (`SET LOCAL lock_timeout = '5s'`,
    returning `409` if busy) before checking idempotency, safety guards, and
    locking the target journal entry `FOR UPDATE`. Re-sending the same `idempotency_key` and `reason`
    returns `200 OK` with the already-reversed payment without creating a
    duplicate entry; reusing the key with a different `reason`, or reversing an
    already-reversed payment without a matching key, returns `409 Conflict`.
  - **Accounting & safety guards** (for `customer_receipt` and
    `supplier_payment`):
    - Rejects with `409 Conflict` if any active (non-reversed) `credit_refund`
      entry allocated credit from this payment (reverse the credit refund
      first).
    - Rejects with `409 Conflict` if excluding this payment would leave active
      allocated paid tenders on any affected sale or purchase below active
      return wallet refunds on the same `(wallet, payment_method)` tender
      (reverse the return first).
  - **Wallet balance policy**: matches OrganoX's ledger-wide rule — wallet
    balances may go negative, so no wallet-balance floor is imposed on
    reversals.
- **`GET /api/v1/wallets/{id}/movements`** left-joins `payment_tenders`,
  `payments`, and `reverses_entry_id` onto `journal_lines.id`, exposing
  distinct `reversal_in` / `reversal_out` movement kinds alongside optional
  `payment_id`, `payment_doc_number`, `expense_id`, and `reference_number` on
  operational and reversal movements while returning `null` for manual
  movements (`wallet_adjustment`) and legacy baseline rows lacking a `payments`
  header. `expense_id` resolves through the reversed entry so movements linked
  to an expense accrual, payment, or reversal can be drilled down to the
  `EXP-XXXXXX` document.

Authorization matches all operational routes: any authenticated session
(`owner` or `manager`) is permitted; unauthenticated requests receive `401`.

## API

| Method | Route | What it does |
|---|---|---|
| GET | `/api/v1/payments` | Paginated operational payments list, newest first, with `kind`, `direction`, `wallet_id`, `payment_method_id`, `customer_id`, `supplier_id`, `from`, `to`, `q`, `limit`, `offset` filters and reversal metadata |
| GET | `/api/v1/payments/{id}` | Full operational payment detail with `journal_entry_id`, linked document summary, reversal metadata, `operator`, and ordered `tenders[]` |
| POST | `/api/v1/payments/{id}/reverse` | Reverse a standalone operational payment or documented expense payment (`customer_receipt`, `customer_credit_refund`, `supplier_payment`, `supplier_credit_refund`, `expense_payment`) via a contra-entry (`200` reversed/replay, `404` missing, `409` document-coupled / already reversed / idempotency conflict / active downstream refund or return conflict / busy account, `422` invalid reason or key) |
| GET | `/api/v1/wallets` | Wallets with their derived balance |
| POST | `/api/v1/wallets` | Create a wallet (and its `wallet` ledger account) |
| GET | `/api/v1/wallets/{id}` | One wallet with its derived balance |
| PATCH | `/api/v1/wallets/{id}` | Rename or (de)activate |
| GET | `/api/v1/wallets/{id}/movements?limit=&before_id=` | Recent wallet movements, newest first (`limit` 1..=200, default 50); ordered by `(seq DESC, line_no DESC)` with `reversal_in`/`reversal_out` kinds, `operator: ActorRef \| null`, and optional `payment_id`, `payment_doc_number`, `expense_id`, `reference_number` |
| POST | `/api/v1/wallets/{id}/movements` | Record a manual `adjustment_in` or `adjustment_out` (`expense` is rejected with `422`; record expenses in the Expenses module) |
| GET | `/api/v1/payment-methods?include_inactive=` | Methods with their target wallet and active state |
| POST | `/api/v1/payment-methods` | Create a method |
| PATCH | `/api/v1/payment-methods/{id}` | Rename, re-point or (de)activate |
| GET | `/api/v1/ledger/trial-balance` | Owner-only (`can_view_trial_balance`; a manager gets `403`) global trial balance aggregated by ledger account kind, proving `total_debit == total_credit` |

`GET /wallets/{id}/movements` pages by cursor (`before_id`); unknown query
parameters on that route are rejected with `400`. `include_inactive=true` is
for settings; the POS requests only active methods pointing at active wallets.

## UI

- `/operations/payments` lists every operational payment with `kind`,
  direction, wallet, amount, `doc_number`, linked document (`EXP-XXXXXX`
  included), and reversal metadata; selecting a row opens the detail drawer
  with its tenders and a **Reverse** action for active standalone account
  payments and `expense_payment` rows (`customer_receipt`,
  `customer_credit_refund`, `supplier_payment`, `supplier_credit_refund`,
  `expense_payment`). Document-coupled payments show a pointer to their parent
  document instead. Reversals require a reason and refresh the list and detail
  drawer.
- `/settings/payments` wallet sheets expose **Quick Expense** for active wallets
  with active methods, creating an immediately-paid `EXP-XXXXXX` expense via
  `POST /api/v1/expenses`; wallet movements linked to an expense open the
  shared `EXP-XXXXXX` document detail dialog.

## What is missing

- **Transfers between wallets**: moving cash to the bank (expressible in one
  balanced journal entry, no HTTP endpoint yet).
- **Fiscal numbering**: credit notes are recorded without external fiscal
  numbering.
- **Cash shift / register close**: no opening/closing count reconciliation yet.
- **Multi-currency**: one implicit currency, no exchange rates.
- **Statements export**: movements are listed, not exported.
