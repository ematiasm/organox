---
title: Payroll
owner: TBD
sources:
  - src/payroll/**
  - src/payments/**
  - src/ledger/**
  - src/auth/model.rs
  - src/auth/extract.rs
  - src/expenses/**
  - migrations/0007_payroll_enum.sql
  - migrations/0008_payroll.sql
verified: a8318dd
status: current
---

# Payroll

## The idea

Payroll is the owner-only module for recording employee compensation. Each
settlement is an immutable document numbered `PAY-XXXXXX` with a base amount
plus manual additions and deductions, and a double-entry liability that can be
settled with salary advances, upfront tenders, or later payments.

- **Employees are `users`.** A `payroll_profiles` row links 1:1 to an existing
  `users` row and owns one `employee_ap` ledger account; there is no separate
  `employees` table and no `customer_id` link. See
  [data-model.md](data-model.md) for columns and [payments.md](payments.md) for
  wallets and the shared operational ledger.
- **Separate from Customers and Expenses.** Payroll never touches `customers`,
  `customer_ar`, `supplier_ap`, `expenses`, or `expense_payable`. It has its
  own `PAY-XXXXXX` sequence, control account (`payroll_expenses`), and
  per-employee sub-ledger accounts.
- **No tax engine.** A settlement's net total is `base_amount +
  additions_total - deductions_total`; every adjustment is an explicit manual
  item (`addition` or `deduction`) with a label and positive amount.
- **Owner-only confidential data.** Every `/api/v1/payroll/*` endpoint requires
  `Role::can_manage_payroll` through `AuthUser::require_payroll_access`; a
  `manager` receives `403`. Shared cash surfaces stay usable for managers but
  redact employee identity, payroll links, and payroll notes (see
  [Salary confidentiality](#salary-confidentiality-and-shared-surfaces)).
- **Consolidated outflows integration.** The Payroll block and
  `consolidated.payroll_total` are part of the owner-only
  `GET /api/v1/expenses/summary` snapshot (see
  [expenses.md](expenses.md) and
  [Consolidated outflows summary](#consolidated-outflows-summary)).

## Payroll profiles

A payroll profile is created over an existing user account; `POST
/api/v1/payroll/profiles` also creates the profile's `employee_ap` ledger
account in the same transaction (`src/payroll/repository.rs:create_profile`).
Profile creation is race-safe: a concurrent duplicate inserts the profile
constraint conflict and rolls back its ledger account.

| Rule | Behavior |
|---|---|
| User link | `user_id UNIQUE REFERENCES users(id) ON DELETE RESTRICT`; one profile per user |
| Employee account | `ledger_account_id UNIQUE REFERENCES ledger_accounts(id) ON DELETE RESTRICT`, kind `employee_ap` (credit normal, no code) |
| Pay frequency | `pay_frequency` is `monthly`, `biweekly`, `weekly`, or `daily` |
| Base salary | `base_salary >= 0`, at most two decimals, bounded by `MAX_AMOUNT` |
| Hire date | Optional `hire_date`; tri-state `PATCH` (omitted unchanged, explicit `null` clears) |
| Active flag | `is_active` defaults `true`; toggles through `PATCH`; independent from `users.is_active` |
| Note | Optional; trimmed, blank normalizes to `null`, at most 500 characters |
| Immutability | A trigger forbids `DELETE` and rejects changes to `id`, `user_id`, `ledger_account_id`, and `created_at`; only mutable profile fields change |

The profile `is_active` flag is independent from `users.is_active` in both
directions: a deactivated login user can still keep an active payroll profile
and receive a settlement, and reactivating a profile does not require an active
user. Creating a new settlement requires an active profile (`422`,
`PayrollError::ProfileInactive`, checked in
`src/payroll/repository.rs:create_settlement_inner`). There is no delete
endpoint; deactivation preserves every historical settlement and payment.

`GET /api/v1/payroll/profiles` lists active profiles first, supports
`include_inactive=true`, and searches display name, username, and email. The
profile detail includes derived employee balances
(`accrued_total`, `paid_total`, `allocated_total`, `payable_balance`,
`advance_credit`, `net_balance`) read from `ledger_employee_balances`.

## Ledger model

Payroll uses the unified double-entry sub-ledger from
[ADR 0015](adr/0015-unified-double-entry-sub-ledger.md). Migration
`migrations/0007_payroll_enum.sql` adds the enum labels `'employee_ap'` to
`ledger_account_kind` and `'payroll'` to `journal_entry_type` in their own
enum-only migration before `migrations/0008_payroll.sql` uses them.

- **System control account.** Migration 0008 seeds `payroll_expenses`
  (`00000000-0000-4000-8000-000000000006`, `kind = 'expense'`,
  `normal_side = 'debit'`, `PAYROLL_EXPENSES_ACCOUNT_ID` in
  `src/ledger/model.rs`).
- **Employee sub-ledger account.** Every payroll profile owns a 1:1
  `employee_ap` account (credit normal, `code IS NULL`). `ledger_accounts`
  constraints require `employee_ap` to be credit-normal with no code; a
  trigger validates the profile's `ledger_account_id` kind through
  `entity_ledger_account_matches_kind('employee_ap')`.
- **Employee balance view.** `ledger_employee_balances` is the single source
  for per-profile employee balances:

| Column | Meaning |
|---|---|
| `accrued_total` | Sum of non-reversed `employee_ap` `charge` credits (period payroll accruals) |
| `paid_total` | Sum of non-reversed `employee_ap` `payment` debits (real cash advances and payments) |
| `allocated_total` | Sum of active `ledger_allocations` from `payment` lines to `charge` lines on the same employee account, excluding allocations whose source or target entry is reversed |
| `payable_balance` | `accrued_total - allocated_total` (open salary owed to the employee) |
| `advance_credit` | `paid_total - allocated_total` (cash paid ahead of accruals, available to apply to future settlements) |
| `net_balance` | `accrued_total - paid_total` (positive when the business owes the employee; negative when the employee holds advance credit) |

- **Settlement balance view.** `ledger_payroll_settlement_balances` is the
  single source for each settlement's derived lifecycle status (`pending`,
  `partial`, `paid`, `voided`), `paid_total`, `outstanding_total`, and
  `is_voided`. `paid_total` sums active `ledger_allocations` targeting the
  accrual's `employee_ap` `charge` line; both `paid_total` and
  `outstanding_total` are zero when the settlement is voided.

### Accrual and payment postings

Creating a settlement posts one `entry_type = 'payroll'` accrual entry with
`payroll_settlement_id` set (`journal_entries_one_per_payroll_settlement`
allows one accrual per settlement):

1. `DEBIT payroll_expenses` (`line_kind = expense_leg`).
2. `CREDIT employee_ap` (`line_kind = charge`) on the settlement profile's
   account.

Settlement payments and profile-level advances/payments are `employee_payment`
headers in `payments` (`direction = 'outflow'`) backed by an
`entry_type = 'payment'` journal entry:

1. Per cash tender, `CREDIT wallet` (`line_kind = cash_leg`,
   `payment_method_id` set).
2. Per cash tender, `DEBIT employee_ap` (`line_kind = payment`,
   `counterpart_line_id` pointing at the matching wallet `cash_leg`).
3. `ledger_allocations` link each `payment` line to the target settlement's
   `charge` line on the same employee account (`payment -> charge`; the
   `employee_ap` allocation rule mirrors `supplier_ap` without a cross-document
   check).

`journal_lines_validate_before_insert` restricts `employee_ap` to `charge`
credits without `counterpart_line_id`, `payment` debits with a same-entry
wallet counterpart, and reversal legs. It also pins a `payroll` accrual's
`expense_leg` to `payroll_expenses` and its `charge` to the settlement
profile's `employee_ap` account, and pins a settlement-directed payment entry
to that profile's account. `payments_validate_before_insert` verifies the
`employee_payment` entry type, settlement/profile ownership, and the presence
of an `employee_ap` `payment` line for the profile on the backing entry.

`journal_entries` carries `payroll_settlement_id` alongside the five earlier
document FKs: `journal_entries_single_source` allows at most one source,
`entry_type = 'payroll'` requires `payroll_settlement_id` and no other
document, and `entry_type = 'payment'` allows `payroll_settlement_id` either
`NULL` (profile advance/on-account) or set (settlement-directed payment).
`payments` carries `payroll_profile_id` and `payroll_settlement_id`, with
`payments_single_party` across `(customer_id, supplier_id, payroll_profile_id)`
and `payments_single_document` across all six document columns.
`employee_payment` requires `payroll_profile_id NOT NULL`, `customer_id` and
`supplier_id` `NULL`, and no sale/purchase/return/credit-note/expense link; it
may target a settlement (`payroll_settlement_id` non-null) or remain an
unlinked advance/on-account payment.

## Lifecycle

### Settlement document and metadata

A payroll settlement records `doc_number` (`PAY-XXXXXX`, zero-padded to six
digits in both locales, assigned at creation from
`payroll_settlements_doc_number_seq`), `payroll_profile_id`, `period_start <=
period_end`, `settlement_date` (defaults to the store's business today), optional
`due_date >= settlement_date`, `base_amount >= 0` (defaults to the profile
`base_salary` when omitted), `additions_total >= 0`, `deductions_total >= 0`,
`net_total > 0` equal to `base_amount + additions_total - deductions_total`,
optional `note`, optional `idempotency_key`, `created_by`, and timestamps.

- **Append-only manual items.** `payroll_settlement_items` rows carry
  `position` (`>= 0`, unique per settlement), `kind` (`addition` or
  `deduction`), non-blank `label` (at most 200 characters), and positive
  `amount` (at most two decimals). The items table forbids `UPDATE` and
  `DELETE`; a deferred constraint trigger
  (`payroll_settlements_items_match_totals`) ensures item sums match the header
  `additions_total`/`deductions_total` at commit.
- **Immutable after creation.** The
  `payroll_settlements_prevent_delete_or_immutable_update` trigger forbids
  `DELETE` and rejects updates to `id`, `doc_number`, `payroll_profile_id`,
  `period_start`, `period_end`, `settlement_date`, `base_amount`,
  `additions_total`, `deductions_total`, `net_total`, `idempotency_key`,
  `created_by`, and `created_at`. Only `due_date`, `note`, and `updated_at` may
  change; `PATCH /api/v1/payroll/settlements/{id}` updates `due_date` and
  `note` tri-state (omitted unchanged, explicit `null` clears) and rejects a
  voided settlement with `409 Conflict`.

### Derived status

Status is never stored on `payroll_settlements`. It is derived from
`ledger_payroll_settlement_balances` as `pending`, `partial`, `paid`, or
`voided`:

```mermaid
stateDiagram-v2
    [*] --> pending: create accrual (net_total > 0, no advances or tenders)
    [*] --> partial: create with advances and/or tenders < net_total
    [*] --> paid: create with advances and/or tenders = net_total
    pending --> partial: apply advances or pay part of outstanding_total
    pending --> paid: apply or pay full outstanding_total
    partial --> partial: apply or pay part of remaining balance, or reverse one of several payments
    partial --> paid: apply or pay remaining outstanding_total
    partial --> pending: reverse sole or last active payment (paid_total = 0)
    paid --> partial: reverse one of several payments
    paid --> pending: reverse sole or last payment (paid_total = 0)
    pending --> voided: owner void
    partial --> voided: owner void (allocated cash becomes available advance credit)
    paid --> voided: owner void (all paid cash becomes available advance credit)
```

Voiding is accrual-only and available from any non-voided state; reversing an
active `employee_payment` can reopen a non-voided settlement balance. A
settlement is overdue when it has a `due_date`, is not voided,
`outstanding_total > 0`, and `due_date` is before the business date. Settlement
list reads and the consolidated summary use the store's `business_today`
(`settings::repository::business_today`).

### Advances, upfront tenders, and later payments

- **Create settlement.** `POST /api/v1/payroll/settlements` accepts optional
  `apply_advances` (default `true`), optional upfront `tenders` (at most 20),
  manual `items`, `note`, and `idempotency_key`. When `apply_advances` is set,
  unallocated `employee_ap` advance lines are applied FIFO oldest first
  (`posted_at ASC, id ASC, line_no ASC`) up to `net_total`; upfront tenders may
  not exceed the remaining balance after applied advances. A `201` response
  creates the settlement; an identical idempotent replay returns `200`, and a
  different payload with the same key returns `409`.
- **Record an advance or on-account payment.**
  `POST /api/v1/payroll/profiles/{id}/payments` posts an `employee_payment`
  with 1..=20 split tenders from active payment methods, optional `note`, and
  optional `idempotency_key`. `apply_to_open_settlements` defaults `false` for
  a pure advance; when `true`, payment lines are allocated FIFO across the
  profile's non-voided open settlements (`settlement_date ASC, created_at ASC,
  id ASC`), and any surplus remains available `advance_credit`.
- **Pay a settlement.**
  `POST /api/v1/payroll/settlements/{id}/payments` accepts `apply_advances`
  (default `false`), 0..=20 split tenders, optional `note`, and optional
  `idempotency_key`. At least one of `apply_advances` or tenders is required;
  available advance credit is applied FIFO before tenders, and tenders may not
  exceed the remaining balance after advances. Paying a voided or already fully
  paid settlement returns `409`; applying advances with no available credit and
  no tenders returns `422`. An idempotency key requires at least one tender.
- **Concurrency and lock order.** Payroll writes lock `employee_ap` and every
  touched wallet account in ascending account-id order after `SET LOCAL
  lock_timeout = '5s'`; a busy account returns `409 Conflict`. Settlement
  payment and void lock the settlement row `FOR UPDATE` after acquiring the
  account lock.

### Voids and reversals

- **Accrual-only void.** `POST /api/v1/payroll/settlements/{id}/void`
  (owner-only) requires a non-blank `reason` (at most 500 characters) and an
  optional `idempotency_key`, then posts a `reversal` entry against the
  settlement's `payroll` accrual entry. It never reverses real cash: wallet
  balances are untouched, and because `ledger_allocations` targeting a reversed
  entry are ignored by `ledger_payroll_settlement_balances` and
  `ledger_employee_balances`, any payment or advance already allocated to the
  voided settlement automatically returns to available `advance_credit` on
  `employee_ap`. Re-voiding returns `409`; the same idempotency key and reason
  replays `200`.
- **Owner-only employee payment reversal.** `POST
  /api/v1/payments/{id}/reverse` accepts `employee_payment` (in addition to
  the standalone counterparty and expense payments). Only `owner` may reverse
  an `employee_payment`: a `manager` receives `403 Forbidden` before any lock
  or mutation runs (`ensure_payment_reversal_allowed`). The reversal acquires
  the profile's `employee_ap` advisory lock plus every wallet account touched
  by its tenders in ascending account-id order, posts the exact mirrored
  contra-entry, and returns `200` with the updated operational payment detail.
  Reversing an active payment lowers `paid_total` and reopens affected
  settlement balances by lowering their `paid_total`, while reducing available
  `advance_credit` by any unallocated portion of the payment. Reversal requires the
  same non-blank `reason` (at most 500 characters) and optional
  `idempotency_key` as other operational reversals; `409` covers already
  reversed, idempotency conflict, and busy account.

## Salary confidentiality and shared surfaces

Payroll data is owner-only by capability, not page-only. The shared surfaces
that managers already use keep real cash totals and wallet balances while
removing payroll identity and links:

| Surface | Manager sees | Redacted for manager |
|---|---|---|
| `GET /api/v1/payments` | Real payment amount, direction, wallet/method names, tender amounts, payment header id/doc number, operator, reversal state | `payroll_profile_id`, `employee_name`, `payroll_settlement_id`, `payroll_settlement_doc_number`, `note`, `reversal_reason`, tender `reference_number` and `note` on `employee_payment` rows |
| `GET /api/v1/payments/{id}` | Same real amounts/tenders/operator/reversal metadata | Same payroll fields and notes on `employee_payment` detail, including every tender's `reference_number` and `note` |
| `GET /api/v1/payments?...&q=` | Matching on non-payroll fields (payment `doc_number`, customer/supplier names, other kinds' notes/tenders) | Search over `employee_name`, settlement `PAY-XXXXXX`/`doc_number`, payment `note`, and tender reference/note is omitted for `employee_payment`, blocking search side-channels |
| `GET /api/v1/wallets/{id}/movements` | Real `amount`, `signed_amount`, and derived wallet balance; payment header link stays as for other operational payments | On `employee_payment` rows and their reversals: `employee_name`, `payroll_profile_id`, `payroll_settlement_id`, `payroll_settlement_doc_number`, `reference_number`, and `note` are `null` |
| `POST /api/v1/payments/{id}/reverse` | Can still reverse other allowed standalone/expense payments | `employee_payment` reversal is owner-only (`403`) |
| `/operations/payroll` UI | — | Nav item is hidden (`ownerOnly: true` in `app-shell.svelte`); the route loader sets `canManage = user.role === 'owner'`, skips all payroll loads for managers, and the page renders the owner-only notice |

Owners see the full employee identity, `PAY-XXXXXX` settlement links, payroll
notes, and drill-down from operational payments and wallet movements to the
settlement drawer. Frontend guards (`isPayrollPaymentRedacted`,
`isPayrollWalletMovementRedacted`, `payrollPaymentHref`,
`resolveWalletMovementPayrollSource`) never render a redacted payload's
employee identity or link even if a value arrived, and hide the reversal
action from managers.

## Consolidated outflows summary

`GET /api/v1/expenses/summary` remains owner-only and runs inside one
`REPEATABLE READ READ ONLY` transaction (`src/expenses/repository.rs`:
`get_expenses_summary`) so every block reads the same snapshot and the same
`business_today`. Migration 0008 adds a third payroll read without modifying
the operating-expenses or purchases blocks:

- **`payroll` block** — non-voided `payroll_settlements` whose
  `settlement_date` falls within the inclusive `date_from`/`date_to` bounds
  (bounds open when omitted): `settlement_count`, `accrued_total` (`SUM
  net_total`), `paid_total`, `pending_total` (`SUM outstanding_total`),
  `overdue_total`, and `overdue_count` (open with `due_date` not null and
  `due_date < business_today`), plus `unallocated_advances_total`, the current
  sum of `advance_credit` across all employee accounts (not restricted to the
  date window).
- **`consolidated` block** — adds `payroll_total = payroll.accrued_total` and
  `total_outflows = operating_expenses_total +
  merchandise_purchases_net_total + payroll_total`.

An inverted range (`date_from > date_to`) still returns `422`. Voided
settlements are excluded from the payroll block; the full summary layout is in
[expenses.md](expenses.md#consolidated-outflows-summary).

## RBAC

Authorization is defined by `Role` methods in `src/auth/model.rs` and
`AuthUser` extractors in `src/auth/extract.rs`:

| Capability method | Extractor | Role | Endpoints |
|---|---|---|---|
| `can_manage_payroll` | `require_payroll_access` | `owner` only | Every `/api/v1/payroll/*` route; `POST /api/v1/payments/{id}/reverse` when the target kind is `employee_payment` |
| `can_view_expenses_summary` | `require_expenses_summary_access` | `owner` only | `GET /api/v1/expenses/summary` (includes the payroll block and consolidated payroll total) |
| Any authenticated role | `AuthUser` | `owner`, `manager` | Shared reads `GET /api/v1/payments`, `GET /api/v1/payments/{id}`, `GET /api/v1/wallets/{id}/movements` (manager redaction applies to payroll rows), and reversals of non-payroll allowed kinds |

Managers get `403 Forbidden` on every payroll route and on `employee_payment`
reversal; owner-only routes do not leak existence or counts.

## API

All routes live under `/api/v1` (`src/payroll/handlers.rs`, merged in
`src/routes.rs`):

| Method | Route | What it does |
|---|---|---|
| GET | `/payroll/profiles?include_inactive=&q=` | List payroll profiles, active first (`owner`-only) |
| POST | `/payroll/profiles` | Create a profile and its `employee_ap` account (`201`; `404` user, `409` profile already exists, `422` invalid) |
| GET | `/payroll/profiles/{id}` | Profile detail with derived employee balances (`404`) |
| PATCH | `/payroll/profiles/{id}` | Update `pay_frequency`, `base_salary`, tri-state `hire_date`/`note`, `is_active` (`200`; `404`, `422` empty patch/invalid) |
| GET | `/payroll/profiles/{id}/ledger?limit=&before_id=` | Employee sub-ledger `REPEATABLE READ READ ONLY` snapshot with derived balances and keyset entries (`limit` 1..=100, default 50; `404`, `422` unknown cursor) |
| POST | `/payroll/profiles/{id}/payments` | Record an advance/on-account `employee_payment` with 1..=20 split tenders, optional FIFO open-settlement allocation (`apply_to_open_settlements`, default `false`), note, and idempotency key (`201`, or `200` replay; `400` text bound, `404`, `409` idempotency/busy, `422`) |
| GET | `/payroll/settlements?payroll_profile_id=&status=&date_from=&date_to=&overdue_only=&q=&limit=&before_id=` | Keyset-paginated settlement list (`settlement_date DESC, created_at DESC, id DESC`; `limit` 1..=100, default 50; searches `PAY-XXXXXX`, employee name/username, note; `422` invalid range/cursor) |
| POST | `/payroll/settlements` | Create a settlement with manual `items`, optional `apply_advances` (default `true`), 0..=20 upfront tenders, note, and idempotency key (`201`, or `200` replay; `400` text bound, `404` profile, `409` idempotency/busy, `422` validation/tenders exceed) |
| GET | `/payroll/settlements/{id}` | Settlement detail with items, linked payments/tenders, allocations, and derived balances (`404`) |
| GET | `/payroll/settlements/{id}/pdf` | Owner-only settlement PDF (`a4` only; `ticket80` → `400`, manager → `403`); see [PDF documents](pdf-documents.md#endpoint-matrix) |
| PATCH | `/payroll/settlements/{id}` | Tri-state update of `due_date`/`note` (`200`; `404`, `409` voided, `422` empty patch/invalid/due date before settlement date) |
| POST | `/payroll/settlements/{id}/payments` | Apply available advance credit and/or 0..=20 split tenders to a settlement (`201`, or `200` advance-only/replay; `400` text bound, `404`, `409` voided/already paid/idempotency/busy, `422` empty action/no credit/method/tenders exceed) |
| POST | `/payroll/settlements/{id}/void` | Owner-only reversal of only the accrual entry, releasing allocated cash to advance credit (`200`, or `200` replay; `404`, `409` already voided/idempotency/busy, `422` invalid reason/key) |
| POST | `/payments/{id}/reverse` | Reverse an operational payment; `employee_payment` is owner-only (`403` for manager) and locks `employee_ap` plus wallets in sorted order (`200` reversed/replay, `404`, `409`, `422`) |
| GET | `/payments` · `GET /payments/{id}` | Shared operational payment reads with manager redaction on `employee_payment` rows |
| GET | `/wallets/{id}/movements` | Shared wallet movements with real amounts/balances and manager redaction of payroll linkage/notes |
| GET | `/expenses/summary` | Owner-only consolidated outflows summary including the `payroll` block and `consolidated.payroll_total` |

Payload bounds shared across payroll writes: at most 20 tenders, item labels up
to 200 characters, notes and void/reversal reasons up to 500 characters, and
idempotency keys trimmed to 1..=100 characters. Tender text over bounds returns
`400`; malformed monetary values or over-limit amounts return `422`.

## UI

- **`/operations/payroll`** (`frontend/src/routes/(app)/operations/payroll/`):
  owner-only workspace with a hidden navigation item for managers. The loader
  derives `canManage` from the session role and does not issue payroll requests
  for managers; managers see the owner-only notice instead of the workspace.
  - **Settlements** tab: search/filter bar (query, employee, status, overdue,
    date bounds), keyset Previous/Next pagination, and rows with `PAY-XXXXXX`,
    employee, period, settlement/due dates, net/paid/outstanding, and status.
    **New settlement** opens `payroll-settlement-create-dialog.svelte` with
    employee, pay period, base amount (defaults to profile salary), manual
    addition/deduction items, apply-advances toggle, and upfront split-tender
    preview.
  - **Settlement detail drawer** (`payroll-settlement-detail-drawer.svelte`,
    deep-linked with `?settlement=<id>`): breakdown, inline tri-state edit of
    `due_date`/`note`, payment history with tenders and allocations, apply
    advances and/or split tenders, owner-only **Reverse payment** via
    `ReversalDialog`, owner-only **Void settlement** with a warning that
    allocated cash returns to available advance credit rather than cash, and
    **Print** / **Download PDF** actions (`PdfActions`). The PDF endpoint is
    owner-only (`manager` → `403`), A4-only (`ticket80` → `400`), renders a
    void watermark when the settlement is voided, and includes the
    employer/employee signature block along with employee, period, dates,
    base plus additions/deductions, net/paid/outstanding, payments and
    allocations; see [PDF documents](pdf-documents.md).
  - **Employees** tab: search and active-only toggle, employee rows showing
    username, pay frequency, base salary, hire date, profile status, derived
    payable/advance/net balances, and actions to edit the profile, record an
    advance, or open the ledger. `payroll-profile-dialog.svelte` creates/edits
    profiles (user link, frequency, salary, hire date, note, active flag);
    `payroll-advance-dialog.svelte` records advances/on-account payments with
    split tenders and optional allocation to open settlements;
    `payroll-employee-ledger-drawer.svelte` shows employee KPIs, keyset ledger
    entries, and clickable `PAY-XXXXXX` links.
- **Expenses Summary tab** (`expense-summary-tab.svelte`): the owner-only
  summary shows the Payroll card (settlement count, accrued, paid, pending,
  overdue, unallocated advance credit) with a link to `/operations/payroll`,
  and the consolidated cards include `payroll_total` and `total_outflows`.
- **Shared payment and wallet surfaces** (`/operations/payments`,
  `/operations/payments/{id}`, `/settings/payments`): owners see
  `employee_payment` / `payroll_payment` rows with employee name, `PAY-XXXXXX`
  settlement link or advance link, and the owner-only reversal action; managers
  see a generic redacted payroll label, real amounts, no employee identity, no
  payroll link, and no reversal action. The shared `MovementDocumentDetail`
  reader opens a `PAY-XXXXXX` settlement detail only for owners.
