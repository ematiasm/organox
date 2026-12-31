---
title: Data classification
owner: TBD
sources:
  - README.md
  - migrations/0001_init.sql
  - src/auth/model.rs
  - src/auth/password.rs
  - src/auth/token.rs
  - src/auth/extract.rs
  - src/auth/handlers.rs
  - src/auth/cleanup.rs
  - src/auth/repository.rs
  - src/business_profile/model.rs
  - src/business_profile/handlers.rs
  - src/business_profile/service.rs
  - src/business_profile/repository.rs
  - src/ledger/handlers.rs
  - src/settings/handlers.rs
  - src/ratelimit/account.rs
  - src/ratelimit/ip.rs
  - src/config.rs
  - src/error.rs
  - src/main.rs
  - src/routes.rs
  - src/text.rs
  - src/customers/handlers.rs
  - src/supplier_accounts/handlers.rs
  - src/sales/repository.rs
  - src/purchases/repository.rs
  - src/payments/handlers.rs
  - src/payments/service.rs
  - src/ratelimit/middleware.rs
  - scripts/backup.sh
  - compose.prod.yaml
  - migrations/0015_stock_adjustments_enum.sql
  - migrations/0016_stock_adjustments.sql
  - migrations/0017_stock_movements_require_source.sql
  - src/auth/service.rs
  - src/db.rs
  - src/suppliers/handlers.rs
  - src/telemetry.rs
verified: 13ca126
status: current
---

# Data classification

What sensitive data this deployment holds, where each piece lives, who can read
it, and how long the code keeps it.

Two limits on what this document can say:

- **The retention values are the ones the code enforces**, each with its
  `path:line`. Anything the law or the business requires beyond that is not in
  the code and is not invented here.
- **The classification labels below describe what the code enforces today.**
  The handling rules attached to each label (who may copy a database dump, what
  must be encrypted at rest, breach notification) are policy, and are
  `TBD (owner: …)` in [Open questions](#open-questions).

## Classification labels used here

| Label | Meaning in this repository |
|---|---|
| **Restricted** | Reading it lets you act as a user or take over the installation: credentials, session material, and the full-database dump. Nothing in the HTTP API ever returns these values. |
| **Confidential** | Personal data (PII) and business financials. Returned to authenticated users who already need it for their screen; never returned to an unauthenticated caller. |
| **Internal** | Operational metadata with no business or personal content on its own: lockout counters, browser user agent, installation settings, store logo. |

There are exactly two roles, `owner` and `manager` (`src/auth/model.rs:41-49`).
Role checks exist for four capabilities: user management
(`src/auth/model.rs:65-67`, enforced in `src/auth/extract.rs:88-94`), general
store settings (`src/auth/model.rs:70-72`, enforced in
`src/auth/extract.rs:97-103`), the business profile including bank data
(`src/auth/model.rs:76-78`, enforced in `src/auth/extract.rs:107-113`), and the
global trial balance (`src/auth/model.rs:82-84`, enforced in
`src/auth/extract.rs:116-122`). Every other read in the API is available to
**any authenticated user**, owner or manager, because no handler applies a role
check beyond those four. The business logo bytes are the one shared part of the
business-profile surface: any authenticated user may `GET`
`/api/v1/business-profile/logo`, while upload and delete stay owner-only
(`src/business_profile/handlers.rs:255`, `:330`, `:392`).

## What is stored where

| Data | Where it lives | Classification | Who can read it | Retention (from code) |
|---|---|---|---|---|
| Password hashes | `users.password_hash`, PHC `argon2id` string, `CHECK (password_hash LIKE '$argon2%')` (`migrations/0001_init.sql:878-892`, constraint at `:890`) | Restricted | **Database only.** No DTO carries it; `PasswordHash`'s `Debug` is redacted (`src/auth/model.rs:34-39`) and it can only be built from hasher output (`src/auth/model.rs:23-27`) | Life of the account. No expiry, no rehash schedule in code (`src/auth/password.rs:33-63`) |
| Session token, plaintext | The `session` cookie in the browser and the process memory that writes it (`src/auth/extract.rs:24-42`); never written to Postgres | Restricted | The browser holding it | Cookie expiry = the row's `expires_at`: 7 days sliding, 30 days absolute (`src/auth/model.rs:156-167`) |
| Session token hash (SHA-256) | `sessions.token_hash` (primary key), with `user_id`, `user_agent`, `created_at`, `last_used_at`, `expires_at` (`migrations/0001_init.sql:821-828`) | Restricted | **Database only.** `TokenHash`'s `Debug` is redacted (`src/auth/token.rs:65-69`); storing the hash means reading the table shows that sessions exist, not how to use them (`docs/auth.md:40-45`) | Deleted when expired: hourly purge (`src/auth/cleanup.rs:17`, `src/auth/repository.rs:613-619`); deleted on logout (`src/auth/repository.rs:601-610`), on password change/reset and on deactivation (`src/auth/repository.rs:424-447`) |
| Browser user agent | `sessions.user_agent`, truncated to `MAX_USER_AGENT_LEN` = 512 characters (`src/text.rs:16`, applied in `src/auth/handlers.rs:183-192`) | Internal | **Database only** | Same as the session row |
| Per-account lockout counters | `login_attempts`: `username`, `failed_count`, `window_start`, `blocked_until`, `updated_at` (`migrations/0001_init.sql:589-596`). `username` is deliberately not tied to `users` by a foreign key so attempts cannot enumerate accounts (`migrations/0001_init.sql:2797`) | Internal — a username is an identifier, not a secret | **Database only** | Purged when `updated_at` is older than `max(24 h, window + block)` and the lock has lapsed (`src/auth/cleanup.rs:19-26`, `src/ratelimit/account.rs:338-351`); success clears the row for that username (`src/ratelimit/account.rs:322-331`) |
| Client IP addresses | **Nowhere persistent.** The per-IP limiter is an in-process `HashMap` of fixed windows (`src/ratelimit/ip.rs:1-24`, `:64-74`), bounded to 100 000 entries (`src/ratelimit/ip.rs:29`) | Confidential while in memory | The process | Lost on restart, and pruned by window expiry (`src/ratelimit/ip.rs:76-102`). IPs appear in warning logs — see [Logs](#logs) |
| Staff identity | `users.username`, `users.display_name`, `users.email` (nullable), `users.is_active` (`migrations/0001_init.sql:878-892`) | Confidential (PII: email) | Owner-only via `GET /api/v1/users` (`src/auth/handlers.rs:50`, `:428`, enforced `src/auth/extract.rs:88-94`); a user's own row via `GET /api/v1/auth/me` (`src/auth/handlers.rs:49`, `:398-407`); the public `display_name` alone, projected as `ActorRef { id, display_name }`, on business documents (`src/auth/model.rs:107-123`) | Life of the account; deactivation is soft (`is_active`) so historical ledger attribution survives (`migrations/0001_init.sql:878-892`, column comment at `:2958`); referenced users are protected by `ON DELETE RESTRICT` actor foreign keys (`:1391-1451`) |
| Business profile identity, contact and bank data | `business_profile`: `trade_name`, `legal_name`, `address`, `phone`, `email`, `tax_id`, `bank_name`, `bank_account`, `bank_account_holder`, `bank_note`, `updated_at` (`migrations/0001_init.sql:490-502`) | Confidential (PII and business bank data) | **Owner-only:** `GET`/`PATCH /api/v1/business-profile` enforce `require_business_management` (`src/business_profile/handlers.rs:165`, `:197`; `src/auth/extract.rs:107-113`). Manager accounts never receive these fields; the setup request can populate them atomically with the first owner (`src/auth/handlers.rs:248-259`) | Overwritten in place; `updated_at` maintained by the trigger (`migrations/0001_init.sql:1981`); no delete path |
| Business logo image | `business_profile.logo_data` (`bytea`) and `logo_content_type` (`text`), pair and size `CHECK` constraints (`migrations/0001_init.sql:503-506`). Max 512 KiB; only PNG, JPEG or WebP detected from magic bytes (`src/business_profile/service.rs:40`, `:48-58`, `:76-90`) | Internal — operator-chosen store artwork; unlike the profile it carries no bank data | Any authenticated user may read the bytes (`GET /api/v1/business-profile/logo`, `src/business_profile/handlers.rs:255-305`, `src/business_profile/service.rs:338-345`); writes are owner-only (`src/business_profile/handlers.rs:335`, `:396`) | Replaced or cleared in place; no history rows; included in every database backup |
| Customer PII | `customers.name`, `tax_id`, `email`, `phone`, `credit_limit`, `payment_term_days`, `is_active` (`migrations/0001_init.sql:564-582`); `sales.customer_tax_id` keeps a frozen copy of `tax_id` on closed sales, and `sale_items.product_name`, `sale_items.sku`, `sale_items.unit_code` keep the historical catalog snapshot on closed sale lines | Confidential (PII) | Any authenticated user (no role check in the customers handlers, `src/customers/handlers.rs:25-30`); sale snapshots are readable through the sales routes by any authenticated user | Life of the record; rows are deactivated, not deleted (`migrations/0001_init.sql:571`). Closed sale snapshots are permanent because closed sales and their lines are immutable |
| Supplier PII | `suppliers.name`, `tax_id`, `email`, `phone`, `credit_limit`, `payment_term_days`, `is_active` (`migrations/0001_init.sql:853-871`); `purchases.supplier_tax_id` keeps a frozen copy of `tax_id` on closed purchases, and `purchase_items.product_name`, `purchase_items.sku`, `purchase_items.unit_code` keep the historical catalog snapshot on closed purchase lines | Confidential (PII) | Any authenticated user (no role check in the suppliers handlers, `src/suppliers/handlers.rs:24-30`); purchase snapshots are readable through the purchases routes by any authenticated user | Life of the record; deactivated, not deleted (`migrations/0001_init.sql:860`). Closed purchase snapshots are permanent because closed purchases and their lines are immutable |
| Business financials | `sales`, `sale_items` (`migrations/0001_init.sql:797-814`, `:781-790`), `purchases`, `purchase_items` (`:754-774`, `:704-713`), `credit_notes`, `credit_note_items` (`:545-557`, `:530-538`), `purchase_returns`, `purchase_return_items` (`:735-747`, `:720-728`), `wallets` (`:899-907`), and the unified double-entry sub-ledger tables `ledger_accounts`, `journal_entries`, `journal_lines`, `ledger_allocations` (`:915-1005`) with derived views `ledger_wallet_balances`, `ledger_party_balances` (`:1923-1969`). Sale documents also preserve the historical snapshot columns `sales.customer_tax_id` and `sale_items.(product_name, sku, unit_code)` frozen at completion; purchase documents preserve `purchases.supplier_tax_id` and `purchase_items.(product_name, sku, unit_code)` frozen at completion | Confidential (business) | Any authenticated user for documents, accounts and wallets; the global trial-balance report is **owner-only** (`src/ledger/handlers.rs:54-64`, `src/auth/extract.rs:116-122`) | Permanent. Closed documents, stock movements, credit notes, purchase returns and all four ledger tables are protected by append-only/immutability triggers (`migrations/0001_init.sql:2002-2009`, `:2100-2107`, `:2163`, `:2588-2602`); no code path deletes a completed document or a ledger row. Draft line items are the only deletes (`src/sales/repository.rs:340-347`, `src/purchases/repository.rs:623-629`) and both are gated on the draft status (`is_editable()`) |
| Catalog and stock ledger | `products`, `product_units`, `product_groups`, `categories`, `stock_movements` (`migrations/0001_init.sql:673-697`, `:653-666`, `:618-629`, `:515-523`, `:835-846`), and auditable stock adjustments `stock_adjustments` / `stock_adjustment_items` (`migrations/0016_stock_adjustments.sql`). `product_units` holds only operator-chosen codes and labels (`code`, `name`, `allows_fractional`, `is_active`) — no personal data. `product_groups.share_price` is a boolean policy in the consolidated baseline (`migrations/0001_init.sql:627`) | Internal | Any authenticated user | Permanent (append-only stock ledger, `migrations/0001_init.sql:2163`; stock adjustments are append-only except a single reversal transition, `migrations/0016_stock_adjustments.sql`; `README.md`) |
| Payment methods | `payment_methods`: `name`, `wallet_id`, `is_active` (`migrations/0001_init.sql:603-611`). No card, account or bank detail is stored anywhere in the schema | Internal — an operator-chosen label and which wallet it draws from | Any authenticated user: the payments handlers apply no role check (`src/payments/handlers.rs:31-44`, every handler takes `AuthUser` only, e.g. `:186-190`) | Mutable in place, deactivated with `is_active` (`src/payments/service.rs:148-165`); `updated_at` is maintained by the trigger (`migrations/0001_init.sql:2023`) |
| Installation settings | `app_settings`, a single row: `timezone`, `locale`, `time_format` and `allow_out_of_stock_sales` (`migrations/0001_init.sql:473-483`) | Internal | Reads are available to any authenticated user (`src/settings/handlers.rs:17-18`, `:90-95`); writes are owner-only (`src/settings/handlers.rs:120`, enforced by `src/auth/extract.rs:97-103`) | Overwritten in place; `updated_at` records the last change (`migrations/0001_init.sql:1974`) |
| Whole-database backups | `organox-YYYY-MM-DD.dump` and monthly `organox-YYYY-MM.dump` files under `BACKUP_DIR`, default `$HOME/organox-backups` (`scripts/backup.sh:28-30`, `:41-42`); one dump contains every row above, including `business_profile.logo_data` | Restricted — one file contains every row above | The operator user who runs the script; mode `0600` with `umask 077` (`scripts/backup.sh:15`, `:86`). The application cannot read them (`docs/backup.md:24-25`) | 14 daily + 12 monthly (`scripts/backup.sh:29-30`), computed from the directory on every run (`scripts/backup.sh:102-143`). Offsite copies do not exist yet (`docs/backup.md:36-44`) |

> Inferred: the `Confidential` rows for customers, suppliers and financial
> documents are readable by `manager` as well as `owner` because no handler
> between `src/customers/handlers.rs` and `src/supplier_accounts/handlers.rs`
> calls a `require_*` method. That is the current behavior of the code, not a
> stated access policy; the business profile and trial balance are the
> exceptions. The logo is labeled Internal from the handler's rationale that it
> carries no bank data and is readable by any authenticated user
> (`src/business_profile/handlers.rs:232-234`).

## Logs

The application writes to stdout/stderr through one `tracing` subscriber
(`src/telemetry.rs:7-21`); the format is `json` or `pretty`
(`src/config.rs:77-85`). What reaches those logs:

| What appears | Redacted? | Source |
|---|---|---|
| Method, path, status and latency for every request. The request id is generated and echoed in the response header, but the trace span records no headers (`DefaultMakeSpan::new()`, no `include_headers`), so it is **not** in the log line | Paths are logged verbatim, so resource UUIDs and usernames in a path appear in full. Request bodies are never logged | `src/routes.rs:91-99` (`TraceLayer`, `PropagateRequestIdLayer`, `SetRequestIdLayer`) |
| 5xx failures with the internal error string — including the `sqlx` message for `DatabaseUnavailable`/`Internal` | No. This is deliberate: the detail is logged, never serialized to the client | `src/error.rs:146-152`; the client-facing text is fixed at `src/error.rs:132-143` |
| 4xx rejections: status only, no internal detail | n/a — nothing internal is included, **except** the quantity-rule `23514` backstop, which logs the raw database text before returning a fixed `409` (`src/error.rs:72-80`), and a business-profile lock timeout, which logs the database error before returning `409` (`src/business_profile/handlers.rs:415-420`) | `src/error.rs:150-152` |
| The attempted `username` on a login lockout, or on the attempt that arms one | No | `src/auth/handlers.rs:329-333` (the locked login attempt); login attempts that arm a lock log the same `username` with `blocked_until` (`src/auth/service.rs:632-638`, `:648-654`, `:664-670`), as do password-change attempts (`src/auth/service.rs:498-505`, `:519-527`) |
| The client IP on an exceeded per-IP limit | No | `src/ratelimit/middleware.rs:32` |
| Cleanup pass counts (`expired_sessions`, `stale_attempts`) | No identifiers, only counts | `src/auth/cleanup.rs:60-66` |
| Startup configuration failures | **Partially.** The message names the key; an *invalid* value is echoed back, while a *missing* `DATABASE_URL` echoes only the key name. It reaches stderr only, never the log: `Config::from_env` runs before `telemetry::init`, so no logger exists yet | `src/config.rs:158-160` (boolean), `:169-172` (number or duration), `:143-148` (missing key); written at `src/main.rs:15-16`, ordering at `src/main.rs:23-24` |
| Session tokens, session token hashes, password hashes | **Yes.** All three types have redacted `Debug` impls, so formatting one prints the redaction, never the value | `src/auth/token.rs:49-53`, `:65-69`, `src/auth/model.rs:34-39` |

`DATABASE_URL` — and therefore the database password inside it — is never
logged: it is parsed into a pool (`src/db.rs:17-25`) and the startup log reports
only `bind` and `db_max_connections` (`src/main.rs:34-38`).

> Inferred: the log stream is therefore `Confidential` in aggregate — it carries
> usernames and IPs — even though no single line carries a credential. Whoever
> can read the container logs can see who tried to log in and from where.

## Retention summary

| Data | Kept | Enforced by |
|---|---|---|
| Expired sessions | Purged at most one hour after expiry | `src/auth/cleanup.rs:17`, `src/main.rs:68` |
| Stale `login_attempts` | Purged after `max(24 h, 15 min + block)` of inactivity, and only once the block has lapsed | `src/auth/cleanup.rs:19-26` |
| Backup archives | 14 daily + 12 monthly | `scripts/backup.sh:29-30` |
| Business profile and logo | Overwritten or cleared in place; no history rows | `src/business_profile/repository.rs:94-132`, `:174-204` |
| Everything else | No purge path exists in code | — |

Legal / contractual retention for customer, supplier, and financial records:
`TBD (owner: …)`. For comparison, the shortest retention the code performs on
purpose is the session purge above; no business record is ever removed.

## What is deliberately not stored

- **No plaintext password** anywhere: `.env` holds no user password by design,
  and the first account is created through `/setup`
  (`docs/auth.md:156-161`, `README.md:19`).
- **No plaintext session token** in Postgres — only its SHA-256
  (`src/auth/token.rs:39-46`, `docs/auth.md:40-45`).
- **No persistent IP address**, so there is no per-IP audit trail to hand over
  in an incident: the limit is in memory only (`src/ratelimit/ip.rs:10-19`).
- **No hidden business-profile history**: the singleton row is replaced in
  place, and the logo bytes never travel in the profile JSON (`has_logo` is
  computed, `src/business_profile/repository.rs:49-52`).

## Open questions

- Who may hold a copy of a database dump, and must it be encrypted at rest
  outside the host? `TBD (owner: …)`
- Legal retention for sales, purchases, and customer/supplier records.
  `TBD (owner: …)`
- Is `manager` intended to read customer PII and business financials, or is the
  missing role check in those handlers an oversight? `TBD (owner: …)`
- Should any authenticated user continue to read the store logo, or should its
  `GET` become owner-only like the rest of the business profile?
  `TBD (owner: …)`
- Log retention and who may read container logs: not configured in this
  repository beyond the container `json-file` driver's `max-size`/`max-file`
  (`compose.prod.yaml:10-14`). `TBD (owner: …)`
