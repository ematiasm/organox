# organox — documentation

organox is single-tenant business management for one SMB: catalog and stock, point-of-sale sales, purchases, and the customer and supplier accounts that settle them. It is a Rust backend (Axum + SQLx + PostgreSQL) that serves a static SvelteKit SPA from the same origin (`README.md:1-5`).

## Start here

- [Run it locally](operations/local-setup.md) — Postgres included, no timing promise invented
- [Glossary](glossary.md) — the words this codebase gives a precise meaning
- [System context](architecture/c4-context.md) → [Containers](architecture/c4-containers.md) → [Deployment](architecture/deployment.md)
- [Data model](data-model.md) — every table, who writes it, and how money is represented
- Non-functional requirements: [nfr.md](architecture/nfr.md) — what is fixed in code, and what is still `TBD`

## How these documents are organised

Two conventions, and the reason for the second:

1. **System-wide documents live by type**: `architecture/`, `adr/`, `security/`, `operations/`, `api/`.
2. **Feature documents live flat, at `docs/<feature>.md`**, not under `docs/features/<feature>/`.

The 13 feature documents predate this tree, run from 118 to 561 lines each, and are linked from the repository `README.md`; the code is organised by domain module under `src/` (`src/lib.rs:6-29`) with the routes merged under `/api/v1` (`src/routes.rs:196-223`). Moving them into per-feature folders would have split the same facts across a second home for no gain, so each feature keeps one document, and the material that would have been `data.md` / `states.md` / `flows.md` lives in exactly one place:

- **tables, columns, writers and money rules** → [data-model.md](data-model.md);
- **lifecycles** → a `## Lifecycle` section inside the feature document that owns the state: the Postgres status enum for sales and purchases (`sale_status`, `purchase_status`), and for auth the activity flag plus the session row, because neither is an enum — `users.is_active` is a `boolean` and a session is live while `expires_at > now()` (`docs/auth.md:290-295`);
- **flows** → the sequence the feature document already narrates, quoted against the service functions that perform it.

## Features

| Feature | What it does | Document |
|---|---|---|
| Authentication | Sessions, roles, setup, user management | [auth.md](auth.md) |
| Login rate limiting | Per-account and per-IP limits on the credential endpoints | [ratelimit.md](ratelimit.md) |
| Catalog and stock | Products, groups, categories, barcodes, the movement ledger | [catalog.md](catalog.md) |
| Sales | The server-side cart, drafts, completion, on-account sales | [sales.md](sales.md) |
| Payments | Payment methods, wallets and the wallet ledger | [payments.md](payments.md) |
| Credit notes | Reversing a completed sale, and where the surplus goes | [credit-notes.md](credit-notes.md) |
| Customers | Counterparty records, deactivation, search | [customers.md](customers.md) |
| Customer accounts | Credit sales, receipts, allocations, receivables, aging | [customer-accounts.md](customer-accounts.md) |
| Purchases | Supplier documents, external reference, completion | [purchases.md](purchases.md) |
| Purchase returns | Returning goods against a completed purchase | [purchase-returns.md](purchase-returns.md) |
| Suppliers | Counterparty records and terms | [suppliers.md](suppliers.md) |
| Supplier accounts | On-account purchases, payments, payables, aging | [supplier-accounts.md](supplier-accounts.md) |
| Backup and restore | Host-level dumps, retention, restore checks | [backup.md](backup.md) |

## Decisions

Accepted ADRs, each recording a decision the repository already enforces. They explain *why*; the feature documents explain *what*.

| ADR | Decision |
|---|---|
| [0001](adr/0001-serve-the-spa-from-the-api-origin.md) | Serve the SPA from the API origin — no CORS, and Strict cookies work |
| [0002](adr/0002-server-side-sessions-instead-of-jwts.md) | Server-side sessions instead of JWTs, so logout and revocation are immediate |
| [0003](adr/0003-argon2id-for-password-hashing.md) | Argon2id for password hashing |
| [0004](adr/0004-samesite-strict-cookie-instead-of-a-csrf-token.md) | `SameSite=Strict` instead of a CSRF token |
| [0005](adr/0005-derive-stock-from-the-movement-ledger.md) | Stock is derived from the movement ledger, never stored |
| [0006](adr/0006-ledgers-are-append-only.md) | Ledgers are append-only; corrections are compensating entries |
| [0007](adr/0007-migrations-run-out-of-band.md) | Migrations run out of band, once, from a dedicated binary |
| [0008](adr/0008-two-roles-with-boolean-capabilities.md) | Two roles with boolean capabilities, not a permissions table |
| [0009](adr/0009-counterparties-are-deactivated-not-deleted.md) | Customers and suppliers are deactivated, never deleted |
| [0010](adr/0010-one-deployment-one-business.md) | One deployment serves one business — no tenant column anywhere |
| [0011](adr/0011-errors-are-rfc-7807-problem-documents.md) | Errors are RFC 7807 problem documents; the status is the contract |
| [0012](adr/0012-decimals-travel-as-strings.md) | Decimals travel as strings, never as JSON floats |

## Operations and security

| Area | Document |
|---|---|
| Deploy and roll back | [operations/deploy-and-rollback.md](operations/deploy-and-rollback.md) |
| Configuration (every environment variable) | [operations/config.md](operations/config.md) |
| Error catalogue | [operations/errors.md](operations/errors.md) |
| Local setup | [operations/local-setup.md](operations/local-setup.md) |
| Runbook: database unavailable | [operations/runbooks/database-unavailable.md](operations/runbooks/database-unavailable.md) |
| Runbook: restore from backup | [operations/runbooks/restore-from-backup.md](operations/runbooks/restore-from-backup.md) |
| Data classification and retention | [security/data-classification.md](security/data-classification.md) |
| Threat model (STRIDE per boundary) | [security/threat-model.md](security/threat-model.md) |
| API contract | [api/README.md](api/README.md) — generated, see `make fe-schema` |

## Known stale statements

These were found while writing the tree above and deliberately **not** fixed, because that pass only added front matter and Lifecycle sections. They are real defects in prose, listed here rather than silently corrected; each is tracked as its own issue so it can be decided rather than forgotten.

1. **[purchases.md](purchases.md)** says `suppliers.credit_limit` is enforced at completion and answers `409` naming the remaining credit. It is not enforced: `authorize_credit` takes `_amount` unused and checks only `is_active` (`src/supplier_accounts/repository/writes.rs:134-154`). [supplier-accounts.md](supplier-accounts.md) describes the real behaviour. Tracked in [#253](https://github.com/ematiasm/organox/issues/253).
2. **Five documents cite migrations that no longer exist** after the pre-production schema squash: [customers.md](customers.md) (`0014_sales_customer.sql`), [customer-accounts.md](customer-accounts.md) (`0015_customer_accounts.sql`, and the bare `0041`/`0042`), [supplier-accounts.md](supplier-accounts.md) (`0025`, `0026`, `0030`, `0031`, `0040`), [suppliers.md](suppliers.md) (`0024`, `0026`) and [payments.md](payments.md) (`0027`-`0029`). The schema those files describe now lives in the squashed `migrations/0001`-`0004`, plus the later `0005`-`0014`. Tracked in [#254](https://github.com/ematiasm/organox/issues/254).
3. **[purchases.md](purchases.md) and [sales.md](sales.md)** describe the transition guards correctly in prose, and their `## Lifecycle` sections end with "Findings. None found" — so the one asymmetry worth knowing is recorded here: `close_sale` (`src/sales/repository.rs:1030-1043`) and `close_purchase` (`src/purchases/repository.rs:1273-1286`) both close with an `UPDATE … WHERE id = $1` and no `status = 'draft'` predicate, relying on the earlier `FOR UPDATE` read for the `draft` guard, while `cancel` repeats it in the `UPDATE` itself (`src/sales/repository.rs:481`, `src/purchases/repository.rs:608`). A caller that bypassed the read would surface the closed-document trigger's exception as `500` instead of `409`. Tracked in [#255](https://github.com/ematiasm/organox/issues/255).
4. **[auth.md](auth.md), line 115** summarises the roles as "`owner` (everything) and `manager` (everything except managing users)", which omits that store settings are owner-only too: `can_manage_settings` is also `matches!(self, Role::Owner)` (`src/auth/model.rs:70-72`). [ADR 0008](adr/0008-two-roles-with-boolean-capabilities.md) states it correctly, so the two documents disagree. The sentence was left alone because that pass froze the existing bodies.

## Keeping this current

Every hand-written document declares the code it describes (`sources`), the commit it was last checked against (`verified`) and its `status`. That makes drift a fact rather than a memory. The checker belongs to the `architecture-docs` agent skill, outside this repository: `<skill>` below is that skill's install directory, and this repository has no such script — its `scripts/` holds only `backup.sh`, `restore-check.sh`, `install-timer.sh`, `dev.sh`, `e2e.sh` and the shared `_backup-env.sh` helper.

```bash
node <skill>/scripts/docs-check.mjs          # stale documents, broken links, bad Mermaid, missing front matter
node <skill>/scripts/docs-check.mjs --json   # the same, machine-readable
```

When a source changes, the check reports the document as stale — re-read the changed code, update the document, and move `verified` to the new commit. The `verified` stamps here point at commits on the documentation branch; a squash merge rewrites them, because those SHAs leave `main`'s history, so the stamps must be re-pointed at the merge commit — until then `docs-check` reports every stamped document as unverified. The generated files [api/README.md](api/README.md) points at — `openapi.json` and `frontend/src/lib/api/schema.d.ts` — are the exception: they are produced by `make fe-schema` and must never be edited by hand. The page itself is written like the rest.
