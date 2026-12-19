---
title: Glossary
owner: TBD
sources:
  - src/**
  - migrations/0001_init.sql
  - docs/adr/0015-unified-double-entry-sub-ledger.md
verified: 8619aae
status: current
---

# Glossary

The words this codebase gives a precise meaning, and the place it gives it. Every row names the table, enum or function that settles the definition; when this page and the code disagree, the code wins.

## Access

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Owner | The single top role: manages users, settings and business profile, views the global trial balance, and does everything a manager does | Manager | `Role::Owner`, `src/auth/model.rs` |
| Manager | Day-to-day role: catalog, sales, purchases, accounts. Cannot manage users, settings or the business profile, and cannot view the trial balance | Owner | `Role::Manager`, `src/auth/model.rs` |
| Capability check | A boolean method on `Role` (`can_manage_users`, `can_manage_settings`, `can_manage_business_profile`, `can_view_trial_balance`) enforced through `AuthUser::require_*` | A permissions table (there is none) | `src/auth/model.rs`, `src/auth/extract.rs` |
| Setup | The one-time first-run flow that creates the initial owner when no user exists, optionally storing initial settings and business profile fields in the same transaction | User management | `needs_setup`, `setup_initial_owner`, `src/auth/service.rs` |
| Session | A row in `sessions` plus an opaque cookie token. The database stores only the token's SHA-256 | An access token / JWT (there is none) | `sessions` table, `src/auth/token.rs` |
| Login attempt | A recorded failure used by rate limiting; survives logout | Audit log (there is none) | `login_attempts`, `src/ratelimit/account.rs` |
| Operator attribution | Public attribution of a user on business documents: `{ id, display_name }` only, never username, email or role | A `users` row or login identity | `ActorRef`, `src/auth/model.rs`; the eight operational/ledger actor columns enforce `REFERENCES public.users(id) ON DELETE RESTRICT` (`migrations/0001_init.sql:1443-1503`) |

## Catalog and stock

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Product | A catalog item that is either a physical good or a service | Service (a `products` row with `kind = 'service'`) | `products`, `product_kind`, `migrations/0001_init.sql` |
| Product group | A named set of products that share policy flags (`share_cost`, `share_price`, `share_category`) with their members | Category | `product_groups`, `migrations/0001_init.sql` |
| Category | A single classification value assigned to a product | Product group | `categories`, `migrations/0001_init.sql` |
| Unit of measure | The editable row in `product_units` that says how a product or service is measured (`unit`, `g`, `kg`, `ml`, `l`, `m`, or a shop-created code); `products.unit_id` points at it and defaults to the seeded `unit` | An enum, or `allows_fractional` on its own | `product_units`, `products.unit_id`, `migrations/0001_init.sql` |
| Measured unit | A unit with `allows_fractional = true` (`g`, `kg`, `ml`, `l`, `m` as seeded): its products record fractional quantities | Whole unit | `product_units.allows_fractional` |
| Whole quantity | A quantity with no fractional part, as required for a product whose unit does not allow fractions. `1.000` is whole: the test is a zero fractional part, not the written scale | A quantity written without decimals, or one rounded to a whole number | `is_whole`, `ValidationError::QuantityNotWhole`, `src/catalog/validation.rs` |
| Shared cost / shared price / shared category | Independent group flags: when on, every member carries one cost, one sale price, or one category. The shared value is **never stored on the group** — it is derived from the members (for cost and price, the single distinct non-null value when they agree), and propagation keeps every member, inactive ones included, in step | A group-level column | `share_cost`, `share_price`, `share_category`, `src/catalog/service.rs` |
| Group sync confirmation | Operator consent (`confirm_group_sync: true`) for a product `PATCH` or bulk-pricing request to rewrite siblings in a group with a shared policy; one flag covers every changing policy. For a product that stays in its group, the service evaluates policies in cost -> price -> category order: with at least one sibling, an unconfirmed change to the cost, resolved price (including a price moved by `markup_percent` or a cost edit's ratio), or category returns `409` (`GroupSyncNotConfirmed`, `GroupPriceSyncNotConfirmed`, `GroupCategorySyncNotConfirmed`), and confirming performs the rewrite. Bulk pricing, within each shared group, rejects conflicting costs or prices with `422` before checking unconfirmed cost then price rewrites in the same order (`409`). In contrast, `422` covers other disagreement and flag contradictions rather than missing in-group confirmation: creating in a shared-policy group with a differing cost, price, or category (including any category in an all-uncategorized group), which never propagates because creates have no `confirm_group_sync`; and a group update that enables a share flag over divergent members without a unifying value, supplies a unifying value while its flag would be off, or names an inactive category. Joining is the one `422` case a flag can resolve: a `PATCH` joining a shared-policy group with a conflicting explicit cost or price, a differing explicit category or an explicit `category_id: null` against a group that shares one category, or a category carried or sent against an all-uncategorized group returns `422` when `confirm_group_sync` is omitted; with `confirm_group_sync: true` the join succeeds and unifies the whole target group to the conflicting value (or to no category for an explicit `null`), provided any assigned category is active, while omitting the field inherits the shared value (or leaves the group's no-category value unchanged). | `409` is only missing confirmation for rewriting existing siblings; `422` covers conflicting creates, unconfirmed conflicting joins (a confirmed join succeeds and unifies the target group), and group-level divergence or flag contradictions | `confirm_group_sync`, `CatalogError::{GroupSyncNotConfirmed, GroupPriceSyncNotConfirmed, GroupCategorySyncNotConfirmed}`, `ValidationError::{GroupSharedCost, GroupSharedPrice, GroupSharedCategory, GroupSharesNoCategory, GroupCostsDiverge, GroupPricesDiverge, GroupCategoriesDiverge}`, `src/catalog/service.rs:179-242`, `:731-921`, `:1541-1622`, `:1853-1918`, `src/catalog/validation.rs:133-197`, `src/catalog/handlers.rs:1642-1685` |
| Stock movement | One signed append-only row that changed stock, with a reason and at most one nullable typed source document FK (`sale_id`, `purchase_id`, `credit_note_id`, `purchase_return_id`) | Stock (the sum) | `stock_movements`, `movement_reason`, `StockMovementSource` |
| Movement reason | Why stock moved: `purchase`, `sale`, `adjustment`, `loss`, `return`, `purchase_return` | Any status field | `movement_reason`, `migrations/0001_init.sql` |
| Stock movement source | The typed document a movement came from (`sale_id`, `purchase_id`, `credit_note_id`, or `purchase_return_id`): at most one, matching the movement reason; all four stay `NULL` for manual movements and for manual `sale`/`purchase` rows | `journal_entries` typed document source FKs (ledger header, not stock) | `stock_movements_single_source`, `stock_movements_source_matches_reason`, `StockMovementSource` |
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
| Walk-in sale | A completed sale with no `customer_id`; posts `Dr Wallet(cash_leg) / Cr SalesRevenue(revenue_leg)` directly and never touches customer AR, and a `customer_credit` return is refused (`422`) | A registered customer sale (Option A, which posts a full AR `charge`) | `customer_id IS NULL`, ADR 0015, `src/sales/repository.rs`, `src/credit_notes/service.rs` |
| Due date | A date recorded on a sale **and** on a purchase; informational — it does not drive aging | Payment term days (the default it comes from) | `sales.due_date`, `purchases.due_date` |
| Sale item snapshot | Historical `sale_items.(product_name, sku, unit_code)` refreshed from the locked live `products` + `product_units` rows when the sale completes (before the status flip so the closed-item triggers allow it); drafts read live catalog values while closed sales read the frozen columns via `CASE WHEN status = 'draft' ... ELSE ... END`, preserving a `NULL` `sku` against later catalog edits | Live catalog display, or `sale_items.unit_price` (frozen when added) | `sale_items.product_name`, `sale_items.sku`, `sale_items.unit_code`, `sale_items_product_name_not_blank`, `sale_items_sku_not_blank`, `sale_items_unit_code_not_blank`, `src/sales/repository.rs` |
| Sale customer snapshot | Historical `sales.(customer_name, customer_tax_id)` frozen from `customers` in the closing `UPDATE`; drafts read the live customer while closed sales read the frozen columns via `CASE WHEN status = 'draft' ... ELSE ... END`, preserving a `NULL` tax ID against later customer edits | Live customer registry row | `sales.customer_name`, `sales.customer_tax_id`, `sales_customer_tax_id_needs_its_customer`, `sales_customer_tax_id_not_blank`, `src/sales/repository.rs` |
| Payment term days | Per-customer/supplier default that computes the due date | Due date | `customers.payment_term_days`, `suppliers.payment_term_days` |

## Money and unified ledger

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Payment method | A named tender (cash, card, transfer) chosen when money is recorded, pointing at the default wallet future money lands in; past movements keep the wallet account they hit | Wallet (where the money lands) | `payment_methods`, `payment_methods.wallet_id`, `migrations/0001_init.sql` |
| Wallet | A place money actually sits or is owed from, linked 1:1 to a `wallet` ledger account; balance is derived from `ledger_wallet_balances` | Payment method | `wallets`, `wallets.ledger_account_id`, `ledger_wallet_balances` |
| Ledger account | A financial account (`wallet`, `customer_ar`, `supplier_ap`, `revenue`, `purchases`, `expense`, `adjustment`) with a fixed normal side (`debit` or `credit`) | A `customers`/`suppliers`/`wallets` domain row | `ledger_accounts`, `LedgerAccountKind`, `src/ledger/model.rs` |
| Journal entry | One atomic, immutable accounting event with global sequence `seq` whose `journal_lines` balance (`SUM(debit) = SUM(credit)`, ≥ 2 lines) | A single statement line | `journal_entries`, `JournalEntryType` |
| Journal line | One strictly-positive `debit` or `credit` posting on one `ledger_accounts` row, tagged with a `line_kind` from `JournalLineKind` and ordered deterministically by `(seq, line_no)` | Wallet movement (which is a projection over wallet lines) | `journal_lines`, `JournalLineKind` |
| Reversal entry | A `journal_entries` row with `entry_type = reversal` that exactly mirrors one other entry: unique non-self `reverses_entry_id`, every line `line_kind = reversal_leg` (valid only here), and a commit-time trigger checks the mirrored debits/credits; an entry can be reversed only once | A compensating manual expense or adjustment | `JournalEntryType::Reversal`, `JournalLineKind::ReversalLeg`, `journal_entries_not_self_reversal`, `migrations/0001_init.sql` |
| Wallet movement | API projection of one `journal_lines` row targeting a `wallet` account, typed by `WalletMovementKind` (11 values) | Party sub-ledger line | `src/payments/model.rs`, `src/payments/repository.rs` |
| Trial balance | Owner-only global audit report proving `SUM(debit) == SUM(credit)` across every `ledger_accounts` row, aggregated by `LedgerAccountKind` with `is_balanced`; managers get `403` | A party account statement | `GET /api/v1/ledger/trial-balance`, `Role::can_view_trial_balance`, `src/ledger/handlers.rs`, `src/ledger/repository.rs` |
| Amount | A positive money value with at most two decimals, at most `MAX_AMOUNT`. Three decimals are **rejected**, never rounded | A computed total | `validate_amount`, `src/accounts/validation.rs`, `src/money.rs` |

## Buy and return

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Purchase | A supplier-facing document with items, a supplier, an optional external reference and a status (draft/completed/cancelled) | Sale | `purchases`, `purchase_items` |
| External reference | The supplier's own invoice or document number for a purchase | Internal purchase id | `purchases.external_reference` |
| Purchase item snapshot | Historical `purchase_items.(product_name, sku, unit_code)` refreshed from the locked live `products` + `product_units` rows when the purchase completes (before the status flip so the closed-item triggers allow it); drafts read live catalog values while closed purchases read the frozen columns via `CASE WHEN status = 'draft' ... ELSE ... END`, preserving a `NULL` `sku` against later catalog edits | Live catalog display, or `purchase_items.unit_cost` (frozen when added) | `purchase_items.product_name`, `purchase_items.sku`, `purchase_items.unit_code`, `purchase_items_product_name_not_blank`, `purchase_items_sku_not_blank`, `purchase_items_unit_code_not_blank`, `src/purchases/repository.rs` |
| Purchase supplier snapshot | Historical `purchases.(supplier_name, supplier_tax_id)` frozen from `suppliers` in the closing `UPDATE`; drafts read the live supplier while closed purchases read the frozen columns via `CASE WHEN status = 'draft' ... ELSE ... END`, preserving a `NULL` tax ID against later supplier edits | Live supplier registry row | `purchases.supplier_name`, `purchases.supplier_tax_id`, `purchases_supplier_tax_id_needs_its_supplier`, `purchases_supplier_tax_id_not_blank`, `src/purchases/repository.rs` |
| Supplier cost history | Per-(product, supplier) row in `product_supplier_costs` holding the latest positive unit cost (`current_cost`), the immediately preceding distinct cost (`previous_cost`) and `last_purchase_id`; feeds purchase-entry prefills and `supplier_previous_cost` | The product's catalog cost (`products.cost`) | `product_supplier_costs`, `migrations/0001_init.sql`, `src/purchases/repository.rs` |
| Cost-change suggestion | A completed purchase line whose positive `unit_cost` differs from `products.cost`, returned in `cost_changes[]` with `direction` (`initial`/`increase`/`decrease`), `suggested_price`, `supplier_previous_cost` and optional `group_sync`; applying it is a separate confirmed bulk-pricing action | A catalog cost write made automatically by the purchase | `PurchaseCostChange`, `PurchaseCostChangeGroupSync`, `src/purchases/model.rs`, `src/purchases/repository.rs` |
| Purchase return | Sending goods back to a supplier against a completed purchase | Credit note (customer side) | `purchase_returns`, `purchase_return_items` |
| Purchase return line | A `purchase_return_items` row carrying `purchase_id` and `purchase_item_id`, `UNIQUE (purchase_return_id, purchase_item_id)`, and composite FKs to `purchase_returns(id, purchase_id)` and `purchase_items(purchase_id, id, product_id)`; deferred trigger `purchase_return_items_fit_purchase_line_check` reads the purchase line `FOR NO KEY UPDATE` and requires the frozen `unit_cost` and caps cumulative returned quantity per `purchase_item_id` at `purchase_items.quantity`, backed by the `purchase_return_items_purchase_item_idx` btree index | A loose product-only return line | `purchase_return_items`, `migrations/0001_init.sql` |
| Purchase return item snapshot | Historical `purchase_return_items.(product_name, sku, unit_code)` copied from the completed parent `purchase_items` snapshot when the return is issued; reads return the stored columns directly so later product/unit renames never rewrite a return, preserving a `NULL` `sku` | Live catalog display, or `purchase_return_items.unit_cost` (frozen when issued) | `purchase_return_items.product_name`, `purchase_return_items.sku`, `purchase_return_items.unit_code`, `purchase_return_items_product_name_not_blank`, `purchase_return_items_sku_not_blank`, `purchase_return_items_unit_code_not_blank`, `src/purchase_returns/repository.rs` |
| Purchase return supplier snapshot | `PurchaseReturnsSummaryResponse.supplier_tax_id` read directly from frozen `purchases.supplier_tax_id` (never `COALESCE` with live `suppliers.tax_id`), so a `NULL` tax ID at purchase completion stays `null` | Live supplier registry row | `purchases.supplier_tax_id`, `PurchaseReturnsSummaryResponse`, `src/purchase_returns/repository.rs` |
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
| Credit note line | A `credit_note_items` row carrying `sale_id` and `sale_item_id`, `UNIQUE (credit_note_id, sale_item_id)`, and composite FKs to `credit_notes(id, sale_id)` and `sale_items(sale_id, id, product_id)`; deferred trigger `credit_note_items_fit_sale_line_check` requires the frozen `unit_price` and caps cumulative credited quantity per `sale_item_id` at `sale_items.quantity` | A loose product-only credit line | `credit_note_items`, `migrations/0001_init.sql` |
| Credit note item snapshot | Historical `credit_note_items.(product_name, sku, unit_code)` copied from the completed parent `sale_items` snapshot when the note is issued; reads return the stored columns directly so later product/unit renames never rewrite a note, preserving a `NULL` `sku` | Live catalog display, or `credit_note_items.unit_price` (frozen when issued) | `credit_note_items.product_name`, `credit_note_items.sku`, `credit_note_items.unit_code`, `credit_note_items_product_name_not_blank`, `credit_note_items_sku_not_blank`, `credit_note_items_unit_code_not_blank`, `src/credit_notes/repository.rs` |
| Credit note customer snapshot | `SaleCreditNotesResponse.customer_tax_id` read directly from frozen `sales.customer_tax_id` (never `COALESCE` with live `customers.tax_id`), so a `NULL` tax ID at sale completion stays `null` | Live customer registry row | `sales.customer_tax_id`, `SaleCreditNotesResponse`, `src/credit_notes/repository.rs` |
| Surplus mode | Where the paid surplus of a return goes: `wallet_refund` (out/in of wallets via `return_refund`) or `customer_credit`/`supplier_credit` (stays as available credit) | Refund amount | `credit_note_surplus_mode`, `purchase_return_surplus_mode` |
| Credit refund | Paying out or receiving back standalone credit the account already held | Return refund (part of a credit note / purchase return) | `credit_refund`, `src/customer_accounts/service.rs`, `src/supplier_accounts/service.rs` |
| Idempotency key | A client-supplied non-blank string (≤100 chars) unique per `idempotency_scope` across entry types that makes money writes safe to retry | A database id | `MAX_IDEMPOTENCY_KEY_LEN`, `journal_entries_idempotency_uniq` |

## Cross-cutting

| Term | Meaning | Not to be confused with | In code |
|---|---|---|---|
| Ledger | An append-only accounting table (`ledger_accounts`, `journal_entries`, `journal_lines`, `ledger_allocations`) whose rows can never be updated or deleted; corrections use compensating entries or an exact-mirror reversal entry (`reverses_entry_id`, non-self) | An ordinary mutable table | Triggers in `migrations/0001_init.sql`, ADR 0006 & ADR 0015 |
| Derive, don't store | The house rule for anything computable (stock, markup, group cost/price/category, wallet balance, account position): compute it from the rows that own the fact | Caching | ADRs `0005`, `0015`, `ledger_party_balances`, `ledger_wallet_balances` |
| Business profile | The singleton `business_profile` row with store identity, contact, tax and bank data plus an optional PNG/JPEG/WebP logo; profile reads/writes and logo writes are owner-only, while logo bytes are readable by any session | General store settings | `business_profile`, `BusinessProfile`, `src/business_profile/service.rs` |
| General store settings | The singleton `app_settings` row holding the store IANA `timezone`, default UI `locale` (`en`/`es`), `time_format` (`auto`/`h12`/`h23`) and the out-of-stock sale policy `allow_out_of_stock_sales` (default `false`; when true completion skips the stock check and the balance may go negative); reads are open to any session, updates are owner-only | Business profile | `app_settings`, `AppSettings`, `src/settings/service.rs`, `src/sales/repository.rs` |
| Problem document | The RFC 7807 JSON body every error returns, with `type: about:blank` | An error code (there are none) | `src/error.rs` |
| Offline SQLx | Building without a live database by trusting the committed `.sqlx/` query cache | Migrations | `SQLX_OFFLINE`, `Makefile` |
| Probe | A browser end-to-end target selected by `PROBE` in the E2E suite | A unit test | `scripts/e2e.sh`, `Makefile` |
