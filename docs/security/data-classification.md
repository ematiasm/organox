---
title: Data classification
owner: TBD
sources:
  - README.md
  - migrations/0001_init_tables.sql
  - migrations/0010_add_app_settings.up.sql
  - migrations/0012_add_time_format.up.sql
  - migrations/0013_user_identity_and_status.up.sql
  - src/auth/model.rs
  - src/auth/password.rs
  - src/auth/token.rs
  - src/auth/extract.rs
  - src/auth/handlers.rs
  - src/auth/cleanup.rs
  - src/auth/repository.rs
  - src/ratelimit/account.rs
  - src/ratelimit/ip.rs
  - src/config.rs
  - src/error.rs
  - src/main.rs
  - src/routes.rs
  - src/text.rs
  - scripts/backup.sh
verified: fca520e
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
| **Internal** | Operational metadata with no business or personal content on its own: lockout counters, browser user agent, installation settings. |

There are exactly two roles, `owner` and `manager` (`src/auth/model.rs:41-49`).
Role checks exist for two things only: user management
(`src/auth/model.rs:65-68`, enforced in `src/auth/extract.rs:88-94`) and store
settings (`src/auth/model.rs:70-72`, enforced in `src/auth/extract.rs:97-103`).
Every other read in the API is available to **any authenticated user**, owner or
manager, because no handler applies a role check beyond those two.

## What is stored where

| Data | Where it lives | Classification | Who can read it | Retention (from code) |
|---|---|---|---|---|
| Password hashes | `users.password_hash`, PHC `argon2id` string, `CHECK (password_hash LIKE '$argon2%')` (`migrations/0001_init_tables.sql:510-518`) | Restricted | **Database only.** No DTO carries it; `PasswordHash`'s `Debug` is redacted (`src/auth/model.rs:34-39`) and it can only be built from hasher output (`src/auth/model.rs:23-27`) | Life of the account. No expiry, no rehash schedule in code (`src/auth/password.rs:33-63`) |
| Session token, plaintext | The `session` cookie in the browser and the process memory that writes it (`src/auth/extract.rs:24-42`); never written to Postgres | Restricted | The browser holding it | Cookie expiry = the row's `expires_at`: 7 days sliding, 30 days absolute (`src/auth/model.rs:137-147`) |
| Session token hash (SHA-256) | `sessions.token_hash` (primary key), with `user_id`, `user_agent`, `created_at`, `last_used_at`, `expires_at` (`migrations/0001_init_tables.sql:407-414`) | Restricted | **Database only.** `TokenHash`'s `Debug` is redacted (`src/auth/token.rs:65-69`); storing the hash means reading the table shows that sessions exist, not how to use them (`docs/auth.md:40-45`) | Deleted when expired: hourly purge (`src/auth/cleanup.rs:17`, `src/auth/repository.rs:613-619`); deleted on logout (`src/auth/repository.rs:603`), on password change/reset and on deactivation (`src/auth/repository.rs:436`) |
| Browser user agent | `sessions.user_agent`, truncated to `MAX_USER_AGENT_LEN` = 512 characters (`src/text.rs:16`, applied in `src/auth/handlers.rs:153-162`) | Internal | **Database only** | Same as the session row |
| Per-account lockout counters | `login_attempts`: `username`, `failed_count`, `window_start`, `blocked_until`, `updated_at` (`migrations/0001_init_tables.sql:249-256`; column renamed `email`→`username` in `migrations/0013_user_identity_and_status.up.sql:97-108`) | Internal — a username is an identifier, not a secret | **Database only**; the comment on the column states there is deliberately no FK to `users` so attempts cannot enumerate accounts (`migrations/0013_user_identity_and_status.up.sql:118`) | Purged when `updated_at` is older than `max(24 h, window + block)` and the lock has lapsed (`src/auth/cleanup.rs:19-26`, `src/ratelimit/account.rs:338-351`); success clears the row for that username (`src/ratelimit/account.rs:324`) |
| Client IP addresses | **Nowhere persistent.** The per-IP limiter is an in-process `HashMap` of fixed windows (`src/ratelimit/ip.rs:1-24`, `:64-74`), bounded to 100 000 entries (`src/ratelimit/ip.rs:29`) | Confidential while in memory | The process | Lost on restart, and pruned by window expiry (`src/ratelimit/ip.rs:76-90`). IPs appear in warning logs — see [Logs](#logs) |
| Staff identity | `users.username`, `users.display_name`, `users.email` (nullable), `users.is_active` (`migrations/0013_user_identity_and_status.up.sql:9-12`, `:78-95`) | Confidential (PII: email) | Owner-only via `GET /api/v1/users` (`src/auth/handlers.rs:50`, `src/auth/extract.rs:88-94`); a user's own row via `GET /api/v1/auth/me` (`src/auth/handlers.rs:49`); the public `display_name` alone, projected as `ActorRef { id, display_name }`, on business documents (`src/auth/model.rs:95-101`) | Life of the account; deactivation is soft (`is_active`) so historical ledger attribution survives (`migrations/0013_user_identity_and_status.up.sql:1-4`) |
| Customer PII | `customers.name`, `tax_id`, `email`, `phone`, `credit_limit`, `is_active` (`migrations/0001_init_tables.sql:228-243`) | Confidential (PII) | Any authenticated user (no role check on the customers handlers) | Life of the record; rows are deactivated, not deleted |
| Supplier PII | `suppliers.name`, `tax_id`, `email`, `phone`, `credit_limit`, `is_active` (`migrations/0001_init_tables.sql:489-504`) | Confidential (PII) | Any authenticated user | Life of the record; deactivated, not deleted |
| Business financials | `sales`, `sale_items`, `purchases`, `purchase_items`, `credit_notes`, `credit_note_items`, `purchase_returns`, `purchase_return_items`, `wallets`, `wallet_movements`, `customer_account_entries`, `supplier_account_entries`, and their allocation tables (`migrations/0001_init_tables.sql:144-225`, `:300-405`, `:437-487`, `:525-567`) | Confidential (business) | Any authenticated user | Permanent. No code path deletes a completed document or a ledger row; draft line items are the only deletes (`src/sales/repository.rs:318-329`, `src/purchases/repository.rs:586-598`) and both are gated on the draft status (`is_editable()`) |
| Catalog and stock ledger | `products`, `product_units`, `product_groups`, `categories`, `stock_movements` (`migrations/0001_init_tables.sql:276-298`, `:420-435`; `migrations/0005_add_product_groups.up.sql`, `migrations/0007_add_categories.up.sql`, `migrations/0016_add_product_units.up.sql`). `product_units` holds only operator-chosen codes and labels (`code`, `name`, `allows_fractional`, `is_active`) — no personal data | Internal | Any authenticated user | Permanent (append-only stock ledger, `README.md:95`) |
| Payment methods | `payment_methods`: `name`, `wallet_id`, `is_active` (`migrations/0001_init_tables.sql:262-274`). No card, account or bank detail is stored anywhere in the schema | Internal — an operator-chosen label and which wallet it draws from | Any authenticated user: the payments handlers apply no role check (`src/payments/handlers.rs:188-443`) | Mutable in place, deactivated with `is_active` (`src/payments/service.rs:148-166`); `updated_at` is maintained by the trigger (`migrations/0002_init_functions_triggers.sql:782`) |
| Installation settings | `app_settings`, a single row: `timezone`, `locale` (`migrations/0010_add_app_settings.up.sql:12-20`) and `time_format` (`migrations/0012_add_time_format.up.sql:13-14`) | Internal | Owner-only writes (`src/auth/extract.rs:97-103`); reads are part of normal screens | Overwritten in place; `updated_at` records the last change |
| Whole-database backups | `organox-YYYY-MM-DD.dump` and monthly `organox-YYYY-MM.dump` files under `BACKUP_DIR`, default `$HOME/organox-backups` (`scripts/backup.sh:28-30`, `:41-42`) | Restricted — one file contains every row above | The operator user who runs the script; mode `0600` with `umask 077` (`scripts/backup.sh:15`, `:86`). The application cannot read them (`docs/backup.md:20-21`) | 14 daily + 12 monthly (`scripts/backup.sh:29-30`), computed from the directory on every run (`scripts/backup.sh:102-143`). Offsite copies do not exist yet (`docs/backup.md:32-40`) |

> Inferred: the `Confidential` rows are readable by `manager` as well as `owner`
> because no handler between `src/customers/handlers.rs` and
> `src/supplier_accounts/handlers.rs` calls a `require_*` method. That is the
> current behavior of the code, not a stated access policy.

## Logs

The application writes to stdout/stderr through one `tracing` subscriber
(`src/telemetry.rs:7-21`); the format is `json` or `pretty`
(`src/config.rs:77-85`). What reaches those logs:

| What appears | Redacted? | Source |
|---|---|---|
| Method, path, status and latency for every request. The request id is generated and echoed in the response header, but the trace span records no headers (`DefaultMakeSpan::new()`, no `include_headers`), so it is **not** in the log line | Paths are logged verbatim, so resource UUIDs and usernames in a path appear in full. Request bodies are never logged | `src/routes.rs:91-99` (`TraceLayer`, `PropagateRequestIdLayer`, `SetRequestIdLayer`) |
| 5xx failures with the internal error string — including the `sqlx` message for `DatabaseUnavailable`/`Internal` | No. This is deliberate: the detail is logged, never serialized to the client | `src/error.rs:122-126`; the client-facing text is fixed at `src/error.rs:106-117` |
| 4xx rejections: status only, no internal detail | n/a — nothing internal is included | `src/error.rs:126-128` |
| The attempted `username` on a login lockout, or on the attempt that arms one | No | `src/auth/handlers.rs:287` (the locked attempt); the three `WARN` events that arm a lock log the same `username` with its `blocked_until` (`src/auth/service.rs:619-624`, `:635-640`, `:651-656`), as does a blocked password change (`src/auth/service.rs:486-490`) |
| The client IP on an exceeded per-IP limit | No | `src/ratelimit/middleware.rs:32` |
| Cleanup pass counts (`expired_sessions`, `stale_attempts`) | No identifiers, only counts | `src/auth/cleanup.rs:60-66` |
| Startup configuration failures | **Partially.** The message names the key; an *invalid* value is echoed back, while a *missing* `DATABASE_URL` echoes only the key name. It reaches stderr only, never the log: `Config::from_env` runs before `telemetry::init`, so no logger exists yet | `src/config.rs:158-160` (boolean), `:172` (number or duration), `:143-148` (missing key); written at `src/main.rs:15-16`, ordering at `src/main.rs:23-24` |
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
| Everything else | No purge path exists in code | — |

Legal / contractual retention for customer, supplier, and financial records:
`TBD (owner: …)`. For comparison, the shortest retention the code performs on
purpose is the session purge above; no business record is ever removed.

## What is deliberately not stored

- **No plaintext password** anywhere: `.env` holds no user password by design,
  and the first account is created through `/setup`
  (`docs/auth.md:149-151`, `README.md:19`).
- **No plaintext session token** in Postgres — only its SHA-256
  (`src/auth/token.rs:39-46`, `docs/auth.md:40-45`).
- **No persistent IP address**, so there is no per-IP audit trail to hand over
  in an incident: the limit is in memory only (`src/ratelimit/ip.rs:10-19`).

## Open questions

- Who may hold a copy of a database dump, and must it be encrypted at rest
  outside the host? `TBD (owner: …)`
- Legal retention for sales, purchases, and customer/supplier records.
  `TBD (owner: …)`
- Is `manager` intended to read customer PII and business financials, or is the
  missing role check in those handlers an oversight? `TBD (owner: …)`
- Log retention and who may read container logs: not configured in this
  repository beyond the container `json-file` driver's `max-size`/`max-file`
  (`compose.prod.yaml:10-14`). `TBD (owner: …)`
