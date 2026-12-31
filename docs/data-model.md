---
title: Data model
owner: TBD
sources:
  - README.md
  - migrations/0001_init.sql
  - migrations/0003_purchase_orders.sql
  - migrations/0004_purchase_order_conversion.sql
  - migrations/0005_expenses_enum.sql
  - migrations/0006_expenses.sql
  - migrations/0007_payroll_enum.sql
  - migrations/0008_payroll.sql
  - migrations/0009_business_profile_document_footer.sql
  - migrations/0010_debit_notes_enum.sql
  - migrations/0011_debit_notes.sql
  - migrations/0012_credit_note_line_reconciliation.sql
  - migrations/0015_stock_adjustments_enum.sql
  - migrations/0016_stock_adjustments.sql
  - migrations/0017_stock_movements_require_source.sql
  - docs/adr/0015-unified-double-entry-sub-ledger.md
  - docs/adr/0016-stock-adjustments-and-inventory-ledger-hardening.md
  - src/ledger/mod.rs
  - src/money.rs
  - src/catalog/service.rs
  - src/sales/service.rs
  - src/purchases/service.rs
  - src/purchase_orders/service.rs
  - src/customer_accounts/service.rs
  - src/supplier_accounts/service.rs
  - src/payments/service.rs
  - src/expenses/service.rs
  - src/payroll/service.rs
  - src/debit_notes/mod.rs
  - src/stock_adjustments/mod.rs
  - src/auth/service.rs
verified: 13ca126
status: current
---

# Data model

## How to read this document

The schema is 40 tables and 5 derived balance views in one Postgres database.
`migrations/0001_init.sql` is the single consolidated pre-production baseline
(including `product_groups.share_price`, the composite return line-item foreign
keys and ceiling triggers, the operational/ledger actor foreign keys, and the
unified operational payment tables `payments` and `payment_tenders`); later
schema changes are new numbered migrations, never edits to an applied migration.
`migrations/0003_purchase_orders.sql` adds stock maximums, preferred suppliers,
the order-supplier fallback setting, the purchase-order documents and their
1:1 link from purchases; `migrations/0004_purchase_order_conversion.sql` scopes
the manual open-draft uniqueness index to unlinked purchases.
`migrations/0005_expenses_enum.sql` adds the `expense_payable` ledger account
kind, and `migrations/0006_expenses.sql` seeds the fifth control account
`expenses_payable`, adds `expense_categories` and `expenses` (with sequence
`expenses_doc_number_seq`), links expenses into `journal_entries` and
`payments`, and adds the `ledger_expense_balances` view.
`migrations/0007_payroll_enum.sql` adds the `employee_ap` ledger account kind
and `payroll` journal entry type in their own enum-only migration, and
`migrations/0008_payroll.sql` seeds the sixth control account
`payroll_expenses`, adds `payroll_profiles`, `payroll_settlements` (with
sequence `payroll_settlements_doc_number_seq`), and append-only
`payroll_settlement_items`, links payroll into `journal_entries` and `payments`,
and adds the `ledger_payroll_settlement_balances` and `ledger_employee_balances`
views. `migrations/0010_debit_notes_enum.sql` adds the `debit_note` journal
entry type and `price_credit` journal line kind in their own enum-only
migration. `migrations/0011_debit_notes.sql` adds the four
`app_settings.unpaid_sale_price_update_*` columns, creates append-only
`debit_notes` and `debit_note_items` (with sequence `debit_notes_doc_number_seq`),
links debit notes into `journal_entries`, updates `ledger_party_balances` to
include `price_credit`, and replaces the credit-note ceiling triggers with
effective-price valuations. `migrations/0012_credit_note_line_reconciliation.sql`
adds `credit_note_items.line_total` and reconciles the effective-price line
ceiling and debit-note reversal guard. `migrations/0015_stock_adjustments_enum.sql`
appends the four adjustment `movement_reason` values and creates
`stock_adjustment_reason` and `stock_adjustment_direction`;
`migrations/0016_stock_adjustments.sql` adds `stock_adjustments` (with
`stock_adjustments_doc_number_seq`) and append-only `stock_adjustment_items`,
adds the generated stored `stock_movements.signed_quantity` column, adds the
fifth typed document FK `stock_movements.stock_adjustment_id`, and updates the
stock source constraints and triggers; `migrations/0017_stock_movements_require_source.sql`
adds the `NOT VALID` `stock_movements_require_document_source` check and guards
reversed adjustments against new items.

Three mechanisms enforce financial and operational integrity at the database
layer:

- **Append-only triggers** forbid `UPDATE` and `DELETE` with a `RAISE EXCEPTION`,
  so neither `stock_movements`, nor any row of the unified double-entry ledger
  (`ledger_accounts`, `journal_entries`, `journal_lines`, `ledger_allocations`),
  nor operational payment history (`payments`, `payment_tenders`), nor
  debit notes (`debit_notes`, `debit_note_items`), nor `stock_adjustment_items`
  can be rewritten. `stock_adjustments` headers are immutable except for one
  unreversed-to-reversed transition.
- **Double-entry balance & allocation triggers** enforce `SUM(debit) = SUM(credit)`
  with at least two lines per `journal_entries` row (`DEFERRABLE INITIALLY DEFERRED`),
  exact allocation ceilings, and full refund attribution inside Postgres.
- **Closed-document immutability** freezes a `sales` or `purchases` header and
  its line items the moment it leaves `draft`. Sale and purchase headers and
  lines also carry historical snapshots (`sales.customer_tax_id`,
  `sale_items.{product_name,sku,unit_code}`, `purchases.supplier_tax_id`,
  `purchase_items.{product_name,sku,unit_code}`): drafts read the live catalog
  and counterparty rows, completion refreshes and freezes the snapshots before
  the status flip, and closed reads use `CASE WHEN status = 'draft' THEN ...
  ELSE ... END` (never `COALESCE`) so a nullable `tax_id` or `sku` added later
  never leaks onto a closed document. Return documents copy the parent frozen
  line snapshots into `credit_note_items.{product_name,sku,unit_code}` and
  `purchase_return_items.{product_name,sku,unit_code}`, and their summaries
  expose the parent's frozen `customer_tax_id` / `supplier_tax_id` (never
  `COALESCE` with the live registry), keeping a `NULL` tax ID or SKU `NULL`.
  Completed sale and purchase headers also carry an optional completion
  `idempotency_key` (non-blank, completed-only, unique per document table when
  non-null) so a keyed completion retry replays the original result without a
  second stock or ledger write. Purchase orders (`purchase_orders` and
  `purchase_order_items`) have their own lifecycle: a draft is editable and
  discardable, confirmation freezes the supplier/line snapshots, total and
  `doc_number`, and a confirmed order can only move to `converted` or `cancelled`
  without changing those frozen fields; their lines are mutable only while the
  parent order is a draft. Expense documents (`expenses`) are created
  immutable: a trigger forbids `DELETE` and rejects any update to identity or
  financial columns, allowing only `due_date`, `external_reference`, `note`,
  and `updated_at` to change (`migrations/0006_expenses.sql`). Payroll profiles
  forbid `DELETE` and any change to `id`, `user_id`, `ledger_account_id`, or
  `created_at`; payroll settlements forbid `DELETE` and allow only `due_date`,
  `note`, and `updated_at` updates; and `payroll_settlement_items` are
  append-only (`migrations/0008_payroll.sql`). Stock adjustments follow the same
  document discipline: `stock_adjustment_items` are append-only targets, and a
  `stock_adjustments` header accepts only its single reversal transition
  (`migrations/0016_stock_adjustments.sql`).

## Catalog and stock

```mermaid
erDiagram
    product_groups ||--o{ products : "groups variants"
    categories ||--o{ products : "organizes"
    product_units ||--o{ products : "measures"
    products ||--o{ stock_movements : "records"
    products ||--o{ stock_adjustment_items : "adjusted as"
    stock_adjustments ||--|{ stock_adjustment_items : "has"
    stock_adjustments ||--o{ stock_movements : "posts"

    product_groups {
        uuid id PK
        text name
        text description
        boolean share_cost
        boolean share_price
        boolean share_category
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    categories {
        uuid id PK
        text name
        text description
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    product_units {
        uuid id PK
        text code
        text name
        boolean allows_fractional
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    products {
        uuid id PK
        product_kind kind
        text sku
        text barcode
        text name
        text description
        numeric cost
        numeric price
        numeric min_stock
        numeric max_stock
        uuid group_id FK
        uuid category_id FK
        uuid unit_id FK
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    stock_movements {
        uuid id PK
        uuid product_id FK
        movement_reason reason
        numeric quantity
        numeric signed_quantity
        numeric unit_cost
        text note
        uuid created_by FK
        uuid sale_id FK
        uuid purchase_id FK
        uuid credit_note_id FK
        uuid purchase_return_id FK
        uuid stock_adjustment_id FK
        timestamptz created_at
    }
    stock_adjustments {
        uuid id PK
        bigint doc_number
        stock_adjustment_reason reason
        text note
        text idempotency_key
        text idempotency_hash
        uuid created_by FK
        timestamptz created_at
        timestamptz reversed_at
        uuid reversed_by FK
        text reversal_reason
        text reversal_idempotency_key
        text reversal_idempotency_hash
    }
    stock_adjustment_items {
        uuid id PK
        uuid adjustment_id FK
        uuid product_id FK
        stock_adjustment_direction direction
        numeric quantity
        numeric unit_cost
        text note
    }
```

`products` has no stock column. Stock is always the signed sum of
`stock_movements` (`README.md:62`). A service product has no `min_stock`,
`max_stock` or `group_id` (`products_service_has_no_min_stock`,
`products_service_has_no_max_stock` and `products_service_has_no_group`;
`migrations/0001_init.sql:696-697`, `migrations/0003_purchase_orders.sql`).
`min_stock` and `max_stock` are paired: both are `NULL` or both are present,
`max_stock >= min_stock >= 0` (`products_stock_bounds_paired`,
`products_max_stock_not_negative`, `products_max_stock_gte_min_stock`), and the
unit trigger `products_are_consistent_with_their_unit` requires both to be whole
numbers for non-fractional units. Migration 0003 backfills every existing
product that had `min_stock` with `max_stock = min_stock`. Every
product and service has a `unit_id` (`migrations/0001_init.sql:690`),
defaulting to the seeded whole-number `unit` at `:3124-3130`: a service carries its
unit for display only, and the unit decides whether quantities may be
fractional (see [Invariants](#invariants)).

## Sales, purchases, purchase orders, and returns

```mermaid
erDiagram
    customers ||--o{ sales : "buys"
    sales ||--o{ sale_items : "has"
    sales ||--o{ credit_notes : "credited by"
    credit_notes ||--o{ credit_note_items : "has"
    customers ||--o{ debit_notes : "revalued by"
    sales ||--o{ debit_notes : "revalued by"
    debit_notes ||--o{ debit_note_items : "has"
    products ||--o{ debit_note_items : "revalued as"
    suppliers ||--o{ purchases : "sells to the business"
    purchases ||--o{ purchase_items : "has"
    purchases ||--o{ purchase_returns : "returned by"
    purchase_returns ||--o{ purchase_return_items : "has"
    suppliers ||--o{ purchase_orders : "receives orders"
    purchase_orders ||--o{ purchase_order_items : "has"
    purchase_orders ||--o| purchases : "converts to"
    suppliers ||--o{ product_supplier_costs : "supplies at cost"
    products ||--o{ product_supplier_costs : "tracks supplier cost"
    purchases ||--o{ product_supplier_costs : "last updated by"
    products ||--o{ sale_items : "sold as"
    products ||--o{ credit_note_items : "credited as"
    products ||--o{ purchase_items : "bought as"
    products ||--o{ purchase_return_items : "returned as"
    products ||--o{ purchase_order_items : "ordered as"

    customers {
        uuid id PK
        text name
        text tax_id
        text email
        text phone
        numeric credit_limit
        integer payment_term_days
        uuid ledger_account_id FK
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    suppliers {
        uuid id PK
        text name
        text tax_id
        text email
        text phone
        numeric credit_limit
        integer payment_term_days
        uuid ledger_account_id FK
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    sales {
        uuid id PK
        text status
        bigint doc_number
        numeric total
        uuid customer_id FK
        text customer_name
        text customer_tax_id
        date due_date
        text idempotency_key
        uuid created_by FK
        uuid completed_by FK
        text note
        timestamptz created_at
        timestamptz updated_at
        timestamptz completed_at
    }
    sale_items {
        uuid id PK
        uuid sale_id FK
        uuid product_id FK
        text product_name
        text sku
        text unit_code
        numeric quantity
        numeric unit_price
    }
    purchases {
        uuid id PK
        text status
        bigint doc_number
        numeric total
        uuid supplier_id FK
        text supplier_name
        text supplier_tax_id
        date purchase_date
        date due_date
        text external_reference
        text idempotency_key
        uuid purchase_order_id FK
        uuid created_by FK
        uuid completed_by FK
        text note
        timestamptz created_at
        timestamptz updated_at
        timestamptz completed_at
    }
    purchase_orders {
        uuid id PK
        text status
        bigint doc_number
        uuid supplier_id FK
        text supplier_name
        text supplier_tax_id
        numeric total
        text note
        uuid created_by FK
        uuid confirmed_by FK
        uuid cancelled_by FK
        timestamptz created_at
        timestamptz updated_at
        timestamptz confirmed_at
        timestamptz cancelled_at
        timestamptz converted_at
    }
    purchase_order_items {
        uuid id PK
        uuid purchase_order_id FK
        uuid product_id FK
        text product_name
        text sku
        text unit_code
        numeric quantity
        numeric unit_cost
    }
    product_supplier_costs {
        uuid product_id PK
        uuid supplier_id PK
        numeric current_cost
        numeric previous_cost
        uuid last_purchase_id FK
        timestamptz current_cost_updated_at
        boolean is_preferred
    }
    credit_notes {
        uuid id PK
        uuid sale_id FK
        numeric total
        credit_note_surplus_mode surplus_mode
        text reason
        text idempotency_key
        uuid created_by FK
        timestamptz created_at
    }
    purchase_items {
        uuid id PK
        uuid purchase_id FK
        uuid product_id FK
        text product_name
        text sku
        text unit_code
        numeric quantity
        numeric unit_cost
    }
    credit_note_items {
        uuid id PK
        uuid credit_note_id FK
        uuid sale_id FK
        uuid sale_item_id FK
        uuid product_id FK
        text product_name
        text sku
        text unit_code
        numeric quantity
        numeric unit_price
        numeric line_total
    }
    debit_notes {
        uuid id PK
        bigint doc_number
        uuid sale_id FK
        uuid customer_id FK
        text customer_name
        text customer_tax_id
        numeric total
        numeric unpaid_ratio
        numeric baseline_basket_total
        numeric new_basket_total
        text trigger_source
        text note
        uuid created_by FK
        timestamptz created_at
    }
    debit_note_items {
        uuid id PK
        uuid debit_note_id FK
        uuid sale_id FK
        uuid sale_item_id FK
        uuid product_id FK
        text product_name
        text sku
        text unit_code
        numeric net_quantity
        numeric previous_unit_price
        numeric new_unit_price
        numeric delta_amount
    }
    purchase_returns {
        uuid id PK
        uuid purchase_id FK
        numeric total
        purchase_return_surplus_mode surplus_mode
        text reason
        text idempotency_key
        uuid created_by FK
        timestamptz created_at
    }
    purchase_return_items {
        uuid id PK
        uuid purchase_return_id FK
        uuid purchase_id FK
        uuid purchase_item_id FK
        uuid product_id FK
        text product_name
        text sku
        text unit_code
        numeric quantity
        numeric unit_cost
    }
```

## Unified double-entry ledger, wallets, and auth

All financial movements — wallet cash flows, customer AR, supplier AP, sales
revenue, purchases cost, operating expenses, expenses payable, and manual
adjustments — live in four append-only tables governed by ADR 0015:

```mermaid
erDiagram
    ledger_accounts ||--o| wallets : "backs 1:1"
    ledger_accounts ||--o| customers : "backs 1:1"
    ledger_accounts ||--o| suppliers : "backs 1:1"
    wallets ||--o{ payment_methods : "exposes"
    journal_entries ||--|{ journal_lines : "balances"
    journal_entries ||--o| journal_entries : "reverses"
    debit_notes ||--o| journal_entries : "booked as"
    ledger_accounts ||--o{ journal_lines : "posts to"
    payment_methods ||--o{ journal_lines : "tendered via"
    journal_lines ||--o| journal_lines : "counterpart_line_id"
    journal_lines ||--o{ ledger_allocations : "source_line_id"
    journal_lines ||--o{ ledger_allocations : "target_line_id"
    journal_entries ||--o| payments : "backs 1:1"
    payments ||--|{ payment_tenders : "splits into"
    journal_lines ||--o| payment_tenders : "backs cash_leg 1:1"
    wallets ||--o{ payment_tenders : "receives or pays"
    payment_methods ||--o{ payment_tenders : "tendered via"
    expense_categories ||--o{ expenses : "classifies"
    suppliers ||--o{ expenses : "tagged on"
    expenses ||--o{ journal_entries : "accrual and payments"
    expenses ||--o{ payments : "settled by"
    users ||--o| payroll_profiles : "employs"
    ledger_accounts ||--o| payroll_profiles : "backs 1:1"
    payroll_profiles ||--o{ payroll_settlements : "settled by"
    payroll_settlements ||--o{ payroll_settlement_items : "adjusts"
    payroll_settlements ||--o{ journal_entries : "accrual"
    payroll_profiles ||--o{ payments : "pays"
    payroll_settlements ||--o{ payments : "paid by"
    users ||--o{ sessions : "owns"

    ledger_accounts {
        uuid id PK
        text code
        ledger_account_kind kind
        posting_side normal_side
        timestamptz created_at
    }
    journal_entries {
        uuid id PK
        bigint seq
        journal_entry_type entry_type
        uuid sale_id FK
        uuid purchase_id FK
        uuid credit_note_id FK
        uuid debit_note_id FK
        uuid purchase_return_id FK
        uuid expense_id FK
        uuid payroll_settlement_id FK
        uuid reverses_entry_id FK
        uuid idempotency_scope
        text idempotency_key
        text idempotency_hash
        text note
        uuid created_by FK
        timestamptz posted_at
    }
    journal_lines {
        uuid id PK
        uuid entry_id FK
        smallint line_no
        uuid account_id FK
        journal_line_kind line_kind
        numeric debit
        numeric credit
        uuid payment_method_id FK
        uuid counterpart_line_id FK
        timestamptz created_at
    }
    ledger_allocations {
        uuid id PK
        uuid source_line_id FK
        uuid target_line_id FK
        numeric amount
        timestamptz created_at
    }
    wallets {
        uuid id PK
        text name
        uuid ledger_account_id FK
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    payment_methods {
        uuid id PK
        text name
        uuid wallet_id FK
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    payments {
        uuid id PK
        bigint doc_number
        text kind
        text direction
        numeric total
        uuid journal_entry_id FK
        uuid customer_id FK
        uuid supplier_id FK
        uuid sale_id FK
        uuid purchase_id FK
        uuid credit_note_id FK
        uuid purchase_return_id FK
        uuid expense_id FK
        uuid payroll_profile_id FK
        uuid payroll_settlement_id FK
        text note
        uuid created_by FK
        timestamptz created_at
    }
    payment_tenders {
        uuid id PK
        uuid payment_id FK
        smallint line_no
        uuid payment_method_id FK
        uuid wallet_id FK
        numeric amount
        uuid journal_line_id FK
        text reference_number
        text note
        timestamptz created_at
    }
    expense_categories {
        uuid id PK
        text name
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    expenses {
        uuid id PK
        bigint doc_number
        uuid category_id FK
        uuid supplier_id FK
        text payee_name
        text document_type
        text external_reference
        text description
        text note
        date expense_date
        date due_date
        numeric total
        text idempotency_key
        uuid created_by FK
        timestamptz created_at
        timestamptz updated_at
    }
    payroll_profiles {
        uuid id PK
        uuid user_id FK
        uuid ledger_account_id FK
        text pay_frequency
        numeric base_salary
        date hire_date
        boolean is_active
        text note
        timestamptz created_at
        timestamptz updated_at
    }
    payroll_settlements {
        uuid id PK
        bigint doc_number
        uuid payroll_profile_id FK
        date period_start
        date period_end
        date settlement_date
        date due_date
        numeric base_amount
        numeric additions_total
        numeric deductions_total
        numeric net_total
        text note
        text idempotency_key
        uuid created_by FK
        timestamptz created_at
        timestamptz updated_at
    }
    payroll_settlement_items {
        uuid id PK
        uuid payroll_settlement_id FK
        integer position
        text kind
        text label
        numeric amount
        timestamptz created_at
    }
    users {
        uuid id PK
        citext username
        text display_name
        citext email
        text password_hash
        user_role role
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    sessions {
        bytea token_hash PK
        uuid user_id FK
        text user_agent
        timestamptz created_at
        timestamptz last_used_at
        timestamptz expires_at
    }
    login_attempts {
        citext username PK
        integer failed_count
        timestamptz window_start
        timestamptz blocked_until
        timestamptz updated_at
    }
    app_settings {
        boolean id PK
        text timezone
        text locale
        text time_format
        boolean allow_out_of_stock_sales
        text order_supplier_fallback
        boolean unpaid_sale_price_update_enabled
        text unpaid_sale_price_update_timing
        text unpaid_sale_price_update_direction
        boolean unpaid_sale_price_update_allow_waive
        timestamptz updated_at
    }
    business_profile {
        boolean id PK
        text trade_name
        text legal_name
        text address
        text phone
        text email
        text tax_id
        text document_footer
        text bank_name
        text bank_account
        text bank_account_holder
        text bank_note
        bytea logo_data
        text logo_content_type
        timestamptz updated_at
    }
```

Six system control accounts are seeded in `ledger_accounts`: `sales_revenue`
(`revenue`, credit normal), `purchases_cost` (`purchases`, debit normal),
`operating_expenses` (`expense`, debit normal), and `manual_adjustments`
(`adjustment`, credit normal) by `migrations/0001_init.sql`, plus
`expenses_payable` (`expense_payable`, credit normal,
`00000000-0000-4000-8000-000000000005`) by `migrations/0006_expenses.sql`, and
`payroll_expenses` (`expense`, debit normal,
`00000000-0000-4000-8000-000000000006`) by `migrations/0008_payroll.sql`. Each
account's `normal_side` must match its `kind`
(`ledger_accounts_normal_side_matches_kind`), and only the system kinds
(`revenue`, `purchases`, `expense`, `adjustment`, `expense_payable`) carry a
non-blank unique `code` (`ledger_accounts_system_code_required`), while entity
kinds (`wallet`, `customer_ar`, `supplier_ap`, `employee_ap`) leave it `NULL`.

Five SQL views derive live balances from the ledger with zero duplication
(`migrations/0001_init.sql:1989-2035`, `migrations/0006_expenses.sql`,
`migrations/0008_payroll.sql`, and `migrations/0011_debit_notes.sql` for
`ledger_party_balances`). `migrations/0014_widen_ledger_aggregate_precision.sql`
widens all five views' derived money columns to `numeric(20,2)`:
- `ledger_wallet_balances` (`migrations/0001_init.sql:1989-1996`): per wallet,
  `wallet_id`, `account_id`, and
  `balance = COALESCE(SUM(debit - credit), 0)::numeric(20,2)`, so debit is
  inflow and credit is outflow.
- `ledger_party_balances` (`migrations/0001_init.sql:2000-2035`): one row per
  `customer_ar` / `supplier_ap` account (`:2035`) with `account_id`,
  `account_kind`, `balance`, `charged_total`, `credited_total`,
  `outstanding_total`, and `available_credit`; consumed identically by list,
  detail, receivables/payables reports, and account statement endpoints. Per
  `migrations/0001_init.sql:2004-2019`:
  - `balance = COALESCE(SUM(CASE WHEN normal_side = 'debit' THEN debit - credit ELSE credit - debit END), 0)::numeric(20,2)`:
    `customer_ar` is debit-normal and `supplier_ap` is credit-normal
    (`migrations/0001_init.sql:928-929`), so a positive `customer_ar` balance
    is customer debt and a negative one is credit the business owes the customer;
    a positive `supplier_ap` balance is what the business owes the supplier, and a
    negative one is a prepayment or credit claim against the supplier.
  - `charged_total = COALESCE(SUM(CASE WHEN line_kind = 'charge' AND entry not reversed THEN debit + credit ELSE 0 END), 0)::numeric(20,2)`.
  - `credited_total = COALESCE(SUM(CASE WHEN line_kind IN ('payment', 'return_credit', 'price_credit') AND entry not reversed THEN debit + credit ELSE 0 END), 0)::numeric(20,2)`.
  - `outstanding_total = (COALESCE(charged_total, 0) - COALESCE(SUM(ledger_allocations.amount targeting a 'charge' line of this account where neither source nor target entry is reversed), 0))::numeric(20,2)`; `price_credit` allocations reduce this just like payments and return credits.
  - `available_credit = (COALESCE(credited_total, 0) - COALESCE(SUM(ledger_allocations.amount sourced from a 'payment' or 'return_credit' line of this account where neither source nor target entry is reversed), 0))::numeric(20,2)`. (`price_credit` lines are credit sources but must be fully allocated to `charge` lines, so they contribute zero to available credit.)
  - Together these rules preserve the identity `balance = outstanding_total - available_credit` before and after reversing receipts, payments, credit refunds, credit notes, debit notes, or purchase returns.
- `ledger_expense_balances` (`migrations/0006_expenses.sql`): one row per
  expense with `expense_id`, `accrual_entry_id`, `charge_line_id`, `total`,
  `is_voided`, `paid_total`, `outstanding_total`, and `status`
  (`voided`/`pending`/`partial`/`paid`). `paid_total` sums
  `ledger_allocations.amount` targeting the accrual's `expense_payable`
  `charge` line where neither the source payment entry nor the accrual entry is
  reversed; `outstanding_total` is `0` when voided and `total - paid_total`
  otherwise. List, detail, payment, void, and summary reads all consume this
  single-source view.
- `ledger_payroll_settlement_balances` (`migrations/0008_payroll.sql`): one row
  per payroll settlement with `settlement_id`, `payroll_profile_id`,
  `net_total`, `paid_total`, `outstanding_total`, `is_voided`, and `status`
  (`pending`/`partial`/`paid`/`voided`). `paid_total` sums active
  `ledger_allocations.amount` targeting the accrual's `employee_ap` `charge`
  line where neither the source payment entry nor the accrual entry is
  reversed; both `paid_total` and `outstanding_total` are `numeric(20,2)` and
  zero when voided.
- `ledger_employee_balances` (`migrations/0008_payroll.sql`): one row per
  payroll profile with `payroll_profile_id`, `user_id`, `ledger_account_id`,
  `accrued_total` (non-reversed `charge` credits), `paid_total` (non-reversed
  `payment` debits), `allocated_total` (active `payment -> charge` allocations
  on the same account), `payable_balance = accrued_total - allocated_total`,
  `advance_credit = paid_total - allocated_total`, and `net_balance =
  accrued_total - paid_total`. Payroll list, detail, ledger, and summary reads
  consume these single-source views.

`app_settings` and `business_profile` are singletons (`id boolean PRIMARY KEY
CHECK (id)`). `app_settings` stores the store `timezone` (validated against
Postgres `pg_timezone_names`), default `locale` (`en` or `es`), hour
`time_format` (`auto`, `h12` or `h23`), `allow_out_of_stock_sales` (default
`false`: whether a sale may complete without enough stock, letting derived
stock go negative), `order_supplier_fallback` (`last_supplier` default,
`lowest_cost` or `manual`: the store-wide supplier fallback used when
purchase-order generation finds neither a preferred nor a sole active supplier;
`app_settings_order_supplier_fallback_check` guards the three values), and the
four unpaid-sale price-update columns: `unpaid_sale_price_update_enabled`
(boolean, default `false`), `unpaid_sale_price_update_timing` (`immediately`
default or `after_due_date`; `app_settings_unpaid_sale_price_update_timing_check`),
`unpaid_sale_price_update_direction` (`up_only` default or `both`;
`app_settings_unpaid_sale_price_update_direction_check`), and
`unpaid_sale_price_update_allow_waive` (boolean, default `true`).
`business_profile` stores store identity, contact, an optional
`document_footer` printed on generated PDFs (`char_length(document_footer) <=
300`, added by `migrations/0009_business_profile_document_footer.sql`),
owner-only bank data, and optional logo bytes (`octet_length(logo_data) <=
524288`, 512 KiB; `logo_data` and magic-byte-detected `logo_content_type` are
both `NULL` or both set, with MIME `image/png`, `image/jpeg` or `image/webp`).
`login_attempts` intentionally has no foreign key to `users` so failed login
tracking cannot enumerate accounts (`migrations/0001_init.sql:2947`).

## Conventions shared by every table

- Primary-key identifiers in `uuid`-keyed tables are assigned UUIDv7 ids by the
  application (most tables have no database default; `payments.id` and
  `payment_tenders.id` also declare `DEFAULT gen_random_uuid()`). Singleton
  tables key on `boolean id`, `sessions` on `token_hash`, and `login_attempts`
  on `username`.
- Timestamps are `timestamp with time zone`. `created_at`, `updated_at`,
  `posted_at`, and `login_attempts.window_start` default to `now()`; expiry,
  completion, lockout and cost-update instants are set explicitly.
- `created_at` / `updated_at` on mutable tables are maintained by the
  `set_updated_at()` trigger, never by the `UPDATE` statement.
- Enum types are Postgres enums (`user_role`, `product_kind`,
  `movement_reason`, `stock_adjustment_reason`, `stock_adjustment_direction`,
  `credit_note_surplus_mode`, `purchase_return_surplus_mode`,
  `ledger_account_kind`, `posting_side`, `journal_entry_type`,
  `journal_line_kind`); `sales.status`, `purchases.status`, `purchase_orders.status`,
  `payments.kind`, `payments.direction`, and `expenses.document_type` are
  `text` columns guarded by `CHECK` constraints.
- Operational and ledger actor columns all enforce `REFERENCES public.users(id)
  ON DELETE RESTRICT`: `sales.created_by`, `sales.completed_by`,
  `purchases.created_by`, `purchases.completed_by`,
  `purchase_orders.created_by`, `purchase_orders.confirmed_by`,
  `purchase_orders.cancelled_by`, `credit_notes.created_by`,
  `debit_notes.created_by`, `purchase_returns.created_by`, `expenses.created_by`,
  `payroll_settlements.created_by`, `stock_movements.created_by`,
  `stock_adjustments.created_by`, `stock_adjustments.reversed_by`,
  `journal_entries.created_by`, and `payments.created_by`. Users are
  soft-deactivated (`users.is_active`, ADR 0009), never deleted while referenced,
  so historical attribution stays verifiable. `login_attempts.username` remains
  intentionally unlinked from `users` so failed login tracking cannot enumerate
  accounts.

## Data dictionary

| Table / View | Purpose | Key columns | Written by | Append-only |
|---|---|---|---|---|
| `products` | The sellable or stockable unit; the atomic SKU | `id uuid PK`, `kind product_kind`, `sku text` (partial unique), `barcode text` (partial unique), `price numeric(12,2)`, `cost numeric(12,2)`, paired `min_stock numeric(12,3)` / `max_stock numeric(12,3)` (`NULL` together, `max_stock >= min_stock >= 0`, services both `NULL`; migration 0003 backfilled `max_stock = min_stock` where `min_stock` was set), `group_id`, `category_id`, `unit_id NOT NULL` | `catalog::service` | No — mutable; deactivation is a flag |
| `product_units` | Editable units of measure (`unit`, `g`, `kg`, `ml`, `l`, `m`, plus shop-defined); `code` and `allows_fractional` are immutable | `id uuid PK`, `code text`, `name text`, `allows_fractional boolean`, `is_active boolean` | `catalog::service` | No — `name`/`is_active` only |
| `product_groups` | Named variant groups with `share_cost`, `share_price` and `share_category` flags; `share_price` (in the `migrations/0001_init.sql` baseline, `:629`) means every member carries one sale price, propagated to all members including inactive ones, and the shared price is never stored on the group | `id uuid PK`, `name text`, `description text`, `share_cost boolean`, `share_price boolean`, `share_category boolean`, `is_active boolean` | `catalog::service` | No |
| `categories` | Flat 1:N taxonomy above products and services | `id uuid PK`, `name text` (case-insensitive unique) | `catalog::service` | No |
| `stock_movements` | The stock ledger; stock is derived from it, never stored | `id uuid PK`, `product_id`, `reason movement_reason` (12 values), `quantity numeric(12,3) > 0`, `signed_quantity numeric(12,3) GENERATED ALWAYS ... STORED NOT NULL` (single source of truth for stock sums), `unit_cost numeric(12,2)`, `created_by uuid FK`, nullable typed source FKs `sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`, `stock_adjustment_id` (at most one, matching `reason`; new `sale`/`purchase`/`adjustment`/`loss` rows require the matching FK via `stock_movements_require_document_source`); `stock_adjustment_id` indexed `WHERE stock_adjustment_id IS NOT NULL` | `sales`, `purchases`, `credit_notes`, `purchase_returns`, `stock_adjustments` | **Yes** — `stock_movements_no_update` |
| `stock_adjustments` | Auditable, reversible stock adjustment document for `damage`, `expiration`, `loss`, and `count_correction` (`ADJ-` en / `AJ-` es) | `id uuid PK`, `doc_number bigint NOT NULL UNIQUE` (default from `stock_adjustments_doc_number_seq`), `reason stock_adjustment_reason`, `note text` (non-blank), `idempotency_key`/`idempotency_hash` (paired), `created_by uuid FK`, `created_at`, single-transition reversal metadata `reversed_at`, `reversed_by uuid FK`, `reversal_reason`, `reversal_idempotency_key`/`reversal_idempotency_hash` | `stock_adjustments::service` | **Append-only except single reversal** — `stock_adjustments_no_rewrite` forbids `DELETE` and allows only one `unreversed -> reversed` update |
| `stock_adjustment_items` | Lines of a stock adjustment; one row per product | `id uuid PK`, `adjustment_id uuid FK`, `product_id uuid FK`, `direction stock_adjustment_direction`, `quantity numeric(12,3) > 0`, nullable `unit_cost numeric(12,2) >= 0`, nullable `note text`, `UNIQUE (adjustment_id, product_id)`; `damage`/`expiration`/`loss` require `out`; per-line quantity and product-unit triggers apply | `stock_adjustments::service` | **Yes** — `stock_adjustment_items_no_update` |
| `customers` | Counterparty with optional credit limit, optional default payment term, and 1:1 `customer_ar` account | `id uuid PK`, `name text`, `tax_id text`, `credit_limit numeric(14,2)`, `payment_term_days integer` (0 = same day, 1..3650 = +N days, `NULL` = no default), `ledger_account_id uuid UNIQUE` | `customers::service` | No |
| `suppliers` | Counterparty on the buying side with optional credit limit, optional default payment term, and 1:1 `supplier_ap` account | `id uuid PK`, `name text`, `tax_id text`, `credit_limit numeric(14,2)`, `payment_term_days integer` (0 = same day, 1..3650 = +N days, `NULL` = no default), `ledger_account_id uuid UNIQUE` | `suppliers::service` | No |
| `product_supplier_costs` | Latest and previous distinct positive unit cost per `(product_id, supplier_id)`, plus the explicit preferred-supplier flag | `product_id PK`, `supplier_id PK`, `current_cost`, `previous_cost`, `last_purchase_id`, `is_preferred boolean NOT NULL DEFAULT false` (partial unique index `product_supplier_costs_one_preferred_per_product` on `(product_id) WHERE is_preferred` allows at most one preferred supplier per product) | `purchases::repository::complete`; `catalog::service` (preferred flag only) | No — upserted on purchase completion; `is_preferred` changes only through its explicit endpoint |
| `sales` | Sale document (`draft`, `completed`; discarded drafts are physically deleted) | `id uuid PK`, `status text`, `doc_number bigint` (NULL while draft, assigned from `sales_doc_number_seq` on completion, partial unique), `total numeric(14,2)`, `customer_id`, `customer_name`, `customer_tax_id`, `due_date`, `idempotency_key text` (nullable, completed-only, partial unique), `created_by uuid FK`, `completed_by uuid FK` | `sales::service` | Frozen once completed |
| `sale_items` | Lines of a sale (`ON DELETE CASCADE` from `sales` for draft discard; blocked on completed sales by `BEFORE DELETE` trigger) | `id uuid PK`, `sale_id`, `product_id`, `product_name`, `sku`, `unit_code`, `quantity`, `unit_price`, `UNIQUE (sale_id, id, product_id)` (`migrations/0001_init.sql:1207`) | `sales::service` | Frozen once completed |
| `credit_notes` | Partial or full credit against a completed sale | `id uuid PK`, `doc_number bigint NOT NULL UNIQUE` (default from `credit_notes_doc_number_seq`), `sale_id`, `total`, `surplus_mode`, `reason`, `idempotency_key`, `created_by uuid FK`, `UNIQUE (id, sale_id)` (`migrations/0001_init.sql:1063`) | `credit_notes::service` | **Yes** — `credit_notes_no_update` |
| `credit_note_items` | Lines of a credit note, pinned to the credited sale line | `id uuid PK`, `credit_note_id`, `sale_id`, `sale_item_id`, `product_id`, `product_name`, `sku`, `unit_code`, `quantity`, `unit_price`, `line_total numeric(12,2)` (nullable, `>= 0`; migration 0012 exact remaining value after a debit-note revaluation), `UNIQUE (credit_note_id, sale_item_id)` (`migrations/0001_init.sql:1047`); composite FKs `(credit_note_id, sale_id) -> credit_notes(id, sale_id)` (`:1263`) and `(sale_id, sale_item_id, product_id) -> sale_items(sale_id, id, product_id)` (`:1271`), both `ON DELETE RESTRICT`; deferred trigger `credit_note_items_fit_sale_line_check` (redefined by migrations 0011/0012) caps cumulative credited quantity per `sale_item_id` at `sale_items.quantity` and enforces the raw or effective adjusted `unit_price` ceiling; `product_name`/`sku`/`unit_code` snapshot the parent `sale_items` line at issue time | `credit_notes::service` | **Yes** — `credit_note_items_no_update` |
| `debit_notes` | Append-only unpaid-sale price-update document (`DN-` en / `ND-` es) | `id uuid PK`, `doc_number bigint NOT NULL UNIQUE` (default from `debit_notes_doc_number_seq`, positive), `sale_id uuid FK`, `customer_id uuid FK`, `customer_name text` (non-blank), `customer_tax_id text`, `total numeric(12,2) <> 0` (signed), `unpaid_ratio numeric(12,6)` (`> 0 AND <= 1`), `baseline_basket_total numeric(12,2) > 0`, `new_basket_total numeric(12,2) >= 0`, `trigger_source text` (`receipt`/`manual_customer`/`manual_batch`), `note text`, `created_by uuid FK` (users `ON DELETE RESTRICT`), `created_at`; deferred `debit_notes_consistent` requires at least one item, `Σ debit_note_items.delta_amount = total`, matching sale/customer, and a completed sale | `debit_notes::repository` (receipt, manual customer/batch) | **Yes** — `debit_notes_no_update` |
| `debit_note_items` | Frozen price-update lines of a debit note | `id uuid PK`, `debit_note_id uuid FK`, `sale_id uuid FK`, `sale_item_id uuid FK`, `product_id uuid FK`, `product_name`/`sku`/`unit_code` snapshots, `net_quantity numeric(12,3) > 0`, `previous_unit_price numeric(12,2) >= 0`, `new_unit_price numeric(12,2) >= 0`, `delta_amount numeric(12,2)`, `UNIQUE (debit_note_id, sale_item_id)`; deferred `debit_note_items_consistent` enforces header/item sum and sale consistency | `debit_notes::repository` | **Yes** — `debit_note_items_no_update` |
| `purchases` | Purchase document (`draft`, `completed`; discarded drafts are physically deleted) | `id uuid PK`, `status text`, `doc_number bigint` (NULL while draft, assigned from `purchases_doc_number_seq` on completion, partial unique), `total`, `supplier_id`, `supplier_name`, `supplier_tax_id`, `purchase_date`, `due_date`, `external_reference`, `purchase_order_id uuid` (nullable, `ON DELETE RESTRICT`, unique partial index `purchases_one_per_purchase_order` enforces one purchase per Pedido and one Pedido per purchase), `idempotency_key text` (nullable, completed-only, partial unique), `created_by uuid FK`, `completed_by uuid FK` | `purchases::service` | Frozen once completed |
| `purchase_items` | Lines of a purchase (`ON DELETE CASCADE` from `purchases` for draft discard; blocked on completed purchases by `BEFORE DELETE` trigger) | `id uuid PK`, `purchase_id`, `product_id`, `product_name`, `sku`, `unit_code`, `quantity`, `unit_cost`, `UNIQUE (purchase_id, id, product_id)` (`migrations/0001_init.sql:1143`) | `purchases::service` | Frozen once completed |
| `purchase_orders` | Purchase-order (Pedido) header, separate from `purchases` (`draft`, `confirmed`, `converted`, `cancelled`; discarded drafts are physically deleted) | `id uuid PK`, `status text` (`purchase_orders_status_valid`), `doc_number bigint` (`NULL` only while `draft`, assigned from `purchase_orders_doc_number_seq` on confirmation, positive, partial unique), `supplier_id uuid NOT NULL FK`, `supplier_name`, `supplier_tax_id`, `total numeric(14,2) NOT NULL DEFAULT 0`, `note`, `created_by uuid FK`, `confirmed_by uuid FK`, `cancelled_by uuid FK`, `created_at`, `updated_at`, `confirmed_at`, `cancelled_at`, `converted_at`; `purchase_orders_status_audit_consistent` pins which audit fields each status carries | `purchase_orders::service` | Frozen from confirmation: only `confirmed -> converted` (sets `converted_at`) or `confirmed -> cancelled` (sets `cancelled_by/at`) may update, without changing frozen fields; non-drafts cannot be deleted |
| `purchase_order_items` | Lines of a Pedido (`ON DELETE CASCADE` from `purchase_orders` for draft discard) | `id uuid PK`, `purchase_order_id`, `product_id` (`ON DELETE RESTRICT`), `product_name`, `sku`, `unit_code`, `quantity numeric(12,3) > 0`, `unit_cost numeric(12,2) > 0`, `UNIQUE (purchase_order_id, product_id)`; snapshot not-blank checks and quantity-unit trigger apply | `purchase_orders::service` | Mutable only while parent is `draft`; frozen by trigger once parent leaves `draft` |
| `purchase_returns` | Partial or full return against a completed purchase | `id uuid PK`, `doc_number bigint NOT NULL UNIQUE` (default from `purchase_returns_doc_number_seq`), `purchase_id`, `total`, `surplus_mode`, `reason`, `idempotency_key`, `created_by uuid FK`, `UNIQUE (id, purchase_id)` (`migrations/0001_init.sql:1175`) | `purchase_returns::service` | **Yes** — `purchase_returns_no_update` |
| `purchase_return_items` | Lines of a purchase return, pinned to the returned purchase line | `id uuid PK`, `purchase_return_id`, `purchase_id`, `purchase_item_id`, `product_id`, `product_name`, `sku`, `unit_code`, `quantity`, `unit_cost`, `UNIQUE (purchase_return_id, purchase_item_id)` (`migrations/0001_init.sql:1159`); composite FKs `(purchase_return_id, purchase_id) -> purchase_returns(id, purchase_id)` (`:1375`) and `(purchase_id, purchase_item_id, product_id) -> purchase_items(purchase_id, id, product_id)` (`:1383`), both `ON DELETE RESTRICT`; deferred trigger `purchase_return_items_fit_purchase_line_check` (`:2799-2802`) caps cumulative returned quantity per `purchase_item_id` at `purchase_items.quantity` and requires the frozen `unit_cost`; `product_name`/`sku`/`unit_code` snapshot the parent `purchase_items` line at issue time | `purchase_returns::service` | **Yes** — `purchase_return_items_no_update` |
| `wallets` | Where cash sits, backed 1:1 by a `wallet` ledger account | `id uuid PK`, `name`, `ledger_account_id uuid UNIQUE`, `is_active` | `payments::service` | No |
| `payment_methods` | Named tender pointing at a default wallet | `id uuid PK`, `name`, `wallet_id`, `is_active` | `payments::service` | No |
| `payments` | Unified operational payment header (sales, purchases, returns, counterparty receipts/payments/credit refunds, expense payments, employee payments) mapped 1:1 to a posted `journal_entries` row | `id uuid PK`, `doc_number bigint NOT NULL UNIQUE` (default from `payments_doc_number_seq`), `kind text` (`sale_payment`, `purchase_payment`, `customer_receipt`, `supplier_payment`, `credit_note_refund`, `purchase_return_refund`, `customer_credit_refund`, `supplier_credit_refund`, `expense_payment`, `employee_payment`), `direction text`, `total numeric(14,2) > 0`, `journal_entry_id uuid UNIQUE FK`, nullable party FKs (`customer_id`, `supplier_id`, `payroll_profile_id`), nullable document FKs (`sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`, `expense_id`, `payroll_settlement_id`), `note text`, `created_by uuid FK`; `expense_payment` requires direction `outflow`, `expense_id NOT NULL`, and customer/supplier FKs `NULL`; `employee_payment` requires direction `outflow`, `payroll_profile_id NOT NULL`, customer/supplier FKs `NULL`, no sale/purchase/credit-note/return/expense link, and optional `payroll_settlement_id` | `payments::operational::insert_operational_payment` | **Yes** — `payments_append_only` |
| `payment_tenders` | Individual tender lines of an operational payment, mapped 1:1 to wallet `cash_leg` `journal_lines` | `id uuid PK`, `payment_id uuid FK`, `line_no smallint > 0` (`UNIQUE (payment_id, line_no)`), `payment_method_id uuid FK`, `wallet_id uuid FK`, `amount numeric(14,2) > 0`, `journal_line_id uuid UNIQUE FK`, `reference_number text`, `note text` | `payments::operational::insert_operational_payment` | **Yes** — `payment_tenders_append_only` |
| `expense_categories` | Owner-managed expense classification catalog, seeded with seven editable defaults (`Utilities`, `Rent`, `Maintenance`, `Taxes & Fees`, `Freight & Shipping`, `Supplies`, `Miscellaneous`) | `id uuid PK`, `name text` (non-blank, unique on `lower(btrim(name))` via `expense_categories_name_lower_unique`), `is_active boolean NOT NULL DEFAULT true`, timestamps | `expenses::service` | No — rename/deactivate only (no delete endpoint) |
| `expenses` | Immutable expense document numbered `EXP-XXXXXX` with optional informational supplier tag and optional idempotency key | `id uuid PK`, `doc_number bigint NOT NULL UNIQUE` (default from `expenses_doc_number_seq`, positive), `category_id uuid FK` (`ON DELETE RESTRICT`), `supplier_id uuid FK` (`ON DELETE RESTRICT`, informational only), `payee_name text`, `document_type text` (`invoice`/`receipt`/`ticket`/`tax_bill`/`other`), `external_reference text`, `description text`, `note text`, `expense_date date`, `due_date date`, `total numeric(14,2) > 0`, `idempotency_key text` (partial unique `expenses_idempotency_key_unique`), `created_by uuid FK`; derived balances and status come from `ledger_expense_balances` | `expenses::service` | **Frozen** — `expenses_prevent_delete_or_immutable_update` forbids `DELETE` and allows only `due_date`, `external_reference`, `note`, `updated_at` updates |
| `payroll_profiles` | 1:1 employee payroll profile over an existing `users` row, owning one `employee_ap` ledger account (no separate `employees` table and no `customer_id`) | `id uuid PK`, `user_id uuid UNIQUE FK` (`ON DELETE RESTRICT`), `ledger_account_id uuid UNIQUE FK` (`ON DELETE RESTRICT`), `pay_frequency text` (`monthly`/`biweekly`/`weekly`/`daily`), `base_salary numeric(14,2) >= 0`, `hire_date date`, `is_active boolean NOT NULL DEFAULT true` (independent from `users.is_active`), `note text`, timestamps | `payroll::service` | No — `DELETE` and changes to `id`, `user_id`, `ledger_account_id`, `created_at` are forbidden; mutable profile fields only |
| `payroll_settlements` | Immutable payroll settlement document numbered `PAY-XXXXXX` with base pay plus manual adjustment items and optional idempotency key | `id uuid PK`, `doc_number bigint NOT NULL UNIQUE` (default from `payroll_settlements_doc_number_seq`, positive), `payroll_profile_id uuid FK` (`ON DELETE RESTRICT`), `period_start date`, `period_end date` (`>= period_start`), `settlement_date date`, `due_date date` (`NULL` or `>= settlement_date`), `base_amount numeric(14,2) >= 0`, `additions_total numeric(14,2) >= 0`, `deductions_total numeric(14,2) >= 0`, `net_total numeric(14,2) > 0` (`base_amount + additions_total - deductions_total`), `note text`, `idempotency_key text` (partial unique `payroll_settlements_idempotency_key_unique`), `created_by uuid FK`, timestamps; derived balances and status come from `ledger_payroll_settlement_balances` | `payroll::service` | **Frozen** — `payroll_settlements_prevent_delete_or_immutable_update` forbids `DELETE` and allows only `due_date`, `note`, `updated_at` updates |
| `payroll_settlement_items` | Append-only manual `addition`/`deduction` lines of a payroll settlement | `id uuid PK`, `payroll_settlement_id uuid FK` (`ON DELETE RESTRICT`), `position integer NOT NULL >= 0` (`UNIQUE (payroll_settlement_id, position)`), `kind text` (`addition`/`deduction`), `label text` (non-blank), `amount numeric(14,2) > 0`, `created_at` | `payroll::service` | **Yes** — `payroll_settlement_items_append_only` |
| `ledger_accounts` | Unified chart of accounts: wallets, `customer_ar`, `supplier_ap`, `employee_ap`, and 6 seeded control accounts (`sales_revenue`, `purchases_cost`, `operating_expenses`, `manual_adjustments`, `expenses_payable`, `payroll_expenses`); system accounts carry a unique non-blank `code`, entity accounts leave it `NULL`, and `normal_side` must match `kind` | `id uuid PK`, `code text UNIQUE`, `kind ledger_account_kind` (includes `expense_payable` and `employee_ap`), `normal_side posting_side` | `ledger::create_account` (called on wallet/customer/supplier/payroll-profile creation) + migration seeds | **Yes** — `ledger_accounts_append_only` |
| `journal_entries` | Atomic double-entry accounting events with deterministic global `seq` | `id uuid PK`, `seq bigint GENERATED ALWAYS`, `entry_type` (includes `debit_note`), nullable typed document FKs `sale_id`, `purchase_id`, `credit_note_id`, `debit_note_id`, `purchase_return_id`, `expense_id`, `payroll_settlement_id` (at most one, matching `entry_type`), `reverses_entry_id`, `idempotency_scope`, `idempotency_key`, `idempotency_hash`, `created_by uuid FK`; partial unique index `journal_entries_one_per_debit_note` on `debit_note_id` where non-null and not a reversal | `ledger::post_entry` (called by `payments`, `sales`, `purchases`, `customer_accounts`, `supplier_accounts`, `credit_notes`, `debit_notes`, `purchase_returns`, `expenses`, `payroll`) | **Yes** — `journal_entries_append_only` |
| `journal_lines` | Balanced debit/credit legs of a journal entry; reversal entries use only `reversal_leg` lines; `line_kind` includes `price_credit` (credit on `customer_ar`, no `counterpart_line_id`) | `id uuid PK`, `entry_id`, `line_no`, `account_id`, `line_kind`, `debit numeric(14,2)`, `credit numeric(14,2)`, `payment_method_id`, `counterpart_line_id` | `ledger::post_entry` | **Yes** — `journal_lines_append_only` |
| `ledger_allocations` | Sub-ledger links from credit sources (`payment`, `return_credit`, `price_credit`) to targets (`charge`, `return_refund`, `credit_refund`), including `price_credit -> charge` for same-customer price decreases, `expense_payable` `payment -> charge` links for the same expense and `employee_ap` `payment -> charge` links on the same employee account | `id uuid PK`, `source_line_id`, `target_line_id` (unique pair), `amount numeric(14,2) > 0` | `ledger::insert_allocations` | **Yes** — `ledger_allocations_append_only` |
| `ledger_party_balances` (view) | Derived balances per `customer_ar`/`supplier_ap` account: `balance`, charged/credited totals, `outstanding_total`, and `available_credit` | `account_id`, `account_kind`, `balance`, `charged_total`, `credited_total`, `outstanding_total`, `available_credit` | Derived on read | Read-only view |
| `ledger_wallet_balances` (view) | Derived wallet balance (`COALESCE(SUM(debit - credit), 0)`) per wallet account | `wallet_id`, `account_id`, `balance` | Derived on read | Read-only view |
| `ledger_expense_balances` (view) | Single-source derived expense balances and lifecycle status | `expense_id`, `accrual_entry_id`, `charge_line_id`, `total`, `is_voided`, `paid_total`, `outstanding_total`, `status` (`pending`/`partial`/`paid`/`voided`) | Derived on read | Read-only view |
| `ledger_payroll_settlement_balances` (view) | Single-source derived payroll settlement balances and lifecycle status | `settlement_id`, `payroll_profile_id`, `net_total`, `paid_total`, `outstanding_total`, `is_voided`, `status` (`pending`/`partial`/`paid`/`voided`) | Derived on read | Read-only view |
| `ledger_employee_balances` (view) | Single-source derived employee sub-ledger balances | `payroll_profile_id`, `user_id`, `ledger_account_id`, `accrued_total`, `paid_total`, `allocated_total`, `payable_balance`, `advance_credit`, `net_balance` | Derived on read | Read-only view |
| `users` | Login identity, public operator label and role | `id uuid PK`, `username citext`, `display_name`, `email citext`, `password_hash`, `role`, `is_active` | `auth::service` | No — soft deactivation |
| `sessions` | Live sessions keyed by SHA-256 of cookie token | `token_hash bytea PK`, `user_id`, `user_agent`, `expires_at` | `auth::service` | No |
| `login_attempts` | Per-username brute-force counter and lockout (no FK to `users`) | `username citext PK`, `failed_count`, `window_start`, `blocked_until` | `ratelimit::AccountLimiter` | No |
| `app_settings` | Singleton store timezone, default locale, hour format, out-of-stock sales policy, purchase-order supplier fallback, and unpaid-sale price-update policy | `id boolean PK`, `timezone text` (validated IANA name, default `UTC`), `locale text` (`en`/`es`, default `en`), `time_format text` (`auto`/`h12`/`h23`, default `auto`), `allow_out_of_stock_sales boolean` (default `false`), `order_supplier_fallback text` (`last_supplier` default, `lowest_cost`, `manual`; `app_settings_order_supplier_fallback_check`), `unpaid_sale_price_update_enabled boolean` (default `false`), `unpaid_sale_price_update_timing text` (`immediately` default, `after_due_date`; `app_settings_unpaid_sale_price_update_timing_check`), `unpaid_sale_price_update_direction text` (`up_only` default, `both`; `app_settings_unpaid_sale_price_update_direction_check`), `unpaid_sale_price_update_allow_waive boolean` (default `true`) | `settings::service` | No |
| `business_profile` | Singleton store identity, contact, optional PDF document footer, owner-only bank details, and optional logo bytes (PNG/JPEG/WebP, at most 512 KiB, stored with magic-byte-detected MIME type) | `id boolean PK`, `trade_name`, `legal_name`, `address`, `phone`, `email`, `tax_id`, `document_footer` (at most 300 characters), `bank_name`, `bank_account`, `bank_account_holder`, `bank_note`, `logo_data bytea`, `logo_content_type text` | `business_profile::service` | No |

## Money: types, units and where rounding happens

**Column types.** Five precisions. Per-document/line columns stay
`numeric(14,2)` or narrower as enforced by the table definitions and
`src/money.rs`; derived ledger views and cumulative aggregates widen to
`numeric(20,2)` so sums across many documents cannot overflow a single
document's ceiling:

| Precision | Holds | Examples |
|---|---|---|
| `numeric(12,2)` | Unit prices, unit costs and line amounts | `products.price`, `products.cost`, `product_supplier_costs.*_cost`, `sale_items.unit_price`, `credit_note_items.unit_price`, `credit_note_items.line_total`, `debit_note_items.{previous_unit_price,new_unit_price,delta_amount}`, `debit_notes.{total,baseline_basket_total,new_basket_total}`, `purchase_items.unit_cost`, `purchase_order_items.unit_cost`, `purchase_return_items.unit_cost`, `stock_adjustment_items.unit_cost` |
| `numeric(12,3)` | Quantities and stock bounds | `sale_items.quantity`, `stock_movements.quantity`, `stock_movements.signed_quantity`, `products.min_stock`, `products.max_stock`, `purchase_order_items.quantity`, `debit_note_items.net_quantity`, `stock_adjustment_items.quantity` |
| `numeric(12,6)` | Stored unpaid-share ratio | `debit_notes.unpaid_ratio` (`0 < ratio <= 1`) |
| `numeric(14,2)` | Totals, payments, credit limits, journal lines, allocations | `sales.total`, `purchases.total`, `purchase_orders.total`, `credit_notes.total`, `expenses.total`, `payroll_profiles.base_salary`, `payroll_settlements.{base_amount,additions_total,deductions_total,net_total}`, `payroll_settlement_items.amount`, `payments.total`, `payment_tenders.amount`, `journal_lines.debit`, `journal_lines.credit`, `ledger_allocations.amount`, `customers.credit_limit` |
| `numeric(20,2)` | Derived ledger view balances, lifetime totals, running balances, aging buckets, and cumulative aggregates | `ledger_wallet_balances.balance`, `ledger_party_balances.{balance,charged_total,credited_total,outstanding_total,available_credit}`, `ledger_expense_balances.{paid_total,outstanding_total}`, `ledger_payroll_settlement_balances.{paid_total,outstanding_total}`, `ledger_employee_balances.{accrued_total,paid_total,allocated_total,payable_balance,advance_credit,net_balance}` |

**Unit.** Every money column is a decimal with two fractional digits, and every
quantity a decimal with three. Rust uses `rust_decimal::Decimal`, and decimals
cross HTTP as strings, never floats.

**Where rounding happens: the Rust service layer (`src/money.rs`).**
- `round_money` rounds half-away-from-zero to 2 decimals and normalizes `-0.00`
  to `0.00`.
- Each line total is `round_money(quantity * unit_price)` — rounded once per
  line.
- Document totals sum already-rounded line subtotals via
  `checked_document_total`.
- Inputs with more than 2 money decimals or 3 quantity decimals are rejected
  with `422`, never silently truncated.

## Invariants

Document headers and lines enforce these constraints at the schema level:

| Constraint | Rule |
|---|---|
| `sales_completed_has_timestamp` | `status <> 'completed' OR completed_at IS NOT NULL` |
| `sales_completed_has_total` | `status <> 'completed' OR total IS NOT NULL` |
| `sales_customer_name_needs_its_customer` | `customer_id IS NOT NULL OR customer_name IS NULL` |
| `sales_customer_tax_id_needs_its_customer` | `customer_id IS NOT NULL OR customer_tax_id IS NULL` |
| `sales_customer_tax_id_not_blank` | `customer_tax_id IS NULL OR btrim(customer_tax_id) <> ''` |
| `sales_doc_number_matches_status` | `(status <> 'completed' OR doc_number IS NOT NULL) AND (status <> 'draft' OR doc_number IS NULL)` |
| `sales_doc_number_positive` | `doc_number IS NULL OR doc_number > 0` |
| `sales_idempotency_key_not_blank` | `idempotency_key IS NULL OR btrim(idempotency_key) <> ''` |
| `sales_idempotency_key_only_when_completed` | `idempotency_key IS NULL OR status = 'completed'` |
| `sales_total_not_negative` | `total IS NULL OR total >= 0` |
| `sale_items_product_name_not_blank` | `btrim(product_name) <> ''` |
| `sale_items_sku_not_blank` | `sku IS NULL OR btrim(sku) <> ''` |
| `sale_items_unit_code_not_blank` | `btrim(unit_code) <> ''` |
| `purchases_completed_has_supplier` | `status <> 'completed' OR (supplier_id IS NOT NULL AND supplier_name IS NOT NULL)` |
| `purchases_completed_has_timestamp` | `status <> 'completed' OR completed_at IS NOT NULL` |
| `purchases_completed_has_total` | `status <> 'completed' OR total IS NOT NULL` |
| `purchases_doc_number_matches_status` | `(status <> 'completed' OR doc_number IS NOT NULL) AND (status <> 'draft' OR doc_number IS NULL)` |
| `purchases_doc_number_positive` | `doc_number IS NULL OR doc_number > 0` |
| `purchases_supplier_name_needs_its_supplier` | `supplier_name IS NULL OR supplier_id IS NOT NULL` |
| `purchases_supplier_tax_id_needs_its_supplier` | `supplier_id IS NOT NULL OR supplier_tax_id IS NULL` |
| `purchases_supplier_tax_id_not_blank` | `supplier_tax_id IS NULL OR btrim(supplier_tax_id) <> ''` |
| `purchases_idempotency_key_not_blank` | `idempotency_key IS NULL OR btrim(idempotency_key) <> ''` |
| `purchases_idempotency_key_only_when_completed` | `idempotency_key IS NULL OR status = 'completed'` |
| `purchases_total_not_negative` | `total IS NULL OR total >= 0` |
| `purchase_items_product_name_not_blank` | `btrim(product_name) <> ''` |
| `purchase_items_sku_not_blank` | `sku IS NULL OR btrim(sku) <> ''` |
| `purchase_items_unit_code_not_blank` | `btrim(unit_code) <> ''` |
| `purchase_orders_status_valid` | `status IN ('draft', 'confirmed', 'converted', 'cancelled')` |
| `purchase_orders_doc_number_matches_status` | `(status = 'draft' AND doc_number IS NULL) OR (status <> 'draft' AND doc_number IS NOT NULL)` |
| `purchase_orders_doc_number_positive` | `doc_number IS NULL OR doc_number > 0` |
| `purchase_orders_supplier_name_not_blank` | `supplier_name IS NULL OR btrim(supplier_name) <> ''` |
| `purchase_orders_supplier_tax_id_not_blank` | `supplier_tax_id IS NULL OR btrim(supplier_tax_id) <> ''` |
| `purchase_orders_supplier_name_required` | `status = 'draft' OR supplier_name IS NOT NULL` |
| `purchase_orders_total_not_negative` | `total >= 0` |
| `purchase_orders_status_audit_consistent` | `draft` has no confirm/cancel/convert audit fields; `confirmed` has `confirmed_at/by` only; `converted` adds `converted_at`; `cancelled` keeps `confirmed_at/by` and has `cancelled_at/by` instead of `converted_at` |
| `purchase_order_items_product_name_not_blank` | `btrim(product_name) <> ''` |
| `purchase_order_items_sku_not_blank` | `sku IS NULL OR btrim(sku) <> ''` |
| `purchase_order_items_unit_code_not_blank` | `btrim(unit_code) <> ''` |
| `purchase_order_items_quantity_positive` | `quantity > 0` |
| `purchase_order_items_unit_cost_positive` | `unit_cost > 0` |
| `credit_notes_doc_number_positive` | `doc_number > 0` |
| `purchase_returns_doc_number_positive` | `doc_number > 0` |
| `credit_note_items_product_name_not_blank` | `btrim(product_name) <> ''` |
| `credit_note_items_sku_not_blank` | `sku IS NULL OR btrim(sku) <> ''` |
| `credit_note_items_unit_code_not_blank` | `btrim(unit_code) <> ''` |
| `purchase_return_items_product_name_not_blank` | `btrim(product_name) <> ''` |
| `purchase_return_items_sku_not_blank` | `sku IS NULL OR btrim(sku) <> ''` |
| `purchase_return_items_unit_code_not_blank` | `btrim(unit_code) <> ''` |
| `stock_adjustments_doc_number_positive` | `doc_number > 0` |
| `stock_adjustments_note_not_blank` | `btrim(note) <> ''` |
| `stock_adjustments_idempotency_pair` | `(idempotency_key IS NULL) = (idempotency_hash IS NULL)` |
| `stock_adjustments_reversal_fields_consistent` | Reversal fields are all absent or all present (with the reversal idempotency pair matching) |
| `stock_adjustment_items_quantity_positive` | `quantity > 0` |
| `stock_adjustment_items_unit_cost_not_negative` | `unit_cost IS NULL OR unit_cost >= 0` |
| `stock_adjustment_items_note_not_blank` | `note IS NULL OR btrim(note) <> ''` |
| `expense_categories_name_not_blank` | `btrim(name) <> ''` |
| `expenses_doc_number_positive` | `doc_number > 0` |
| `expenses_document_type_valid` | `document_type IN ('invoice', 'receipt', 'ticket', 'tax_bill', 'other')` |
| `expenses_payee_name_not_blank` | `btrim(payee_name) <> ''` |
| `expenses_external_reference_not_blank` | `external_reference IS NULL OR btrim(external_reference) <> ''` |
| `expenses_description_not_blank` | `btrim(description) <> ''` |
| `expenses_note_not_blank` | `note IS NULL OR btrim(note) <> ''` |
| `expenses_total_positive` | `total > 0` |
| `expenses_idempotency_key_not_blank` | `idempotency_key IS NULL OR btrim(idempotency_key) <> ''` |
| `payroll_profiles_pay_frequency_valid` | `pay_frequency IN ('monthly', 'biweekly', 'weekly', 'daily')` |
| `payroll_profiles_base_salary_not_negative` | `base_salary >= 0` |
| `payroll_profiles_note_not_blank` | `note IS NULL OR btrim(note) <> ''` |
| `payroll_settlements_doc_number_positive` | `doc_number > 0` |
| `payroll_settlements_period_order_check` | `period_end >= period_start` |
| `payroll_settlements_due_date_check` | `due_date IS NULL OR due_date >= settlement_date` |
| `payroll_settlements_base_amount_not_negative` | `base_amount >= 0` |
| `payroll_settlements_additions_total_not_negative` | `additions_total >= 0` |
| `payroll_settlements_deductions_total_not_negative` | `deductions_total >= 0` |
| `payroll_settlements_net_total_valid` | `net_total > 0 AND net_total = base_amount + additions_total - deductions_total` |
| `payroll_settlements_note_not_blank` | `note IS NULL OR btrim(note) <> ''` |
| `payroll_settlements_idempotency_key_not_blank` | `idempotency_key IS NULL OR btrim(idempotency_key) <> ''` |
| `payroll_settlement_items_position_not_negative` | `position >= 0` |
| `payroll_settlement_items_kind_valid` | `kind IN ('addition', 'deduction')` |
| `payroll_settlement_items_label_not_blank` | `btrim(label) <> ''` |
| `payroll_settlement_items_amount_positive` | `amount > 0` |

Database triggers enforce the double-entry sub-ledger invariants across rows:

- **Double-entry balance (`DEFERRABLE INITIALLY DEFERRED`)**:
  `assert_journal_entry_balanced` runs at commit for every `journal_entries` /
  `journal_lines` insert, guaranteeing at least 2 lines and
  `SUM(debit) = SUM(credit)`.
- **Append-only immutability**: `ledger_accounts`, `journal_entries`,
  `journal_lines`, and `ledger_allocations` refuse `UPDATE` and `DELETE`
  (`ledger_is_append_only`). `reverses_entry_id` supports single non-self
  contra-entries (`UNIQUE (reverses_entry_id)` and
  `journal_entries_not_self_reversal`); `journal_entries_reversal_link` requires
  `entry_type = 'reversal'` exactly when `reverses_entry_id` is set, and
  `journal_entries_validate_before_insert` rejects reversing another reversal
  entry (`entry_type = 'reversal'`).
- **Debit note append-only consistency**: `debit_notes_no_update` and
  `debit_note_items_no_update` (calling `debit_notes_are_append_only`) refuse
  `UPDATE` and `DELETE`. Deferred constraint triggers `debit_notes_consistent`
  and `debit_note_items_consistent` (`assert_debit_note_consistent`) run at
  commit, require at least one item, `SUM(delta_amount) = debit_notes.total`,
  every item's sale to match the header, the sale to be completed, and the sale
  customer to match the header. CHECKs pin `total <> 0`, `unpaid_ratio` in
  `(0, 1]`, positive baseline basket total, non-negative new basket total, and
  `trigger_source` in `receipt`/`manual_customer`/`manual_batch`.
- **Reversal mirroring (`DEFERRABLE INITIALLY DEFERRED`)**: a `reversal` entry
  posts only `reversal_leg` lines (`journal_lines_validate_before_insert`),
  preserving `payment_method_id` and linking each mirrored line 1:1 back to its
  original line in the reversed entry via `counterpart_line_id` (enforced by
  `journal_lines_one_reversal_per_line`, separate from
  `journal_lines_one_ar_ap_per_cash_leg` for non-reversal lines).
  `assert_journal_entry_balanced` rejects a reversal at commit unless its
  per-account debit and credit totals exactly mirror the reversed entry.
- **Idempotency pair hygiene**: `journal_entries_idempotency_pair` requires
  `idempotency_scope` and non-blank `idempotency_key` to be set together (or
  all three idempotency columns `NULL`), with a partial unique index
  `journal_entries_idempotency_uniq` on `(idempotency_scope, idempotency_key)`.
  Completion retries use `sales.idempotency_key` / `purchases.idempotency_key`,
  each guarded by the matching not-blank and completed-only CHECKs and a partial
  unique index (`sales_idempotency_key_unique`, `purchases_idempotency_key_unique`)
  that allows any number of `NULL` keys.
- **Allocation validation & ceilings**: `ledger_allocations` only connects a
  credit source (`payment`, `return_credit`, `price_credit`) to a valid target
  (`charge`, `return_refund`, `credit_refund`) on the **same
  `ledger_accounts.id`** (`customer_ar`, `supplier_ap`, `expense_payable`, or
  `employee_ap`) where neither the source nor the target journal entry has been
  reversed. On `expense_payable` the link is restricted to `payment -> charge`
  between entries sharing the same non-null `expense_id`; on `employee_ap` it is
  restricted to `payment -> charge` between entries on the same employee account;
  `price_credit` is restricted to `customer_ar` and may only target a `charge`
  line (`ledger_allocations_validate_before_insert`). A `return_refund`
  target must be funded by the `return_credit` line of the same journal entry,
  and active allocations (ignoring allocations whose opposite side's entry is
  reversed) never exceed either the source line amount or the target line amount
  (checked on insert and again deferred at commit).
- **Full refund attribution (`DEFERRABLE INITIALLY DEFERRED`)**: every
  `return_refund` and `credit_refund` line must have `SUM(allocations) = line
  amount` before commit, ensuring no unattributed refund can exist.
- **Document ceiling checks (`DEFERRABLE INITIALLY DEFERRED`)**:
  `credit_notes_total_ceiling_check` requires a completed sale and limits the
  sum of its active (non-reversed) credit notes to
  `GREATEST(sales.total + Σ active debit_notes.total, 0)`;
  `purchase_returns_total_ceiling_check` requires a completed purchase and
  limits the sum of its active (non-reversed) returns to the purchase `total`.
  `credit_note_items_fit_sale_line_check` enforces the raw frozen `unit_price`
  on unrevalued lines and the effective-price window/`line_total` ceiling on
  revalued lines, and excludes reversed return documents, reversed debit notes
  and freed quantities so returns can be re-credited;
  `debit_note_reversal_fits_credit_notes` rejects a debit-note reversal that
  would leave active credit notes above the restored sale total or line caps.
  `purchase_return_items_fit_purchase_line_check` likewise excludes reversed
  purchase returns when capping per-line quantities.
- **Return line-item integrity**: `credit_note_items` and
  `purchase_return_items` carry `sale_id`/`sale_item_id` and
  `purchase_id`/`purchase_item_id` (`migrations/0001_init.sql:530-540`,
  `:722-732`). `UNIQUE (credit_note_id, sale_item_id)` (`:1047`) and
  `UNIQUE (purchase_return_id, purchase_item_id)` (`:1159`) keep one line per
  document and original line item. Composite foreign keys bind each return line
  to its document and to the exact original sale/purchase line and product
  (`credit_note_items_credit_note_sale_fkey` `:1263`,
  `credit_note_items_sale_item_fkey` `:1271`,
  `purchase_return_items_purchase_return_purchase_fkey` `:1375`,
  `purchase_return_items_purchase_item_fkey` `:1383`), all `ON DELETE RESTRICT`
  and backed by `UNIQUE (id, sale_id)` (`:1063`),
  `UNIQUE (sale_id, id, product_id)` (`:1207`), `UNIQUE (id, purchase_id)`
  (`:1175`), and `UNIQUE (purchase_id, id, product_id)` (`:1143`). Deferred
  triggers `credit_note_items_fit_sale_line_check` (`:2794-2797`, function
  `credit_note_items_fit_sale_line()` at `:2654-2689`) and
  `purchase_return_items_fit_purchase_line_check` (`:2799-2802`, function
  `purchase_return_items_fit_purchase_line()` at `:2691-2726`) cap the
  cumulative quantity per original line item at the original line's quantity
  (credit notes check the effective adjusted price window on revalued lines; the
  purchase-return trigger requires frozen `unit_cost`); the purchase-return trigger reads
  the purchase line with `FOR NO KEY UPDATE` (`:2703`) so concurrent writers
  serialize before the sum check. Both return item tables also freeze the
  parent line's `product_name`/`sku`/`unit_code` snapshot, pinned by the six
  not-blank CHECKs above; the credit-note and purchase-return summaries expose
  the parent's frozen `customer_tax_id` / `supplier_tax_id` directly. Btree
  indexes `credit_note_items_sale_item_idx` (`:1531`) and
  `purchase_return_items_purchase_item_idx` (`:1706`) back the per-line sums and
  lookups.
- **Purchase-order immutability and 1:1 link**: `purchase_orders_prevent_closed_mutation`
  (`purchase_orders_closed_are_immutable`) allows `draft -> confirmed` and
  `draft -> draft` updates, allows a `draft` `DELETE`, and lets a `confirmed`
  row move only to `converted` or `cancelled` while leaving `id`, `doc_number`,
  `supplier_id`, supplier snapshots, `total`, `note`, `created_by`, `created_at`,
  `confirmed_by` and `confirmed_at` unchanged; every other update or non-draft
  delete raises. `purchase_order_items_prevent_closed_mutation`
  (`purchase_order_items_closed_order_are_immutable`) takes the parent order
  `FOR SHARE` and rejects inserts, updates or deletes once the parent is not a
  `draft`. `purchases.purchase_order_id` is a nullable `ON DELETE RESTRICT` FK
  with partial unique index `purchases_one_per_purchase_order`, enforcing one
  purchase per Pedido and one Pedido per purchase. Migration 0004 redefines
  `purchases_one_open_draft_per_user_idx` as a partial unique index on
  `created_by` `WHERE status = 'draft' AND purchase_order_id IS NULL`, so the
  one-open-manual-draft rule ignores linked conversion drafts and both can
  coexist for the same user. `product_supplier_costs.is_preferred` is guarded by
  partial unique index `product_supplier_costs_one_preferred_per_product` on
  `(product_id) WHERE is_preferred`.
- **Expenses immutability and accrual reversal guard**: `expenses_are_immutable`
  (`expenses_prevent_delete_or_immutable_update`, migration 0006) rejects
  `DELETE` and rejects any update to `id`, `doc_number`, `category_id`,
  `supplier_id`, `payee_name`, `document_type`, `description`, `expense_date`,
  `total`, `idempotency_key`, `created_by`, or `created_at`; only `due_date`,
  `external_reference`, `note`, and `updated_at` may change.
  `journal_entries_validate_before_insert` rejects reversing a first-class
  `entry_type = 'expense'` accrual while any active (non-reversed source entry)
  `ledger_allocations` row targets its `expense_payable` `charge` line. The
  `expense_payable` line rules in `journal_lines_validate_before_insert` require
  `charge` credits without `counterpart_line_id` and `payment` debits with a
  same-entry `counterpart_line_id` pointing to a wallet `cash_leg`; a wallet
  `cash_leg` on a first-class expense entry requires `payment_method_id`.
- **Payroll profile, settlement, and item invariants**:
  `payroll_profiles_prevent_delete_or_user_change` forbids `DELETE` and rejects
  changes to `id`, `user_id`, `ledger_account_id`, and `created_at`;
  `payroll_profiles_ledger_account_matches_kind` requires the profile's
  `ledger_account_id` to be kind `employee_ap`.
  `payroll_settlements_prevent_delete_or_immutable_update` forbids `DELETE` and
  allows only `due_date`, `note`, and `updated_at` updates;
  `payroll_settlement_items_append_only` forbids `UPDATE` and `DELETE`; deferred
  constraint triggers `payroll_settlements_items_match_totals` require item
  `addition`/`deduction` sums to equal header `additions_total`/`deductions_total`.
  `journal_entries_validate_before_insert` pins a `payroll` accrual's
  `expense_leg` line to `payroll_expenses` and its `charge` line to the
  settlement profile's `employee_ap` account, and pins a settlement-directed
  `payment` entry's `employee_ap` lines to that profile's account;
  `payments_validate_before_insert` verifies `employee_payment` entry type,
  profile/settlement ownership, and the profile's `employee_ap` payment line on
  the backing entry.
- **Actor foreign keys**: all seventeen operational/ledger actor columns
  (`sales.created_by`, `sales.completed_by`, `purchases.created_by`,
  `purchases.completed_by`, `purchase_orders.created_by`,
  `purchase_orders.confirmed_by`, `purchase_orders.cancelled_by`,
  `credit_notes.created_by`, `debit_notes.created_by`,
  `purchase_returns.created_by`, `expenses.created_by`,
  `payroll_settlements.created_by`, `stock_movements.created_by`,
  `stock_adjustments.created_by`, `stock_adjustments.reversed_by`,
  `journal_entries.created_by`, `payments.created_by`) enforce
  `REFERENCES public.users(id) ON DELETE RESTRICT`, consistent with soft
  deactivation (`users.is_active`); `login_attempts.username` remains
  intentionally unlinked from `users`.
- **Stock movement source integrity**: `stock_movements.signed_quantity` (the
  generated stored sign column) covers all 12 `movement_reason` values; every
  stock-sum query reads it. `stock_movements` carries five nullable typed
  document FKs (`sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`,
  `stock_adjustment_id`), each `REFERENCES ... ON DELETE RESTRICT` and backed by
  a partial btree index (`stock_movements_sale_id_idx`,
  `stock_movements_purchase_id_idx`, `stock_movements_credit_note_id_idx`,
  `stock_movements_purchase_return_id_idx`,
  `stock_movements_stock_adjustment_id_idx`). `stock_movements_single_source`
  allows at most one non-null source per movement, and
  `stock_movements_source_matches_reason` binds `return`/`credit_note_reversal`
  to `credit_note_id`, `purchase_return`/`purchase_return_reversal` to
  `purchase_return_id`, `adjustment_out`/`adjustment_reversal`/`adjustment_out_reversal`/`loss_reversal`
  to `stock_adjustment_id`, permits `stock_adjustment_id` on legacy
  `adjustment`/`loss` rows, and forbids the other sources on each reason.
  Migration `0017` adds `stock_movements_require_document_source` (`NOT VALID`):
  new `sale` rows require `sale_id`, new `purchase` rows require `purchase_id`,
  and new `adjustment`/`loss` rows require `stock_adjustment_id`; historical
  sourceless rows remain readable, but the manual sourceless movement endpoint
  is retired.
- **Stock adjustment immutability and integrity**: `stock_adjustments_no_rewrite`
  forbids `DELETE` and rejects every update except one `unreversed -> reversed`
  transition; `stock_adjustment_items_no_update` forbids `UPDATE`/`DELETE`;
  `stock_adjustment_items_enforce_direction` reads the header and rejects `in`
  items for `damage`/`expiration`/`loss` and (migration `0017`) rejects any new
  item on a reversed adjustment; `stock_adjustment_items_quantity_valid` runs
  `product_quantities_are_valid()` so services and fractional whole-unit
  quantities are refused; and `products_keep_their_quantity_history_valid()`
  refuses a service conversion or non-fractional unit move while fractional
  adjustment-item history exists.
- **Journal entry document source integrity**: `journal_entries` carries seven
  nullable typed document FKs (`sale_id`, `purchase_id`, `credit_note_id`,
  `debit_note_id`, `purchase_return_id`, `expense_id`,
  `payroll_settlement_id`), each `REFERENCES ... ON DELETE RESTRICT` and backed
  by partial unique btree indexes (`journal_entries_one_per_sale`,
  `journal_entries_one_per_purchase`, `journal_entries_one_per_credit_note`,
  `journal_entries_one_per_debit_note` on `debit_note_id` where non-null and
  `reverses_entry_id IS NULL`, `journal_entries_one_per_purchase_return`,
  `journal_entries_one_per_expense` on `(expense_id) WHERE expense_id IS NOT
  NULL AND entry_type = 'expense'`, and
  `journal_entries_one_per_payroll_settlement` on `(payroll_settlement_id)
  WHERE payroll_settlement_id IS NOT NULL AND entry_type = 'payroll'`) so one
  document posts at most one entry of each kind.
  `journal_entries_single_source` allows at most one non-null source per entry,
  and `journal_entries_source_matches_type` requires `sale_completion` to carry
  `sale_id`, `purchase_completion` `purchase_id`, `credit_note`
  `credit_note_id`, `debit_note` `debit_note_id`, `purchase_return`
  `purchase_return_id`, and `payroll` to carry `payroll_settlement_id` with every
  other document FK NULL; `expense` requires `expense_id` with no other document
  (including `payroll_settlement_id`), while `payment` entries may set either no
  document, `expense_id`, or `payroll_settlement_id` and leave the others NULL;
  `receipt`/`credit_refund`/`wallet_adjustment`/`reversal` leave all seven NULL.
  `journal_entries_expense_id_idx` backs expense lookups, the partial unique
  debit-note index backs note ledger entries, and the partial unique payroll
  index backs settlement accrual lookups.
- **Operational payment integrity & ledger parity**: `payments` and
  `payment_tenders` are append-only (`payments_append_only`,
  `payment_tenders_append_only`) and map operational cash flows 1:1 onto the
  sub-ledger (`payments.journal_entry_id UNIQUE`,
  `payment_tenders.journal_line_id UNIQUE`). On `payments`, CHECK constraints
  pin valid `kind` (10 operational kinds, including `expense_payment` and
  `employee_payment`),
  `direction` (`inflow`/`outflow`), positive `total` and `doc_number`,
  non-blank optional `note`, at most one party (`payments_single_party`), at
  most one document (`payments_single_document`), and exact shape per kind
  (`payments_shape_matches_kind`, allowing nullable `customer_id` on walk-in
  `sale_payment` and `credit_note_refund`, requiring `supplier_id` on
  `purchase_payment` and `purchase_return_refund`, requiring `expense_payment`
  to be `outflow` with `expense_id NOT NULL` and customer/supplier FKs `NULL`,
  and requiring `employee_payment` to be `outflow` with `payroll_profile_id NOT
  NULL`, customer/supplier FKs `NULL`, no sale/purchase/return/credit-note/
  expense link, and optional `payroll_settlement_id`); four partial unique
  indexes (`payments_one_per_sale`, `payments_one_per_purchase`,
  `payments_one_per_credit_note`, `payments_one_per_purchase_return`) cap each
  document at one operational payment, while partial indexes
  `payments_payroll_profile_id_idx` and `payments_payroll_settlement_id_idx`
  back payroll lookups. `BEFORE INSERT` triggers verify journal entry type,
  document FK parity, and document party parity on `payments`
  (`payments_validate_before_insert`, including `expense_payment` expecting an
  `entry_type = 'payment'` journal entry with the same `expense_id`, and
  `employee_payment` expecting an `entry_type = 'payment'` entry, matching
  profile/settlement ownership, and the profile's `employee_ap` payment line), and
  verify same-entry `cash_leg`,
  `payment_method_id`, `wallet_id` (`wallets.ledger_account_id`), and
  direction/amount side (`inflow` => debit, `outflow` => credit) on
  `payment_tenders` (`payment_tenders_validate_before_insert`).
  `DEFERRABLE INITIALLY DEFERRED` constraint triggers
  (`payments_consistency_check`, `payment_tenders_consistency_check` via
  `assert_payment_consistent`) enforce at commit that every payment has at
  least one tender, `SUM(payment_tenders.amount) = payments.total`,
  `COUNT(payment_tenders) = COUNT(cash_leg lines on payments.journal_entry_id)`,
  and that party-only kinds (`customer_receipt`, `customer_credit_refund`,
  `supplier_payment`, `supplier_credit_refund`) reference a journal entry whose
  lines touch that party's `ledger_account_id`.
- **Sequential document numbers & UI prefixes**: `sales.doc_number`,
  `purchases.doc_number`, `purchase_orders.doc_number`,
  `credit_notes.doc_number`, `debit_notes.doc_number`,
  `purchase_returns.doc_number`, `stock_adjustments.doc_number`,
  `payments.doc_number`, `expenses.doc_number`,
  and `payroll_settlements.doc_number` store plain positive `bigint` values
  from independent PostgreSQL sequences (`sales_doc_number_seq`,
  `purchases_doc_number_seq`, `purchase_orders_doc_number_seq`,
  `credit_notes_doc_number_seq`, `debit_notes_doc_number_seq`,
  `purchase_returns_doc_number_seq`, `stock_adjustments_doc_number_seq`,
  `payments_doc_number_seq`, `expenses_doc_number_seq`,
  `payroll_settlements_doc_number_seq`) — `NULL` on
  open sale, purchase and Pedido drafts and assigned on completion,
  confirmation, issue, expense creation, or settlement creation without stored
  prefixes. The UI formats the sale, purchase, return, adjustment and payment
  numbers per active locale via `formatDocNumber` (`frontend/src/lib/i18n/core.ts`): `en`
  uses `S-`, `P-`, `CN-`, `DN-`, `PR-`, `ADJ-`, `PAY-`; `es` uses `V-`, `C-`,
  `NC-`, `ND-`, `DP-`, `AJ-`, `PAG-`. Expense and
  payroll settlement numbers are zero-padded to six digits as `EXP-XXXXXX` and
  `PAY-XXXXXX` respectively in both locales, distinct from the unpadded
  payment `PAY-`/`PAG-` numbers. A Pedido `doc_number` is shown as `#N` in `en`
  and `N.º N` in `es`, without a localized prefix.

Quantity rules follow the product's unit (`docs/adr/0014-quantity-rules-follow-the-product-unit.md`):
- **No quantity row for a service** across `stock_movements`, `sale_items`,
  `purchase_items`, `purchase_order_items`, `credit_note_items`,
  `purchase_return_items`, and `stock_adjustment_items`.
- **Whole quantities for non-fractional units** (`allows_fractional = false`),
  including `products.min_stock` and `products.max_stock`.
- **No unit change or service conversion** that would orphan existing history:
  a product cannot move to a non-fractional unit while fractional quantities
  exist, and cannot become a service while any stock movement or document line
  history exists.

## Open questions

- **Is a purchase date ever allowed to be in the future?** `purchase_date`
  defaults to `CURRENT_DATE` and is frozen when the purchase closes; no bound is
  enforced. TBD (owner: product owner).
- **Should `idempotency_key` retention be bounded?** Keys live forever on the
  append-only rows they guard. TBD (owner: engineering lead).
- **Is there a maximum number of lines per document?** None is enforced in the
  schema or the service layer. TBD (owner: engineering lead).
- **What is the archival story for closed years?** Nothing in the schema or the
  code archives or partitions by date. TBD (owner: operations).
