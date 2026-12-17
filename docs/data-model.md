---
title: Data model
owner: TBD
sources:
  - README.md
  - migrations/0001_init.sql
  - docs/adr/0015-unified-double-entry-sub-ledger.md
  - src/ledger/mod.rs
  - src/money.rs
  - src/catalog/service.rs
  - src/sales/service.rs
  - src/purchases/service.rs
  - src/customer_accounts/service.rs
  - src/supplier_accounts/service.rs
  - src/payments/service.rs
  - src/auth/service.rs
verified: ae2d5b8
status: current
---

# Data model

## How to read this document

The schema is 27 tables and 2 derived balance views in one Postgres database,
initialized by a single pre-production baseline migration
(`migrations/0001_init.sql`). From here on, schema changes are new numbered
migrations, never edits to an applied migration.

Three mechanisms enforce financial and operational integrity at the database
layer:

- **Append-only triggers** forbid `UPDATE` and `DELETE` with a `RAISE EXCEPTION`,
  so neither `stock_movements` nor any row of the unified double-entry ledger
  (`journal_entries`, `journal_lines`, `ledger_allocations`) can be rewritten.
- **Double-entry balance & allocation triggers** enforce `SUM(debit) = SUM(credit)`
  with at least two lines per `journal_entries` row (`DEFERRABLE INITIALLY DEFERRED`),
  exact allocation ceilings, and full refund attribution inside Postgres.
- **Closed-document immutability** freezes a `sales` or `purchases` header and
  its line items the moment it leaves `draft`.

## Catalog and stock

```mermaid
erDiagram
    product_groups ||--o{ products : "groups variants"
    categories ||--o{ products : "organizes"
    product_units ||--o{ products : "measures"
    products ||--o{ stock_movements : "records"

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
        numeric unit_cost
        text note
        uuid created_by
        timestamptz created_at
    }
```

`products` has no stock column. Stock is always the signed sum of
`stock_movements` (`README.md:60`). A service product has no `min_stock` and no
`group_id` (`0001:292`, `0005:64-65`). Every product and service has a `unit_id`
(`0016`): the seeded whole-number `unit` is the default, a service carries its
unit for display only, and the unit decides whether quantities may be
fractional (see [Invariants](#invariants)).

## Sales, purchases, and returns

```mermaid
erDiagram
    customers ||--o{ sales : "buys"
    sales ||--o{ sale_items : "has"
    sales ||--o{ credit_notes : "credited by"
    credit_notes ||--o{ credit_note_items : "has"
    suppliers ||--o{ purchases : "sells to the business"
    purchases ||--o{ purchase_items : "has"
    purchases ||--o{ purchase_returns : "returned by"
    purchase_returns ||--o{ purchase_return_items : "has"
    suppliers ||--o{ product_supplier_costs : "supplies at cost"
    products ||--o{ product_supplier_costs : "tracks supplier cost"
    purchases ||--o{ product_supplier_costs : "last updated by"
    products ||--o{ sale_items : "sold as"
    products ||--o{ credit_note_items : "credited as"
    products ||--o{ purchase_items : "bought as"
    products ||--o{ purchase_return_items : "returned as"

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
        sale_status status
        numeric total
        uuid customer_id FK
        text customer_name
        date due_date
        uuid created_by
        uuid completed_by
        text note
        timestamptz created_at
        timestamptz updated_at
        timestamptz completed_at
    }
    purchases {
        uuid id PK
        purchase_status status
        numeric total
        uuid supplier_id FK
        text supplier_name
        date purchase_date
        date due_date
        text external_reference
        uuid created_by
        uuid completed_by
        text note
        timestamptz created_at
        timestamptz updated_at
        timestamptz completed_at
    }
    credit_notes {
        uuid id PK
        uuid sale_id FK
        numeric total
        credit_note_surplus_mode surplus_mode
        text reason
        text idempotency_key
        uuid created_by
        timestamptz created_at
    }
    purchase_returns {
        uuid id PK
        uuid purchase_id FK
        numeric total
        purchase_return_surplus_mode surplus_mode
        text reason
        text idempotency_key
        uuid created_by
        timestamptz created_at
    }
```

## Unified double-entry ledger, wallets, and auth

All financial movements — wallet cash flows, customer AR, supplier AP, sales
revenue, purchases cost, operating expenses, and manual adjustments — live in
four append-only tables governed by ADR 0015:

```mermaid
erDiagram
    ledger_accounts ||--o| wallets : "backs 1:1"
    ledger_accounts ||--o| customers : "backs 1:1"
    ledger_accounts ||--o| suppliers : "backs 1:1"
    wallets ||--o{ payment_methods : "exposes"
    journal_entries ||--|{ journal_lines : "balances"
    journal_entries ||--o| journal_entries : "reverses"
    ledger_accounts ||--o{ journal_lines : "posts to"
    payment_methods ||--o{ journal_lines : "tendered via"
    journal_lines ||--o| journal_lines : "counterpart_line_id"
    journal_lines ||--o{ ledger_allocations : "source_line_id"
    journal_lines ||--o{ ledger_allocations : "target_line_id"
    users ||--o{ sessions : "owns"

    ledger_accounts {
        uuid id PK
        ledger_account_kind kind
        posting_side normal_side
        timestamptz created_at
    }
    journal_entries {
        uuid id PK
        bigint seq
        journal_entry_type entry_type
        text source_type
        uuid source_id
        uuid reverses_entry_id FK
        uuid idempotency_scope
        text idempotency_key
        text idempotency_hash
        text note
        uuid created_by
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
        uuid document_id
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
        timestamptz updated_at
    }
```

Four system control accounts are seeded in `ledger_accounts` by
`migrations/0001_init.sql`: `sales_revenue` (`revenue`, credit normal),
`purchases_cost` (`purchases`, debit normal), `operating_expenses` (`expense`,
debit normal), and `manual_adjustments` (`adjustment`, credit normal).

Two SQL views derive live balances from the ledger with zero duplication:
- `ledger_wallet_balances`: `SUM(debit - credit)` per `wallets.id`.
- `ledger_party_balances`: `(account_id, balance, available_credit)` per
  `customer_ar` / `supplier_ap` account, consumed identically by list, detail,
  receivables/payables reports, and account statement endpoints.

`app_settings` and `business_profile` are singletons (`id boolean PRIMARY KEY
CHECK (id)`). `business_profile` stores store identity, contact, owner-only bank
data, and optional logo bytes (`logo_data <= 512 KiB`, paired with magic-byte
detected `logo_content_type`). `login_attempts` intentionally has no foreign key
to `users` so failed login tracking cannot enumerate accounts.

## Conventions shared by every table

- Identifiers are `uuid` with no database default: every insert passes its own
  UUIDv7 id.
- Timestamps are `timestamp with time zone` defaulting to `now()`.
- `created_at` / `updated_at` on mutable tables are maintained by the
  `set_updated_at()` trigger, never by the `UPDATE` statement.
- Enum types are Postgres enums (`user_role`, `sale_status`, `purchase_status`,
  `product_kind`, `movement_reason`, `credit_note_surplus_mode`,
  `purchase_return_surplus_mode`, `ledger_account_kind`, `posting_side`,
  `journal_entry_type`, `journal_line_kind`).

## Data dictionary

| Table / View | Purpose | Key columns | Written by | Append-only |
|---|---|---|---|---|
| `products` | The sellable or stockable unit; the atomic SKU | `id uuid PK`, `kind product_kind`, `sku text` (partial unique), `barcode text` (partial unique), `price numeric(12,2)`, `cost numeric(12,2)`, `min_stock numeric(12,3)`, `group_id`, `category_id`, `unit_id NOT NULL` | `catalog::service` | No — mutable; deactivation is a flag |
| `product_units` | Editable units of measure (`unit`, `g`, `kg`, `ml`, `l`, `m`, plus shop-defined); `code` and `allows_fractional` are immutable | `id uuid PK`, `code text`, `name text`, `allows_fractional boolean`, `is_active boolean` | `catalog::service` | No — `name`/`is_active` only |
| `product_groups` | Named variant groups with `share_cost`, `share_price` and `share_category` flags | `id uuid PK`, `name text`, `share_cost boolean`, `share_price boolean`, `share_category boolean` | `catalog::service` | No |
| `categories` | Flat 1:N taxonomy above products and services | `id uuid PK`, `name text` (case-insensitive unique) | `catalog::service` | No |
| `stock_movements` | The stock ledger; stock is derived from it, never stored | `id uuid PK`, `product_id`, `reason movement_reason`, `quantity numeric(12,3) > 0`, `unit_cost numeric(12,2)` | `catalog`, `sales`, `purchases`, `credit_notes`, `purchase_returns` | **Yes** — `stock_movements_no_update` |
| `customers` | Counterparty with optional credit limit, payment terms, and 1:1 `customer_ar` account | `id uuid PK`, `name`, `tax_id`, `credit_limit numeric(14,2)`, `payment_term_days`, `ledger_account_id uuid UNIQUE` | `customers::service` | No |
| `suppliers` | Counterparty on the buying side with 1:1 `supplier_ap` account | `id uuid PK`, `name`, `tax_id`, `credit_limit numeric(14,2)`, `payment_term_days`, `ledger_account_id uuid UNIQUE` | `suppliers::service` | No |
| `product_supplier_costs` | Latest and previous distinct positive unit cost per `(product_id, supplier_id)` | `product_id PK`, `supplier_id PK`, `current_cost`, `previous_cost`, `last_purchase_id` | `purchases::repository::complete` | No — upserted on purchase completion |
| `sales` | Sale document (`draft`, `completed`, `cancelled`) | `id uuid PK`, `status`, `total numeric(14,2)`, `customer_id`, `customer_name`, `due_date` | `sales::service` | Frozen once closed |
| `sale_items` | Lines of a sale | `id uuid PK`, `sale_id`, `product_id`, `quantity`, `unit_price` | `sales::service` | Frozen once closed |
| `credit_notes` | Partial or full credit against a completed sale | `id uuid PK`, `sale_id`, `total`, `surplus_mode`, `reason`, `idempotency_key` | `credit_notes::service` | **Yes** — `credit_notes_no_update` |
| `credit_note_items` | Lines of a credit note | `id uuid PK`, `credit_note_id`, `product_id`, `quantity`, `unit_price` | `credit_notes::service` | **Yes** — `credit_note_items_no_update` |
| `purchases` | Purchase document (`draft`, `completed`, `cancelled`) | `id uuid PK`, `status`, `total`, `supplier_id`, `supplier_name`, `purchase_date`, `due_date`, `external_reference` | `purchases::service` | Frozen once closed |
| `purchase_items` | Lines of a purchase | `id uuid PK`, `purchase_id`, `product_id`, `quantity`, `unit_cost` | `purchases::service` | Frozen once closed |
| `purchase_returns` | Partial or full return against a completed purchase | `id uuid PK`, `purchase_id`, `total`, `surplus_mode`, `reason`, `idempotency_key` | `purchase_returns::service` | **Yes** — `purchase_returns_no_update` |
| `purchase_return_items` | Lines of a purchase return | `id uuid PK`, `purchase_return_id`, `product_id`, `quantity`, `unit_cost` | `purchase_returns::service` | **Yes** — `purchase_return_items_no_update` |
| `wallets` | Where cash sits, backed 1:1 by a `wallet` ledger account | `id uuid PK`, `name`, `ledger_account_id uuid UNIQUE`, `is_active` | `payments::service` | No |
| `payment_methods` | Named tender pointing at a default wallet | `id uuid PK`, `name`, `wallet_id`, `is_active` | `payments::service` | No |
| `ledger_accounts` | Unified chart of accounts: wallets, `customer_ar`, `supplier_ap`, and 4 seeded control accounts | `id uuid PK`, `kind ledger_account_kind`, `normal_side posting_side` | `ledger::create_account` (called on wallet/customer/supplier creation) + migration seed | Immutable kind/normal side |
| `journal_entries` | Atomic double-entry accounting events with deterministic global `seq` | `id uuid PK`, `seq bigint GENERATED ALWAYS`, `entry_type`, `source_type`, `source_id`, `reverses_entry_id`, `idempotency_scope`, `idempotency_key`, `idempotency_hash` | `ledger::post_entry` (called by `payments`, `sales`, `purchases`, `customer_accounts`, `supplier_accounts`, `credit_notes`, `purchase_returns`) | **Yes** — `journal_entries_append_only` |
| `journal_lines` | Balanced debit/credit legs of a journal entry | `id uuid PK`, `entry_id`, `line_no`, `account_id`, `line_kind`, `debit numeric(14,2)`, `credit numeric(14,2)`, `document_id`, `payment_method_id`, `counterpart_line_id` | `ledger::post_entry` | **Yes** — `journal_lines_append_only` |
| `ledger_allocations` | Sub-ledger links from credit sources (`payment`, `return_credit`) to targets (`charge`, `return_refund`, `credit_refund`) | `id uuid PK`, `source_line_id`, `target_line_id` (unique pair), `amount numeric(14,2) > 0` | `ledger::insert_allocations` | **Yes** — `ledger_allocations_append_only` |
| `ledger_party_balances` (view) | Derived `(balance, available_credit)` per `customer_ar`/`supplier_ap` account | `account_id`, `balance`, `available_credit` | Derived on read | Read-only view |
| `ledger_wallet_balances` (view) | Derived wallet balance (`SUM(debit - credit)`) per wallet | `wallet_id`, `balance` | Derived on read | Read-only view |
| `users` | Login identity, public operator label and role | `id uuid PK`, `username citext`, `display_name`, `email citext`, `password_hash`, `role`, `is_active` | `auth::service` | No — soft deactivation |
| `sessions` | Live sessions keyed by SHA-256 of cookie token | `token_hash bytea PK`, `user_id`, `user_agent`, `expires_at` | `auth::service` | No |
| `login_attempts` | Per-username brute-force counter and lockout (no FK to `users`) | `username citext PK`, `failed_count`, `window_start`, `blocked_until` | `ratelimit::AccountLimiter` | No |
| `app_settings` | Singleton store timezone, locale, and hour format | `id boolean PK`, `timezone`, `locale`, `time_format` | `settings::service` | No |
| `business_profile` | Singleton store identity, contact, bank details, and logo bytes | `id boolean PK`, `business_name`, `logo_data`, `logo_content_type`, … | `business_profile::service` | No |

## Money: types, units and where rounding happens

**Column types.** Three precisions, stated once in `src/money.rs` and enforced
by the column definitions:

| Precision | Holds | Examples |
|---|---|---|
| `numeric(12,2)` | Unit prices and unit costs | `products.price`, `products.cost`, `product_supplier_costs.*_cost`, `sale_items.unit_price`, `credit_note_items.unit_price`, `purchase_items.unit_cost`, `purchase_return_items.unit_cost` |
| `numeric(12,3)` | Quantities and minimum stock | `sale_items.quantity`, `stock_movements.quantity`, `products.min_stock` |
| `numeric(14,2)` | Totals, payments, credit limits, journal lines, allocations | `sales.total`, `purchases.total`, `credit_notes.total`, `journal_lines.debit`, `journal_lines.credit`, `ledger_allocations.amount`, `customers.credit_limit` |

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

Completed documents enforce completeness at the schema level:

| Constraint | Rule |
|---|---|
| `sales_completed_has_timestamp` | `status <> 'completed' OR completed_at IS NOT NULL` |
| `sales_completed_has_total` | `status <> 'completed' OR total IS NOT NULL` |
| `sales_customer_name_needs_its_customer` | `customer_id IS NOT NULL OR customer_name IS NULL` |
| `sales_total_not_negative` | `total IS NULL OR total >= 0` |
| `purchases_completed_has_supplier` | `status <> 'completed' OR (supplier_id AND supplier_name ARE NOT NULL)` |
| `purchases_completed_has_timestamp` | `status <> 'completed' OR completed_at IS NOT NULL` |
| `purchases_completed_has_total` | `status <> 'completed' OR total IS NOT NULL` |
| `purchases_supplier_name_needs_its_supplier` | `supplier_name IS NULL OR supplier_id IS NOT NULL` |
| `purchases_total_not_negative` | `total IS NULL OR total >= 0` |

Database triggers enforce the double-entry sub-ledger invariants across rows:

- **Double-entry balance (`DEFERRABLE INITIALLY DEFERRED`)**:
  `assert_journal_entry_balanced` runs at commit for every `journal_entries` /
  `journal_lines` insert, guaranteeing at least 2 lines and
  `SUM(debit) = SUM(credit)`.
- **Append-only immutability**: `journal_entries`, `journal_lines`, and
  `ledger_allocations` refuse `UPDATE` and `DELETE`. `reverses_entry_id`
  supports single non-self contra-entries (`UNIQUE (reverses_entry_id)` and
  `journal_entries_not_self_reversal`).
- **Idempotency pair hygiene**: `journal_entries_idempotency_pair` requires
  `idempotency_scope` and non-blank `idempotency_key` to be set together (or
  all three idempotency columns `NULL`), with a partial unique index
  `journal_entries_idempotency_uniq` on `(idempotency_scope, idempotency_key)`.
- **Allocation validation & ceilings**: `ledger_allocations` only connects a
  credit source (`payment`, `return_credit`) to a valid target (`charge`,
  `return_refund`, `credit_refund`) on the **same `ledger_accounts.id`**, never
  exceeding either the source line amount or the target line amount.
- **Full refund attribution (`DEFERRABLE INITIALLY DEFERRED`)**: every
  `return_refund` and `credit_refund` line must have `SUM(allocations) = line
  amount` before commit, ensuring no unattributed refund can exist.

Quantity rules follow the product's unit (`docs/adr/0014-quantity-rules-follow-the-product-unit.md`):
- **No quantity row for a service** across `stock_movements`, `sale_items`,
  `purchase_items`, `credit_note_items`, and `purchase_return_items`.
- **Whole quantities for non-fractional units** (`allows_fractional = false`),
  including `products.min_stock`.
- **No unit change or service conversion** that would orphan existing fractional
  or stock-movement history.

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
