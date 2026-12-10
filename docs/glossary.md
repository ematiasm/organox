---
title: Glossary
owner: TBD
sources:
  - src/**
  - migrations/0001_init_tables.sql
  - migrations/0002_init_functions_triggers.sql
  - migrations/0004_init_indexes_comments.sql
  - migrations/0014*.up.sql
verified: b86ecb7
status: current
---

# Glossary

The words this codebase gives a precise meaning, and the place it gives it. Every row names the table, enum or function that settles the definition; when this page and the code disagree, the code wins.

## Access

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Owner | The single top role: manages users and settings, does everything a manager does | Manager | `Role::Owner`, `src/auth/model.rs:46` |
| Manager | Day-to-day role: catalog, sales, purchases, accounts. Cannot manage users or settings | Owner | `Role::Manager`, `src/auth/model.rs:47` |
| Capability check | A boolean method on `Role` (`can_manage_users`, `can_manage_settings`) enforced through `AuthUser::require_*` | A permissions table (there is none) | `src/auth/model.rs:65-72`, `src/auth/extract.rs:88-103` |
| Setup | The one-time first-run flow that creates the initial owner when no user exists | User management | `needs_setup`, `setup_initial_owner`, `src/auth/service.rs:117` |
| Session | A row in `sessions` plus an opaque cookie token. The database stores only the token's SHA-256 | An access token / JWT (there is none) | `sessions` table, `src/auth/token.rs:23,43` |
| Login attempt | A recorded failure used by rate limiting; survives logout | Audit log (there is none) | `login_attempts`, `src/ratelimit/mod.rs:39` |

## Catalog and stock

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Product | A catalog item that is either a physical good or a service | Service (a `products` row with `kind = 'service'`) | `products`, `product_kind`, `0001_init_tables.sql:67` |
| Product group | A named set of products that share policy flags with their members | Category | `product_groups`, `0005…up.sql:14` |
| Category | A single classification value assigned to a product | Product group | `categories`, `0007…up.sql:9` |
| Unit of measure | The editable row in `product_units` that says how a product or service is measured (`unit`, `g`, `kg`, `ml`, `l`, `m`, or a shop-created code); `products.unit_id` points at it and defaults to the seeded `unit` | An enum, or `allows_fractional` on its own | `product_units`, `products.unit_id`, `0016…up.sql` |
| Measured unit | A unit with `allows_fractional = true` (`g`, `kg`, `ml`, `l`, `m` as seeded): its products record fractional quantities | Whole unit | `product_units.allows_fractional`, `0016…up.sql` |
| Whole quantity | A quantity with no fractional part, as required for a product whose unit does not allow fractions. `1.000` is whole: the test is a zero fractional part, not the written scale | A quantity written without decimals, or one rounded to a whole number | `is_whole`, `ValidationError::QuantityNotWhole`, `src/catalog/validation.rs` |
| Shared cost / shared category | Group flags: every member carries one cost, and one category. The shared value is **never stored on the group** — it is derived from the members | A group-level column | `share_cost`, `share_category`, `0014…up.sql:14` |
| Stock movement | One signed append-only row that changed stock, with a reason | Stock (the sum) | `stock_movements`, `movement_reason` |
| Movement reason | Why stock moved: `purchase`, `sale`, `adjustment`, `loss`, `return`, `purchase_return` | Any status field | `movement_reason`, `0001_init_tables.sql:54` |
| Stock | The signed sum of a product's movements. `products` has no stock column | Stock movement | `docs/catalog.md:20-23` |
| Min stock | An operator-set threshold to notice low stock; it does not block anything | A stock level | `products.min_stock` |
| Markup percent | Derived from `cost` and `price` on read; never stored | Price | `Product::markup_percent`, `src/catalog/model.rs:293` |

## Selling

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Sale | A point-of-sale document with items, totals and a status | A completed sale (a draft is not money yet) | `sales`, `sale_items` |
| Draft | A sale that has been opened and can still be edited or cancelled; no money recorded | Completed | `sale_status = 'draft'`, `0001_init_tables.sql:387` |
| Completed | A sale that recorded its payments and wrote stock and account effects | Draft | `complete_with_options`, `src/sales/service.rs:296` |
| Cancelled | A draft abandoned before completion | A credit note (which reverses a completed sale) | `cancel`, `src/sales/service.rs` |
| On account | The part of a completed sale charged to the customer's account instead of being paid at the counter | A receipt (which pays account debt) | `complete_with_on_account`, `src/sales/service.rs:284` |
| Due date | A date recorded on a sale **and** on a purchase; informational — it does not drive aging | Payment term days (the default it comes from) | `sales.due_date`, `purchases.due_date`, `0011…up.sql:39,52` |
| Payment term days | Per-customer/supplier default that computes the due date | Due date | `customers.payment_term_days`, `0011…up.sql:13` |

## Money

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Payment method | A named tender (cash, card, transfer) chosen when money is recorded | Wallet (where the money lands) | `payment_methods`, `0001_init_tables.sql:262` |
| Wallet | A place money actually sits or is owed from, with its own ledger | Payment method | `wallets`, `0001_init_tables.sql:560` |
| Wallet movement | One signed append-only row on a wallet ledger, typed by `wallet_movement_kind` (11 values) | Account entry (that is a party's ledger) | `wallet_movements`, `wallet_movement_kind` |
| Amount | A positive money value with at most two decimals, at most `MAX_AMOUNT`. Three decimals are **rejected**, never rounded | A computed total | `validate_amount`, `src/accounts/validation.rs:23`, `src/money.rs` |

## Buy and return

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Purchase | A supplier-facing document with items, a supplier, an optional external reference and a status (draft/completed/cancelled) | Sale | `purchases`, `purchase_items` |
| External reference | The supplier's own invoice or document number for a purchase | Internal purchase id | `purchases.external_reference`, `0009…up.sql:17` |
| Purchase return | Sending goods back to a supplier against a completed purchase | Credit note (customer side) | `purchase_returns`, `purchase_return_items` |
| Supplier credit | Surplus from a purchase return left on the supplier account | Wallet refund (the other surplus mode) | `purchase_return_surplus_mode = 'supplier_credit'` |

## Accounts

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Customer account / Supplier account | An append-only ledger of what a counterparty owes or is owed | The `customers`/`suppliers` row (identity, not money) | `customer_account_entries`, `supplier_account_entries` |
| Account entry kind | Why an entry exists: customer `sale_charge`, `receipt`, `credit_note`, `credit_refund`, `credit_note_credit`; supplier `purchase_charge`, `payment`, `purchase_return`, `purchase_return_credit`, `credit_refund` | Wallet movement kind | `0001_init_tables.sql:42,105` |
| Allocation | The join row that says which document a receipt/payment paid | An entry (the movement of money) | `*_account_allocations` |
| Balance | Positive: the account carries debt. Negative: the holder holds credit | Available credit | `AccountPosition.balance`, `src/accounts/position.rs:22` |
| Available credit | Money collected or paid that no document has been charged against yet. Never negative | Balance | `AccountPosition.available_credit`, `src/accounts/position.rs:25` |
| Outstanding total | Sum of what every open document still owes | Balance | `AccountPosition.outstanding_total`, `src/accounts/position.rs:27` |
| Account invariant | `balance == outstanding_total - available_credit`, `available_credit >= 0`, and never both outstanding and credit at once | A best-effort check | `AccountPosition::is_consistent`, `src/accounts/position.rs:53-70` |
| Refundable credit | The smaller of the unapplied credit and what the negative balance says was never spent on debt, floored at zero | Available credit | `refundable_credit`, `src/accounts/position.rs:68` |
| Receivable / Payable | Portfolio views of customer debt / supplier debt | An account statement (one party) | `receivables` (`src/customer_accounts/service.rs:553`), `payables` (`src/supplier_accounts/service.rs:506`) |
| Aging buckets | Open document debt split by age: 0-30, 31-60, 61-90, 90+ days, counted from each document's `completed_at` — not from its due date | Due date | `src/accounts/aging.rs:9-12`, age computed at `src/customer_accounts/repository/reads.rs:786` |
| Credit note | A customer-side reversal of a completed sale, with an operator-chosen surplus mode | Purchase return | `credit_notes`, `credit_note_items` |
| Surplus mode | Where the paid surplus of a credit note goes: `wallet_refund` (out of a wallet) or `customer_credit` (onto the account) | Refund amount | `credit_note_surplus_mode`, `src/credit_notes/handlers.rs:50` |
| Credit refund | Paying out credit the account already held | A credit note (which creates credit) | `credit_refund`, `src/customer_accounts/service.rs` |
| Idempotency key | A client-supplied string (≤100 chars) that makes a money write safe to retry | A database id | `MAX_IDEMPOTENCY_KEY_LEN`, `src/accounts/validation.rs:11` |

## Cross-cutting

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Ledger | A table that only ever gains rows; history is corrected with compensating entries, never by updates | An ordinary mutable table | Triggers at `0002_init_functions_triggers.sql:18,269,322,428,678,690` |
| Derive, don't store | The house rule for anything computable (stock, markup, group category, account position): compute it from the rows that own the fact | Caching | ADRs `0005`, and `docs/catalog.md:20-23` |
| Problem document | The RFC 7807 JSON body every error returns, with `type: about:blank` | An error code (there are none) | `src/error.rs:129-161` |
| Offline SQLx | Building without a live database by trusting the committed `.sqlx/` query cache | Migrations | `SQLX_OFFLINE`, `Makefile:63-66` |
| Probe | A browser end-to-end target selected by `PROBE` in the E2E suite | A unit test | `scripts/e2e.sh:19`, `Makefile:30` |
