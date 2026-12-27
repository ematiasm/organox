---
title: Expenses
owner: TBD
sources:
  - src/expenses/**
  - src/payments/**
  - src/ledger/**
  - src/auth/model.rs
  - src/auth/extract.rs
  - migrations/0005_expenses_enum.sql
  - migrations/0006_expenses.sql
  - migrations/0007_payroll_enum.sql
  - migrations/0008_payroll.sql
verified: a8318dd
status: current
---

# Expenses

## The idea

Expenses is the dedicated module for recording every business outflow that is
not merchandise inventory. Each expense is an immutable document numbered
`EXP-XXXXXX` with a category, payee, supporting metadata, and a double-entry
liability that can be paid immediately, partially, or later.

- **Separate from merchandise Purchases.** `purchases` stays exclusively for
  merchandise (inventory, supplier costs, purchase orders, `purchases_cost`);
  `expenses` has its own `EXP-` sequence and ledger lifecycle.
- **Decoupled from Payroll.** Payroll is its own module over `users`
  (`payroll_profiles` / `payroll_expenses`; see [payroll.md](payroll.md)),
  never a special case of `expenses`.
- **Traceable, not note-only.** Unlike the retired unlinked manual wallet
  movement, every operational expense has a document number, category, and
  ledger accrual. See [data-model.md](data-model.md) for columns and
  [payments.md](payments.md) for wallets and operational payments.

## Expense categories

`expense_categories` is an owner-managed catalog (migration 0006):

| Rule | Behavior |
|---|---|
| Name | Trimmed, required, non-blank, at most 200 characters; control/format characters rejected (`src/expenses/validation.rs`) |
| Uniqueness | Case-insensitive and trim-insensitive via `expense_categories_name_lower_unique` on `lower(btrim(name))`; duplicates return `409 Conflict` |
| Deactivation | `is_active` toggles via `PATCH`; there is no delete endpoint and inactive categories remain on historical expenses |
| Seeded defaults | `Utilities`, `Rent`, `Maintenance`, `Taxes & Fees`, `Freight & Shipping`, `Supplies`, `Miscellaneous` |
| Pickers | `GET /api/v1/expense-categories` returns active categories only by default, ordered by lowercased name |
| Management | `?include_inactive=true` returns the full catalog and is owner-only (`403` for managers) |

An expense can only be created against an active category; payments do not
depend on category state, and editing an expense preserves its recorded
category even after that category is deactivated.

## Lifecycle

### Document fields and metadata

An expense records `doc_number` (`EXP-XXXXXX`, assigned at creation from
`expenses_doc_number_seq`), `category_id`, `payee_name`, `document_type`
(`invoice`, `receipt`, `ticket`, `tax_bill`, `other`), `description`,
`expense_date`, optional `external_reference`, optional `note`, optional
`due_date` (never before `expense_date`), `total > 0`, optional
`idempotency_key`, optional `supplier_id`, and `created_by`.

- **Optional supplier link is informational.** `supplier_id REFERENCES
  suppliers(id) ON DELETE RESTRICT` is a traceability tag; it never creates a
  `supplier_ap` charge and never pollutes supplier payables or aging.
- **No file attachments.** Supporting document metadata is text only.
- **Immutable after creation.** The `expenses_prevent_delete_or_immutable_update`
  trigger forbids `DELETE` and rejects updates to identity and financial
  columns; only `due_date`, `external_reference`, `note`, and `updated_at` can
  change. A voided expense rejects even those metadata edits with `409`.

### Derived status

Status is never stored on `expenses`. It is derived from the single-source SQL
view `ledger_expense_balances` (`migrations/0006_expenses.sql`) as
`pending`, `partial`, `paid`, or `voided`:

```mermaid
stateDiagram-v2
    [*] --> pending: create accrual (total > 0, no payments)
    [*] --> partial: create with upfront tenders < total
    [*] --> paid: create with upfront tenders = total
    pending --> partial: pay part of outstanding_total
    pending --> paid: pay full outstanding_total
    partial --> partial: pay part of remaining balance or reverse one of several payments
    partial --> paid: pay remaining outstanding_total
    partial --> pending: reverse last active payment (paid_total = 0)
    paid --> partial: reverse one of several payments (0 < paid_total < total)
    paid --> pending: reverse sole or last payment (paid_total = 0)
    pending --> voided: owner void (no active payments)
```

`paid_total` sums active (non-reversed) `ledger_allocations` targeting the
accrual's `expense_payable` `charge` line; `outstanding_total` is `total -
paid_total` (zero when voided); `is_voided` is true when a reversal entry
reverses the accrual entry. An overdue expense is one with a `due_date`,
`outstanding_total > 0`, and `due_date` before the reference day: list reads
use `CURRENT_DATE`, while the consolidated summary uses the store's
`business_today`.

### Ledger mechanics

#### Accrual and payment postings

The ledger adds account kind `expense_payable` (credit normal) in migration
0005 and seeds control account `expenses_payable`
(`00000000-0000-4000-8000-000000000005`) in migration 0006. Creating an
expense posts:

1. **Accrual entry** (`entry_type = 'expense'`, `expense_id` set): `DEBIT
   operating_expenses` (`line_kind = expense_leg`) / `CREDIT expenses_payable`
   (`line_kind = charge`). A partial unique index
   `journal_entries_one_per_expense` allows one accrual per expense.
2. **Upfront payment entry** (only when tenders are supplied):
   `entry_type = 'payment'` with `expense_id`, `payments.kind =
   'expense_payment'`, `payment_tenders`, and `ledger_allocations`
   (`payment -> charge`). Each tender posts `DEBIT expenses_payable`
   (`line_kind = payment`, `counterpart_line_id` to its wallet `cash_leg`) /
   `CREDIT wallet` (`line_kind = cash_leg`, `payment_method_id` set). The
   accrual and upfront payment commit in one transaction.

Later payments via `POST /api/v1/expenses/{id}/payments` post the same
`entry_type = 'payment'` structure as a separate journal entry and
`expense_payment`. Split tenders are accepted (at most 20); their sum may not
exceed `outstanding_total`. Accounts are locked in sorted ascending order
(`expenses_payable` plus each wallet account). Every `expense_payable`
allocation must link a `payment` line to a `charge` line whose journal entries
share the same `expense_id`.

Voiding (`POST /api/v1/expenses/{id}/void`, owner-only) posts a reversal entry
against the accrual. The database rejects it while any active payment allocation
targets the accrual's `charge` line; reverse the active payments first.

## Payment reversals and wallet drill-down

- **Reversals reopen the balance.** `POST /api/v1/payments/{id}/reverse`
  accepts `expense_payment` in addition to the standalone counterparty kinds.
  It locks `EXPENSES_PAYABLE_ACCOUNT_ID`, posts the mirrored contra-entry, and
  consequently lowers `paid_total`/raises `outstanding_total` and unblocks
  voiding when no active payments remain.
- **Manual unlinked expenses are retired.** `POST /api/v1/wallets/{id}/movements`
  now accepts only `adjustment_in` and `adjustment_out`; sending `expense`
  (plus every other system-owned kind) returns `422` with no ledger write.
- **Quick Expense.** On `/settings/payments`, an active wallet with at least one
  active payment method exposes **Quick Expense**
  (`wallet-quick-expense-dialog.svelte`). It calls `POST /api/v1/expenses` with
  a category, payee, description, document type, amount, date, optional
  reference/note, and one tender for the full amount using a method of that
  wallet, producing a real immediately-paid `EXP-XXXXXX`.
- **Drill-down.** `GET /api/v1/wallets/{id}/movements` exposes `expense_id`
  for movements belonging to an expense accrual, payment, or reversal (resolved
  through the reversed entry when needed). Wallet rows open the shared
  `MovementDocumentDetail` reader for the `EXP-XXXXXX`; operational payment
  list/detail responses expose `expense_id` and `expense_doc_number`, rendered
  as `EXP-XXXXXX` in the linked-document column and drawer.

## Consolidated outflows summary

`GET /api/v1/expenses/summary` (`owner`-only) runs in a `REPEATABLE READ READ
ONLY` transaction so every aggregate reads the same snapshot:

- **Operating expenses by category** (`expense_date` within inclusive
  `date_from`/`date_to` bounds; bounds open when omitted): voided expenses are
  excluded. Each category row carries `expense_count`, `accrued_total`
  (`total`), `paid_total`, `pending_total` (`outstanding_total`), and
  `overdue_total`/`overdue_count` (open with `due_date < business_today`, where
  `business_today` comes from the store timezone via
  `settings::repository::business_today`). Rows include inactive categories
  that still have expenses.
- **Merchandise purchases** read directly from completed `purchases` in the
  same date window on `purchase_date`, net of non-reversed `purchase_returns`.
  Returns are attributed to their parent completed purchase's `purchase_date`;
  draft purchases and reversed returns are excluded, so multiple active returns
  subtract from `net_total` without inflating `gross_total` or
  `purchase_count`.
- **Payroll** reads non-voided `payroll_settlements` in the same date window on
  `settlement_date` plus the current `unallocated_advances_total` from
  `ledger_employee_balances`. The `payroll` block carries `settlement_count`,
  `accrued_total` (`net_total`), `paid_total`, `pending_total`
  (`outstanding_total`), and `overdue_total`/`overdue_count` (open with
  `due_date < business_today`, using the same store business date), while
  `unallocated_advances_total` is the current sum of employee `advance_credit`
  across all profiles and is not narrowed by the date range. See
  [payroll.md](payroll.md#consolidated-outflows-summary).
- **Consolidated totals** add operating expenses (accrued total), merchandise
  purchases net total, and payroll (`payroll.accrued_total`) into
  `consolidated.payroll_total` and `consolidated.total_outflows` without
  modifying `purchases` or `operating_expenses`.
- An inverted range (`date_from > date_to`) returns `422`.

## RBAC

Authorization is defined by `Role` methods in `src/auth/model.rs` and
`AuthUser` extractors in `src/auth/extract.rs`:

| Capability method | Extractor | Role | Endpoints |
|---|---|---|---|
| `can_manage_expense_categories` | `require_expense_category_management` | `owner` only | `POST`/`PATCH /expense-categories*`; `GET /expense-categories?include_inactive=true` |
| `can_void_expenses` | `require_expense_void` | `owner` only | `POST /expenses/{id}/void` |
| `can_view_expenses_summary` | `require_expenses_summary_access` | `owner` only | `GET /expenses/summary` |
| Any authenticated role | `AuthUser` | `owner`, `manager` | `GET /expense-categories` (active), `GET/POST /expenses`, `GET/PATCH /expenses/{id}`, `POST /expenses/{id}/payments` |

Managers get `403 Forbidden` on owner-only routes and can still create, list,
read, pay, and edit allowed metadata on expenses and post Quick Expenses.

## API

All routes live under `/api/v1` (`src/expenses/handlers.rs`, merged in
`src/routes.rs`):

| Method | Route | What it does |
|---|---|---|
| GET | `/expense-categories?include_inactive=` | List categories (active only by default; `include_inactive=true` is owner-only) |
| POST | `/expense-categories` | Create category (`201`, owner-only, `409` on duplicate name, `422` invalid) |
| PATCH | `/expense-categories/{id}` | Rename and/or toggle `is_active` (owner-only, `404`, `409`, `422`) |
| GET | `/expenses` | Keyset-paginated list (`expense_date DESC, id DESC`; filters `q`, `category_id`, `supplier_id`, `status`, `overdue`, `date_from`, `date_to`, `limit` 1..=100 default 50, `before_id`) |
| POST | `/expenses` | Create expense with optional upfront tenders (`201`, or `200` on idempotent replay; `404` supplier, `409` idempotency conflict, `422` validation/inactive category/method/tenders over total) |
| GET | `/expenses/{id}` | Expense detail with derived balances and ordered operational payments |
| PATCH | `/expenses/{id}` | Tri-state update of `due_date`, `external_reference`, `note` (`204`; `409` voided, `422` empty patch/invalid/due date before expense date) |
| POST | `/expenses/{id}/payments` | Partial/full/split payment (`201`, or `200` idempotent replay; `409` voided/already paid/idempotency conflict, `422` invalid or over remaining balance) |
| POST | `/expenses/{id}/void` | Owner-only reversal of accrual (`200`; `403`, `409` already voided/active payments/idempotency conflict, `422` invalid reason/key) |
| GET | `/expenses/summary?date_from=&date_to=` | Owner-only consolidated outflows summary (`403`, `422` inverted range) |

Create and pay accept up to 20 tenders; optional `idempotency_key` is trimmed,
1..=100 characters, and replays only on an identical normalized payload.

## UI

- **`/operations/expenses`** (`frontend/src/routes/(app)/operations/expenses/`):
  - **Expenses** tab: owner-independent workspace with KPI cards (accrued,
    paid, pending, overdue from visible rows), search/filter bar (query,
    category, status, overdue, date bounds), keyset Previous/Next pagination,
    rows showing `EXP-XXXXXX`, expense date plus due-date overdue badge,
    category, payee and optional supplier badge, total/paid/outstanding and
    status. **New expense** opens `expense-create-dialog.svelte` with pay-later
    or upfront split-tender modes.
  - **Detail drawer** (`expense-detail-drawer.svelte`): summary, metadata with
    inline tri-state edit, deferred/split payment form (with idempotency),
    payment history with per-payment **Reverse** via `ReversalDialog`, and
    owner-only **Void** with blocker hint when active payments exist.
  - **Categories** tab (owner-only): rename, create, deactivate/reactivate, and
    a show-inactive toggle.
  - **Summary** tab (owner-only, `expense-summary-tab.svelte`): date range,
    consolidated outflows cards (including `payroll_total`), operating expenses
    by category, merchandise purchases net block, and the Payroll card with a
    link to `/operations/payroll`.
- **`/settings/payments`**: wallet sheet exposes **Quick Expense** for active
  wallets with active methods, plus `EXP-` drill-down on wallet movements.
- **`/operations/payments`**: linked-document column and detail drawer render
  `EXP-XXXXXX`; active `expense_payment` rows are reversible.
