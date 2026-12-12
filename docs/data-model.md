---
title: Data model
owner: TBD
sources:
  - README.md
  - migrations/0001_init_tables.sql
  - migrations/0002_init_functions_triggers.sql
  - migrations/0003_init_constraints.sql
  - migrations/0004_init_indexes_comments.sql
  - migrations/0005_add_product_groups.up.sql
  - migrations/0006_add_product_barcode.up.sql
  - migrations/0007_add_categories.up.sql
  - migrations/0008_add_purchase_date_and_search_indexes.up.sql
  - migrations/0009_add_purchase_external_reference.up.sql
  - migrations/0010_add_app_settings.up.sql
  - migrations/0011_add_due_dates_and_payment_terms.up.sql
  - migrations/0012_add_time_format.up.sql
  - migrations/0013_user_identity_and_status.up.sql
  - migrations/0014_add_product_group_share_category.up.sql
  - migrations/0016_add_product_units.up.sql
  - migrations/0019_add_business_profile.up.sql
  - migrations/0020_add_business_profile_logo.up.sql
  - src/money.rs
  - src/catalog/service.rs
  - src/sales/service.rs
  - src/purchases/service.rs
  - src/customer_accounts/service.rs
  - src/supplier_accounts/service.rs
  - src/payments/service.rs
  - src/auth/service.rs
verified: fca520e
status: current
---

# Data model

## How to read this document

The schema is 29 tables in one Postgres database, built by immutable numbered
migrations. `migrations/0001_init_tables.sql:1-10` is the squashed pre-production
baseline: from there on, a schema change is a new migration, never an edit.

Line references are abbreviated by migration number: `0001:144` means
`migrations/0001_init_tables.sql:144`, and `0005:14` means
`migrations/0005_add_product_groups.up.sql:14`. References to `src/...` are given
in full.

Two mechanisms do most of the work:

- **Append-only triggers** forbid `UPDATE` and `DELETE` with a `RAISE EXCEPTION`,
  so a ledger row can never be rewritten (`0002:14-23`).
- **Closed-document immutability** freezes a document and its lines the moment
  it leaves `draft` (`0002:277-317`, `0002:330-349`, `0002:350-390`,
  `0002:391-410`).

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

## Sales and customer accounts

```mermaid
erDiagram
    customers ||--o{ sales : "buys on account"
    sales ||--o{ sale_items : "has"
    sales ||--o{ credit_notes : "credited by"
    credit_notes ||--o{ credit_note_items : "has"
    customer_account_entries ||--o{ customer_account_allocations : "allocates to"
    customers ||--o{ customer_account_entries : "keeps the ledger"
    sales ||--o{ customer_account_entries : "charged to"
    credit_notes ||--o{ customer_account_entries : "credited by"
    sales ||--o{ customer_account_allocations : "settled by"
    customer_account_entries ||--o{ customer_account_credit_refund_allocations : "refunds"
    products ||--o{ sale_items : "sold as"
    products ||--o{ credit_note_items : "credited as"

    customers {
        uuid id PK
        text name
        text tax_id
        text email
        text phone
        numeric credit_limit
        integer payment_term_days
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
    sale_items {
        uuid id PK
        uuid sale_id FK
        uuid product_id FK
        numeric quantity
        numeric unit_price
        timestamptz created_at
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
    credit_note_items {
        uuid id PK
        uuid credit_note_id FK
        uuid product_id FK
        numeric quantity
        numeric unit_price
    }
    customer_account_entries {
        uuid id PK
        uuid customer_id FK
        customer_account_entry_kind kind
        numeric amount
        uuid sale_id FK
        uuid credit_note_id FK
        uuid wallet_movement_id FK
        text idempotency_key
        text idempotency_hash
        text note
        uuid created_by
        timestamptz created_at
    }
    customer_account_allocations {
        uuid id PK
        uuid entry_id FK
        uuid sale_id FK
        numeric amount
        timestamptz created_at
    }
    customer_account_credit_refund_allocations {
        uuid id PK
        uuid refund_entry_id FK
        uuid receipt_entry_id FK
        numeric amount
        timestamptz created_at
    }
```

The sign of `amount` is fixed by `kind`, not by the caller: `sale_charge` and
`credit_refund` are positive; `receipt`, `credit_note` and `credit_note_credit`
are negative (`0001:215-221`). Which entity links a row may carry is also fixed
by `kind` (`0001:216-221`).

## Purchases, suppliers and returns

```mermaid
erDiagram
    suppliers ||--o{ purchases : "sells to the business"
    purchases ||--o{ purchase_items : "has"
    purchases ||--o{ purchase_returns : "returned by"
    purchase_returns ||--o{ purchase_return_items : "has"
    supplier_account_entries ||--o{ supplier_account_allocations : "allocates to"
    suppliers ||--o{ supplier_account_entries : "keeps the ledger"
    purchases ||--o{ supplier_account_entries : "charged to"
    purchase_returns ||--o{ supplier_account_entries : "credited by"
    purchases ||--o{ supplier_account_allocations : "settled by"
    supplier_account_entries ||--o{ supplier_account_credit_refund_allocations : "refunds"
    suppliers ||--o{ product_supplier_costs : "supplies at cost"
    products ||--o{ product_supplier_costs : "tracks supplier cost"
    purchases ||--o{ product_supplier_costs : "last updated by"
    products ||--o{ purchase_items : "bought as"
    products ||--o{ purchase_return_items : "returned as"

    suppliers {
        uuid id PK
        text name
        text tax_id
        text email
        text phone
        numeric credit_limit
        integer payment_term_days
        boolean is_active
        timestamptz created_at
        timestamptz updated_at
    }
    product_supplier_costs {
        uuid product_id PK,FK
        uuid supplier_id PK,FK
        numeric current_cost
        numeric previous_cost
        timestamptz current_cost_updated_at
        uuid last_purchase_id FK
        timestamptz updated_at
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
    purchase_items {
        uuid id PK
        uuid purchase_id FK
        uuid product_id FK
        numeric quantity
        numeric unit_cost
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
    purchase_return_items {
        uuid id PK
        uuid purchase_return_id FK
        uuid product_id FK
        numeric quantity
        numeric unit_cost
    }
    supplier_account_entries {
        uuid id PK
        uuid supplier_id FK
        supplier_account_entry_kind kind
        numeric amount
        uuid purchase_id FK
        uuid purchase_return_id FK
        uuid wallet_movement_id FK
        text idempotency_key
        text idempotency_hash
        text note
        uuid created_by
        timestamptz created_at
    }
    supplier_account_allocations {
        uuid id PK
        uuid entry_id FK
        uuid purchase_id FK
        numeric amount
        timestamptz created_at
    }
    supplier_account_credit_refund_allocations {
        uuid id PK
        uuid refund_entry_id FK
        uuid source_entry_id FK
        numeric amount
        timestamptz created_at
    }
```

## Money, wallets and auth

```mermaid
erDiagram
    wallets ||--o{ payment_methods : "exposes"
    wallets ||--o{ wallet_movements : "moves"
    payment_methods ||--o{ wallet_movements : "paid with"
    users ||--o{ sessions : "owns"

    wallets {
        uuid id PK
        text name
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
    wallet_movements {
        uuid id PK
        uuid wallet_id FK
        wallet_movement_kind kind
        numeric amount
        uuid payment_method_id FK
        uuid sale_id FK
        uuid customer_id FK
        uuid supplier_id FK
        uuid purchase_id FK
        uuid purchase_return_id FK
        uuid credit_note_id FK
        text note
        uuid created_by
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
        timestamptz updated_at
    }
```

`app_settings` is a singleton: `id boolean PRIMARY KEY CHECK (id)` plus a seed
insert, so there is always exactly one row (`0010:12-20`, `0010:52-54`).
`business_profile` is likewise a singleton (one seeded row, `0019`): store
identity, contact and owner-only bank data. Migration `0020` adds its logo
as nullable `logo_data bytea` and `logo_content_type text`, set together or
both `NULL`, with a `CHECK` capping `logo_data` at 512 KiB
(`octet_length(logo_data) <= 524288`); the content type stored is the
canonical PNG/JPEG/WebP type detected from the magic bytes, never a client
declaration. The bytes live in Postgres, so they ride the existing
`pg_dump` backup with no filesystem volume.
`login_attempts` has no foreign key to `users` on purpose — a key that points at
a user would let an attacker enumerate accounts (`0013:118`).

## Conventions shared by every table

- Identifiers are `uuid` with no database default: every insert passes its own
  id (`0001:277`, and e.g. `INSERT INTO sales (id, status, created_by)` in
  `src/sales/repository.rs`).
- Timestamps are `timestamp with time zone` defaulting to `now()` (`0001:213`).
- `created_at` / `updated_at` on mutable tables are maintained by the
  `set_updated_at()` trigger, never by the `UPDATE` statement
  (`0002:411-422`), attached on `customers`, `payment_methods`, `products`,
  `purchases`, `sales`, `suppliers`, `users`, `wallets` (`0002:776-932`),
  `product_groups` (`0005:38`), `categories` (`0007:30`), `product_units`
  (`0016`), `app_settings` (`0010:44-46`), and `product_supplier_costs`.
- Enum types are Postgres enums (`user_role`, `sale_status`, `purchase_status`,
  `product_kind`, `movement_reason`, `wallet_movement_kind`,
  `customer_account_entry_kind`, `supplier_account_entry_kind`,
  `credit_note_surplus_mode`, `purchase_return_surplus_mode`)
  (`0001:39-138`).

## Data dictionary

| Table | Purpose | Key columns | Written by | Append-only |
|---|---|---|---|---|
| `products` | The sellable or stockable unit; the atomic SKU (`0001:276-298`) | `id uuid PK`, `kind product_kind`, `sku text` (partial unique, `0004:171`), `barcode text` (partial unique, `0006:29-32`), `price numeric(12,2)`, `cost numeric(12,2)`, `min_stock numeric(12,3)`, `group_id uuid`, `category_id uuid`, `unit_id uuid NOT NULL` (FK to `product_units`, `ON DELETE RESTRICT`, default the seeded `unit` row, `0016`) | `catalog::service::create_product_with_relations` (`src/catalog/service.rs:136`), `update_product_with_relations` (`:458`), `bulk_update_pricing`, `deactivate_product` (`:1096`), and `update_group` (`:1217`) when the group's cost or category policy is propagated to its members | No — mutable; deactivation is a flag |
| `product_units` | Editable units of measure above products and services; seeds `unit` (whole only), `g`, `kg`, `ml`, `l`, `m` (`0016`). `code` and `allows_fractional` are immutable after creation and the seeded `unit` fallback can be neither deactivated nor deleted — trigger `product_units_keep_their_identity` (`0016`) | `id uuid PK`, `code text` (nonblank, trimmed, ≤ 16 chars, case-insensitive unique), `name text` (nonblank, trimmed, case-insensitive unique), `allows_fractional boolean NOT NULL DEFAULT false`, `is_active boolean NOT NULL DEFAULT true` | `catalog::service::create_unit` (`src/catalog/service.rs:1443`), `update_unit` (`:1497`), `deactivate_unit` (`:1528`) | No — mutable `name`/`is_active` only; deactivation is a flag |
| `product_groups` | One row above `products`, so variants share a name without touching per-SKU rows (`0005:1-3`) | `id uuid PK`, `name text`, `share_cost boolean`, `share_category boolean` (`0014:14-15`) | `catalog::service::create_group` (`src/catalog/service.rs:961`), `update_group` (`:1065`), `deactivate_group` (`:1164`) | No |
| `categories` | Flat 1:N taxonomy above products and services (`0007:1-3`) | `id uuid PK`, `name text` (case-insensitive unique, `0007:38`) | `catalog::service::create_category` (`src/catalog/service.rs:1178`), `update_category` (`:1246`), `deactivate_category` (`:1276`) | No |
| `stock_movements` | The stock ledger; stock is derived from it, never stored (`0001:420-435`) | `id uuid PK`, `product_id uuid`, `reason movement_reason`, `quantity numeric(12,3) > 0`, `unit_cost numeric(12,2)` | `catalog::service::record_movement` (`src/catalog/service.rs:1303`) for manual adjustments; sale, purchase, credit-note and purchase-return completion insert their own rows | **Yes** — trigger `stock_movements_no_update` (`0002:424-435`, `0002:842`) |
| `customers` | Counterparty with an account and an optional credit limit (`0001:228-247`) | `id uuid PK`, `name text`, `tax_id text` (unique when present, `0004:135`), `credit_limit numeric(14,2)`, `payment_term_days integer` (`0011:13-20`) | `customers::service::create_customer` (`src/customers/service.rs:63`), `update_customer` (`:158`), `deactivate_customer` (`:219`) | No |
| `suppliers` | Mirror of `customers` on the buying side (`0001:489-508`) | `id uuid PK`, `name text`, `tax_id text`, `credit_limit numeric(14,2)`, `payment_term_days integer` (`0011:26-33`) | `suppliers::service::create_supplier` (`src/suppliers/service.rs:56`), `update_supplier` (`:141`), `deactivate_supplier` (`:200`) | No |
| `product_supplier_costs` | Latest and immediately preceding distinct positive unit cost per `(product_id, supplier_id)`, backfilled from completed purchases and indexed on `(supplier_id, product_id)` | `product_id uuid PK`, `supplier_id uuid PK`, `current_cost numeric(12,2) > 0`, `previous_cost numeric(12,2) NULL (> 0)`, `current_cost_updated_at timestamptz`, `last_purchase_id uuid FK (ON DELETE RESTRICT)` | `purchases::repository::complete` (`upsert_product_supplier_costs`) only; no manual write routes | No — upserted in place on purchase completion; repeated same-cost purchases preserve `previous_cost` and `current_cost_updated_at` |
| `sales` | The sale document: `draft`, `completed` or `cancelled` (`0001:385-405`) | `id uuid PK`, `status sale_status`, `total numeric(14,2)`, `customer_id uuid`, `customer_name text`, `due_date date` (`0011:52-55`) | `sales::service::open_draft` (`src/sales/service.rs:161`), `add_item`/`set_item_quantity`/`remove_item` (`:174`/`:197`/`:222`), `complete_with_options` (`:296`), `cancel` (`:234`) | Frozen once closed — `sales_prevent_closed_mutation` (`0002:391-410`, `0002:830`) |
| `sale_items` | Lines of a sale (`0001:370-383`) | `id uuid PK`, `sale_id uuid`, `product_id uuid` (unique per sale, `0003:150`), `quantity numeric(12,3)`, `unit_price numeric(12,2)` | Same `sales::service` functions as `sales` | Frozen once the sale closes — `sale_items_prevent_closed_mutation` (`0002:350-390`, `0002:824`) |
| `credit_notes` | A partial or full credit against a completed sale (`0001:158-174`) | `id uuid PK`, `sale_id uuid`, `total numeric(14,2)`, `surplus_mode credit_note_surplus_mode`, `reason text`, `idempotency_key text` (unique per sale, `0004:51`) | `credit_notes::service::create_with_options` (`src/credit_notes/service.rs:185`) | **Yes** — `credit_notes_no_update` (`0002:14-23`, `0002:704`) |
| `credit_note_items` | Lines of a credit note (`0001:144-156`) | `id uuid PK`, `credit_note_id uuid`, `product_id uuid` (unique per note, `0003:24`), `quantity numeric(12,3)`, `unit_price numeric(12,2)` | Same `credit_notes::service` function as `credit_notes` | **Yes** — `credit_note_items_no_update` (`0002:698`) |
| `customer_account_entries` | The customer receivable ledger: charge, receipt, credit note, refund (`0001:202-227`) | `id uuid PK`, `customer_id uuid`, `kind customer_account_entry_kind`, `amount numeric(14,2) <> 0`, `sale_id`, `credit_note_id`, `wallet_movement_id`, `idempotency_key text`, `idempotency_hash text` | `customer_accounts::service::collect` (`src/customer_accounts/service.rs:201`), `refund_credit` (`:356`), `sales::service::complete_with_options` (`src/sales/service.rs:296`, the `sale_charge`) and `credit_notes::service::create_with_options` (`src/credit_notes/service.rs:185`, the `credit_note` and `credit_note_credit` entries) | **Yes** — `customer_account_entries_no_update` (`0002:265-276`, `0002:770`) |
| `customer_account_allocations` | Which sale a receipt pays, and how much (`0001:176-188`) | `id uuid PK`, `entry_id uuid`, `sale_id uuid` (one row per pair, `0003:38`), `amount numeric(14,2) > 0` | `customer_accounts::service::collect` (a receipt's allocations, `src/customer_accounts/service.rs:201`), `sales::service::complete_with_options` (available credit applied to the new sale, `src/sales/service.rs:296`) and `credit_notes::service::create_with_options` (a note's surplus allocated to other open sales, `src/credit_notes/service.rs:185`) | **Yes** — `customer_account_allocations_no_update` (`0002:722`) |
| `customer_account_credit_refund_allocations` | Which receipt a credit refund came out of (`0001:189-201`) | `id uuid PK`, `refund_entry_id uuid`, `receipt_entry_id uuid` (one row per pair, `0003:52`), `amount numeric(14,2) > 0` | `customer_accounts::service::refund_credit` (`src/customer_accounts/service.rs:356`) only | **Yes** — `0002:752` |
| `purchases` | The purchase document: `draft`, `completed` or `cancelled` (`0001:347-368`) | `id uuid PK`, `status purchase_status`, `total numeric(14,2)`, `supplier_id uuid`, `supplier_name text`, `purchase_date date NOT NULL` (`0008:13-14`), `due_date date` (`0011:39-40`), `external_reference text` (`0009:17-18`) | `purchases::service::open_draft` (`src/purchases/service.rs:128`), `add_item`/`set_item`/`remove_item` (`:234`/`:248`/`:262`), `complete_with_options` (`:350`), `cancel` (`:379`) | Frozen once closed — `purchases_prevent_closed_mutation` (`0002:330-349`, `0002:812`) |
| `purchase_items` | Lines of a purchase (`0001:300-313`) | `id uuid PK`, `purchase_id uuid`, `product_id uuid` (unique per purchase, `0003:108`), `quantity numeric(12,3)`, `unit_cost numeric(12,2)` | Same `purchases::service` functions | Frozen once the purchase closes — `purchase_items_prevent_closed_mutation` (`0002:277-317`, `0002:794`) |
| `purchase_returns` | A partial or full return against a completed purchase (`0001:329-345`) | `id uuid PK`, `purchase_id uuid`, `total numeric(14,2)`, `surplus_mode purchase_return_surplus_mode`, `reason text`, `idempotency_key text` (unique per purchase, `0004:195`) | `purchase_returns::service::create` (`src/purchase_returns/service.rs:165`) | **Yes** — `purchase_returns_no_update` (`0002:318-329`, `0002:806`) |
| `purchase_return_items` | Lines of a purchase return (`0001:315-327`) | `id uuid PK`, `purchase_return_id uuid`, `product_id uuid` (unique per return, `0003:122`), `quantity numeric(12,3)`, `unit_cost numeric(12,2)` | Same `purchase_returns::service` function | **Yes** — `purchase_return_items_no_update` (`0002:800`) |
| `supplier_account_entries` | The supplier payable ledger (`0001:463-488`) | `id uuid PK`, `supplier_id uuid`, `kind supplier_account_entry_kind`, `amount numeric(14,2) <> 0`, `purchase_id`, `purchase_return_id`, `wallet_movement_id`, `idempotency_key text`, `idempotency_hash text` | `supplier_accounts::service::record_payment` (`src/supplier_accounts/service.rs:183`), `refund_credit` (`:306`), `purchases::service::complete_with_options` (`src/purchases/service.rs:350`, the `purchase_charge`) and `purchase_returns::service::create` (`src/purchase_returns/service.rs:165`, the `purchase_return` and `purchase_return_credit` entries) | **Yes** — `supplier_account_entries_no_update` (`0002:674-685`, `0002:902`) |
| `supplier_account_allocations` | Which purchase a payment settles (`0001:437-449`) | `id uuid PK`, `entry_id uuid`, `purchase_id uuid` (one row per pair, `0003:178`), `amount numeric(14,2) > 0` | `supplier_accounts::service::record_payment` (`src/supplier_accounts/service.rs:183`), `purchases::service::complete_with_options` (available credit applied to the new purchase, `src/purchases/service.rs:350`) and `purchase_returns::service::create` (a return credit paying open purchases, `src/purchase_returns/service.rs:165`) | **Yes** — `0002:860` |
| `supplier_account_credit_refund_allocations` | Which payment a supplier credit refund came out of (`0001:450-462`) | `id uuid PK`, `refund_entry_id uuid`, `source_entry_id uuid` (one row per pair, `0003:192`), `amount numeric(14,2) > 0` | `supplier_accounts::service::refund_credit` (`src/supplier_accounts/service.rs:306`) only | **Yes** — `0002:884` |
| `wallets` | Where cash actually sits (`0001:560-567`) | `id uuid PK`, `name text` (case-insensitive unique, `0004:441`), `is_active boolean` | `payments::service::create_wallet` (`src/payments/service.rs:96`), `update_wallet` (`:104`) | No |
| `payment_methods` | A named way to pay out of one wallet (`0001:262-274`) | `id uuid PK`, `name text` (case-insensitive unique, `0004:147`), `wallet_id uuid`, `is_active boolean` | `payments::service::create_method` (`src/payments/service.rs:133`), `update_method` (`:148`) | No |
| `wallet_movements` | The wallet ledger; a wallet balance is the signed sum of its rows (`0001:525-554`) | `id uuid PK`, `wallet_id uuid`, `kind wallet_movement_kind`, `amount numeric(14,2) > 0`, `payment_method_id uuid`, and at most one of `sale_id`, `purchase_id`, `customer_id`, `supplier_id` (`0001:542`) | `payments::service::record_manual_movement` (`src/payments/service.rs:198`) for adjustments, expenses and manual in/out; sale completion (`src/sales/repository.rs:988`), purchase completion (`src/purchases/repository.rs:1220`), customer collection and refunds (`src/customer_accounts/service.rs:277`, `:399`), supplier payments and refunds (`src/supplier_accounts/service.rs:230`, `:349`), and credit-note and purchase-return surpluses (`src/credit_notes/repository.rs:1051`, `src/purchase_returns/repository.rs:1087`) insert their own rows | **Yes** — `wallet_movements_no_update` (`0002:686-697`, `0002:926`) |
| `users` | Login identity, public operator label and role (`0001:510-519`, `0013:9-12`) | `id uuid PK`, `username citext NOT NULL` (unique, `0013:93-94`), `display_name text NOT NULL`, `email citext NULL` (unique when present, `0013:89-91`), `password_hash text` (CHECK `$argon2%`, `0001:518`), `role user_role`, `is_active boolean` | `auth::service::setup_initial_owner` (`src/auth/service.rs:132`), `create_user` (`:244`), `update_user` (`:314`), `create_or_reset_user` (`:397`), `change_password` (`:462`), `reset_password` (`:541`) | No — soft deactivation via `is_active` (`0013:117`) |
| `sessions` | One row per live session, keyed by the SHA-256 of the cookie token (`0001:407-414`) | `token_hash bytea PK`, `user_id uuid` (FK, `ON DELETE CASCADE`, `0003:388`), `user_agent text` (written at login; the `0004:33` comment says a change means theft, but no code ever reads or compares it), `expires_at timestamptz` | `auth::service::login` (`src/auth/service.rs:587`), `authenticate_session`/`touch` (`:713`/`:742`), `logout`/`logout_by_hash` (`:747`/`:753`), `delete_sessions_for_user` (`src/auth/repository.rs:424`, called on password change, reset, deactivation and `create-user --upsert` at `src/auth/service.rs:526`, `:565`, `:371`, `:449`), plus the cleanup purge | No — deleted on logout, on revocation and on expiry |
| `login_attempts` | Per-username brute-force counter and lockout (`0001:249-260`, renamed to `username` in `0013:107-108`) | `username citext PK`, `failed_count integer >= 0`, `window_start timestamptz`, `blocked_until timestamptz` | `ratelimit::AccountLimiter` — `begin_attempt` (`src/ratelimit/account.rs:73`), `record_failure` (`:247`), `record_success` (`:322`), `purge_stale` (`:338`), called from `src/auth/service.rs:484` and `:609` | No — rewritten in place, purged after the retention window |
| `app_settings` | Singleton store-wide timezone, locale and hour format (`0010:12-20`, `0012:13-16`) | `id boolean PK` (CHECK `id`), `timezone text` (validated against `pg_timezone_names`, `0010:32`), `locale text` (`en` or `es`), `time_format text` (`auto`, `h12`, `h23`) | `settings::service::update_settings` (`src/settings/service.rs:73`) | No — one row, updated in place |

## Money: types, units and where rounding happens

**Column types.** Three precisions, and only three, stated once in
`src/money.rs:3-6` and enforced by the column definitions:

| Precision | Holds | Examples |
|---|---|---|
| `numeric(12,2)` | Unit prices and unit costs | `products.price`, `products.cost`, `product_supplier_costs.current_cost`, `product_supplier_costs.previous_cost`, `sale_items.unit_price`, `credit_note_items.unit_price`, `purchase_items.unit_cost`, `purchase_return_items.unit_cost` |
| `numeric(12,3)` | Quantities and minimum stock | `sale_items.quantity`, `stock_movements.quantity`, `products.min_stock` |
| `numeric(14,2)` | Totals, payments, credit limits and ledger entries | `sales.total`, `purchases.total`, `credit_notes.total`, `*.amount`, `customers.credit_limit` |

**Unit.** There is no minor-unit integer anywhere: every money column is a
decimal with two fractional digits, and every quantity a decimal with three. The
Rust side uses `rust_decimal::Decimal`, and decimals cross the HTTP boundary as
strings, never floats (`src/money.rs:1-13`, `README.md:68`).

**Where rounding happens: the Rust service layer, in `src/money.rs`.**

- `round_money` rounds half-away-from-zero to 2 decimal places, chosen to match
  Postgres `ROUND(..., 2)` and `numeric(..., 2)` casts, and normalizes `-0.00` to
  `0.00` (`src/money.rs:46-55`).
- A line's money is `round_money(quantity * unit_price)` — one rounding per line
  (`src/money.rs:78-80`).
- A document total is the sum of those *already rounded* line subtotals, via
  `checked_document_total` (`src/money.rs:92-103`). Rounding the sum instead
  would disagree with the printed lines.
- A derived sale price from a cost/markup pair is rounded exactly once, after the
  exact ratio is computed (`src/catalog/service.rs:1468-1500`).

Postgres never gets the chance to round silently: any input that would need
rounding is **rejected**, not truncated — amounts with more than 2 decimals
(`src/sales/repository.rs:635-640`, `src/payments/service.rs:213-220`),
quantities with more than 3 (`src/sales/service.rs:183-186`), and prices outside
the column's scale (`src/catalog/validation.rs:166-173`). Overflow past the
column ceiling is a `422`, not a database error (`src/money.rs:8-11`).

## Invariants

The schema itself refuses a completed document that is not complete. A `sales`
row in `completed` must carry a `total`, a `completed_at`, and — if it names a
customer — the `customer_id` that name belongs to
(`0001:397-400`). The same shape holds for `purchases`, which additionally
requires both `supplier_id` and `supplier_name` (`0001:359-363`):

| Constraint | Rule | Source |
|---|---|---|
| `sales_completed_has_timestamp` | `status <> 'completed' OR completed_at IS NOT NULL` | `0001:397` |
| `sales_completed_has_total` | `status <> 'completed' OR total IS NOT NULL` | `0001:398` |
| `sales_customer_name_needs_its_customer` | `customer_id IS NOT NULL OR customer_name IS NULL` | `0001:399` |
| `sales_total_not_negative` | `total IS NULL OR total >= 0` | `0001:400` |
| `purchases_completed_has_supplier` | `status <> 'completed' OR (supplier_id AND supplier_name ARE NOT NULL)` | `0001:359` |
| `purchases_completed_has_timestamp` | `status <> 'completed' OR completed_at IS NOT NULL` | `0001:360` |
| `purchases_completed_has_total` | `status <> 'completed' OR total IS NOT NULL` | `0001:361` |
| `purchases_supplier_name_needs_its_supplier` | `supplier_name IS NULL OR supplier_id IS NOT NULL` | `0001:362` |
| `purchases_total_not_negative` | `total IS NULL OR total >= 0` | `0001:363` |

Four more invariants shape the ledgers, and they are enforced by triggers rather
than `CHECK`s because they read another row:

- A `customer_account_allocations` row may only allocate a `receipt` or
  `credit_note_credit` entry, and only to a completed sale of the same customer
  (`0002:27-60`).
- An allocation may never exceed the receipt or the document it settles
  (`0002:62-120`, `0002:152-264`).
- A supplier allocation — and the credit-refund attribution that mirrors it — follows the same rules on the payable side (`0002:436-637`: `supplier_account_allocations_are_payments`, `…_fit_payment`, `…_fit_the_purchase`, and the `supplier_account_credit_refund_allocations_{are_valid,fit_refund,fit_source}` plus `…_is_attributed` guards).
- A purchase return's account entry must fit the purchase it returns against
  (`0002:643-672`).

Quantity rules follow the product's unit (`0016`; ADR
`docs/adr/0014-quantity-rules-follow-the-product-unit.md`). One trigger
function, `product_quantities_are_valid()`, is attached `BEFORE INSERT OR
UPDATE` to all five tables that store a product quantity (`stock_movements`,
`sale_items`, `purchase_items`, `credit_note_items`, `purchase_return_items`)
and raises `23514` when the rule is broken; a second function,
`products_keep_their_quantity_history_valid()`, guards the product side:

- **No quantity row for a service.** Any row in the five quantity tables whose
  product is a `service` is refused (`a service does not track stock: only
  products record quantities`).
- **Whole quantities for non-fractional units.** A fractional `quantity`
  (`quantity <> trunc(quantity)`) is refused when the product's unit has
  `allows_fractional = false` (`the quantity % cannot be recorded for product
  %: its unit does not allow fractions`). `products` itself enforces the same
  rule for `min_stock` (`products_are_consistent_with_their_unit`, `BEFORE
  INSERT OR UPDATE`: `minimum stock must be a whole number in %`).
- **No unit change that would orphan fractional history.** Moving a product to
  a non-fractional unit while any of the five quantity tables holds a
  fractional quantity for it is refused (`the unit % does not allow fractions
  and this product already has fractional quantities`).
- **No service conversion with history.** Turning a product that has rows in
  any of the five quantity tables into a `service` is refused (`a product with
  stock movements cannot become a service`), so a service can never sit in an
  open draft either.

## Open questions

- **Is a purchase date ever allowed to be in the future?** `purchase_date`
  defaults to `CURRENT_DATE` and is frozen when the purchase closes
  (`0008:13-29`); no bound is enforced. TBD (owner: product owner).
- **Should `idempotency_key` retention be bounded?** Keys live forever on the
  append-only rows they guard (`0001:165`, `0004:51`). TBD (owner: engineering
  lead).
- **Is there a maximum number of lines per document?** None is enforced in the
  schema or the service layer. TBD (owner: engineering lead).
- **What is the archival story for closed years?** Nothing in the schema or the
  code archives or partitions by date. TBD (owner: operations).
