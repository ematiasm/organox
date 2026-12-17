---
title: Glossary
owner: TBD
sources:
  - src/**
  - migrations/0001_init.sql
  - docs/adr/0015-unified-double-entry-sub-ledger.md
verified: ae2d5b8
status: current
---

# Glossary

The words this codebase gives a precise meaning, and the place it gives it. Every row names the table, enum or function that settles the definition; when this page and the code disagree, the code wins.

## Access

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Owner | The single top role: manages users and settings, does everything a manager does | Manager | `Role::Owner`, `src/auth/model.rs` |
| Manager | Day-to-day role: catalog, sales, purchases, accounts. Cannot manage users or settings | Owner | `Role::Manager`, `src/auth/model.rs` |
| Capability check | A boolean method on `Role` (`can_manage_users`, `can_manage_settings`) enforced through `AuthUser::require_*` | A permissions table (there is none) | `src/auth/model.rs`, `src/auth/extract.rs` |
| Setup | The one-time first-run flow that creates the initial owner when no user exists | User management | `needs_setup`, `setup_initial_owner`, `src/auth/service.rs` |
| Session | A row in `sessions` plus an opaque cookie token. The database stores only the token's SHA-256 | An access token / JWT (there is none) | `sessions` table, `src/auth/token.rs` |
| Login attempt | A recorded failure used by rate limiting; survives logout | Audit log (there is none) | `login_attempts`, `src/ratelimit/mod.rs` |

## Catalog and stock

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Product | A catalog item that is either a physical good or a service | Service (a `products` row with `kind = 'service'`) | `products`, `product_kind`, `migrations/0001_init.sql` |
| Product group | A named set of products that share policy flags with their members | Category | `product_groups`, `migrations/0001_init.sql` |
| Category | A single classification value assigned to a product | Product group | `categories`, `migrations/0001_init.sql` |
| Unit of measure | The editable row in `product_units` that says how a product or service is measured (`unit`, `g`, `kg`, `ml`, `l`, `m`, or a shop-created code); `products.unit_id` points at it and defaults to the seeded `unit` | An enum, or `allows_fractional` on its own | `product_units`, `products.unit_id`, `migrations/0001_init.sql` |
| Measured unit | A unit with `allows_fractional = true` (`g`, `kg`, `ml`, `l`, `m` as seeded): its products record fractional quantities | Whole unit | `product_units.allows_fractional` |
| Whole quantity | A quantity with no fractional part, as required for a product whose unit does not allow fractions. `1.000` is whole: the test is a zero fractional part, not the written scale | A quantity written without decimals, or one rounded to a whole number | `is_whole`, `ValidationError::QuantityNotWhole`, `src/catalog/validation.rs` |
| Shared cost / shared price / shared category | Group flags: every member carries one cost, one sale price, and one category. The shared value is **never stored on the group** — it is derived from the members, and propagation keeps the members in step | A group-level column | `share_cost`, `share_price`, `share_category` |
| Stock movement | One signed append-only row that changed stock, with a reason | Stock (the sum) | `stock_movements`, `movement_reason` |
| Movement reason | Why stock moved: `purchase`, `sale`, `adjustment`, `loss`, `return`, `purchase_return` | Any status field | `movement_reason`, `migrations/0001_init.sql` |
| Stock | The signed sum of a product's movements. `products` has no stock column | Stock movement | `docs/catalog.md` |
| Min stock | An operator-set threshold to notice low stock; it does not block anything | A stock level | `products.min_stock` |
| Markup percent | Derived from `cost` and `price` on read; never stored | Price | `Product::markup_percent`, `src/catalog/model.rs` |

## Selling

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Sale | A point-of-sale document with items, totals and a status | A completed sale (a draft is not money yet) | `sales`, `sale_items` |
| Draft | A sale that has been opened and can still be edited or cancelled; no money recorded | Completed | `sale_status = 'draft'` |
| Completed | A sale that recorded its payments and wrote stock and ledger effects | Draft | `complete_with_options`, `src/sales/service.rs` |
| Cancelled | A draft abandoned before completion | A credit note (which reverses a completed sale) | `cancel`, `src/sales/service.rs` |
| On account | The unpaid portion of a completed sale remaining open on the customer's AR sub-ledger | A receipt (which pays account debt) | `complete_with_on_account`, `src/sales/service.rs` |
| Due date | A date recorded on a sale **and** on a purchase; informational — it does not drive aging | Payment term days (the default it comes from) | `sales.due_date`, `purchases.due_date` |
| Payment term days | Per-customer/supplier default that computes the due date | Due date | `customers.payment_term_days`, `suppliers.payment_term_days` |

## Money and unified ledger

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Payment method | A named tender (cash, card, transfer) chosen when money is recorded | Wallet (where the money lands) | `payment_methods`, `migrations/0001_init.sql` |
| Wallet | A place money actually sits or is owed from, linked 1:1 to a `wallet` ledger account | Payment method | `wallets`, `wallets.ledger_account_id` |
| Ledger account | A financial account (`wallet`, `customer_ar`, `supplier_ap`, `revenue`, `purchases`, `expense`, `adjustment`) with a fixed normal side (`debit` or `credit`) | A `customers`/`suppliers`/`wallets` domain row | `ledger_accounts`, `LedgerAccountKind`, `src/ledger/model.rs` |
| Journal entry | One atomic, immutable accounting event with global sequence `seq` whose `journal_lines` balance (`SUM(debit) = SUM(credit)`, ≥ 2 lines) | A single statement line | `journal_entries`, `JournalEntryType` |
| Journal line | One strictly-positive `debit` or `credit` posting on one `ledger_accounts` row, ordered deterministically by `(seq, line_no)` | Wallet movement (which is a projection over wallet lines) | `journal_lines`, `JournalLineKind` |
| Wallet movement | API projection of one `journal_lines` row targeting a `wallet` account, typed by `WalletMovementKind` (11 values) | Party sub-ledger line | `src/payments/model.rs`, `src/payments/repository.rs` |
| Trial balance | Global audit report proving `SUM(debit) == SUM(credit)` across every `ledger_accounts` row | A party account statement | `GET /api/v1/ledger/trial-balance`, `src/ledger/handlers.rs` |
| Amount | A positive money value with at most two decimals, at most `MAX_AMOUNT`. Three decimals are **rejected**, never rounded | A computed total | `validate_amount`, `src/accounts/validation.rs`, `src/money.rs` |

## Buy and return

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Purchase | A supplier-facing document with items, a supplier, an optional external reference and a status (draft/completed/cancelled) | Sale | `purchases`, `purchase_items` |
| External reference | The supplier's own invoice or document number for a purchase | Internal purchase id | `purchases.external_reference` |
| Purchase return | Sending goods back to a supplier against a completed purchase | Credit note (customer side) | `purchase_returns`, `purchase_return_items` |
| Supplier credit | Surplus from a purchase return left as unallocated `return_credit` on the supplier's AP sub-ledger | Wallet refund (`return_refund` + wallet `cash_leg`) | `purchase_return_surplus_mode = 'supplier_credit'` |

## Accounts

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Customer account / Supplier account | Sub-ledger statement projected from `journal_lines` for a party's `customer_ar` / `supplier_ap` account | The `customers`/`suppliers` row (identity, not money) | `ledger_accounts`, `ledger_party_balances`, `src/customer_accounts/`, `src/supplier_accounts/` |
| Account entry kind | Statement badge projected from `journal_lines.line_kind`: customer `sale_charge`, `receipt`, `credit_note`, `return_refund`, `credit_refund`; supplier `purchase_charge`, `payment`, `purchase_return`, `return_refund`, `credit_refund` | `WalletMovementKind` | `CustomerAccountEntryKind`, `SupplierAccountEntryKind` |
| Return refund | Party sub-ledger line (`return_refund`) paired 1:1 with a wallet `cash_leg` when a return's paid surplus is refunded directly to wallets, keeping the party balance net zero | Credit refund (`credit_refund`, which refunds standalone advance credit) | `JournalLineKind::ReturnRefund`, ADR 0015 |
| Allocation | Append-only row in `ledger_allocations` linking a credit source line (`payment` or `return_credit`) to a target line (`charge`, `return_refund`, or `credit_refund`) | A journal line | `ledger_allocations`, `src/ledger/repository.rs` |
| Balance | Positive: the party carries open debt (normal side). Negative: the party holds credit | Available credit | `AccountPosition.balance`, `ledger_party_balances` |
| Available credit | Unallocated portion of `payment` and `return_credit` lines on the party's sub-ledger. Never negative | Balance | `AccountPosition.available_credit`, `ledger_party_balances` |
| Outstanding total | Sum of unallocated `charge` lines across open documents | Balance | `AccountPosition.outstanding_total`, `src/accounts/position.rs` |
| Account invariant | `balance == outstanding_total - available_credit`, `available_credit >= 0`, and never both outstanding and credit at once | A best-effort check | `AccountPosition::is_consistent`, `src/accounts/position.rs` |
| Refundable credit | The smaller of available credit and `-balance`, floored at zero | Available credit | `refundable_credit`, `src/accounts/position.rs` |
| Receivable / Payable | Portfolio views of customer debt / supplier debt | An account statement (one party) | `receivables` (`src/customer_accounts/service.rs`), `payables` (`src/supplier_accounts/service.rs`) |
| Aging buckets | Open document debt split by age: 0-30, 31-60, 61-90, 90+ days, counted from each document's `completed_at` — not from its due date | Due date | `src/accounts/aging.rs` |
| Credit note | A customer-side reversal of a completed sale, with an operator-chosen surplus mode | Purchase return | `credit_notes`, `credit_note_items` |
| Surplus mode | Where the paid surplus of a return goes: `wallet_refund` (out/in of wallets via `return_refund`) or `customer_credit`/`supplier_credit` (stays as available credit) | Refund amount | `credit_note_surplus_mode`, `purchase_return_surplus_mode` |
| Credit refund | Paying out or receiving back standalone credit the account already held | Return refund (part of a credit note / purchase return) | `credit_refund`, `src/customer_accounts/service.rs`, `src/supplier_accounts/service.rs` |
| Idempotency key | A client-supplied non-blank string (≤100 chars) scoped by `idempotency_scope` that makes money writes safe to retry | A database id | `MAX_IDEMPOTENCY_KEY_LEN`, `journal_entries_idempotency_uniq` |

## Cross-cutting

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Ledger | An append-only table whose rows can never be updated or deleted; corrections use compensating entries (`reverses_entry_id`) | An ordinary mutable table | Triggers in `migrations/0001_init.sql`, ADR 0006 & ADR 0015 |
| Derive, don't store | The house rule for anything computable (stock, markup, group cost/price/category, wallet balance, account position): compute it from the rows that own the fact | Caching | ADRs `0005`, `0015`, `ledger_party_balances`, `ledger_wallet_balances` |
| Problem document | The RFC 7807 JSON body every error returns, with `type: about:blank` | An error code (there are none) | `src/error.rs` |
| Offline SQLx | Building without a live database by trusting the committed `.sqlx/` query cache | Migrations | `SQLX_OFFLINE`, `Makefile` |
| Probe | A browser end-to-end target selected by `PROBE` in the E2E suite | A unit test | `scripts/e2e.sh`, `Makefile` |
