# organox — documentation

organox is single-tenant business management for one SMB: catalog and stock, point-of-sale sales, purchases and purchase orders, expenses, payroll, and the customer and supplier accounts that settle them. It is a Rust backend (Axum + SQLx + PostgreSQL) that serves a static SvelteKit SPA from the same origin (`README.md:1-5`).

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

The 18 feature documents are linked from the repository `README.md`; the code is organised by domain module under `src/` (`src/lib.rs:3-30`) with the routes merged under `/api/v1` (`src/routes.rs:196-227`). Moving them into per-feature folders would have split the same facts across a second home for no gain, so each feature keeps one document, and the material that would have been `data.md` / `states.md` / `flows.md` lives in exactly one place:

- **tables, columns, writers and money rules** → [data-model.md](data-model.md);
- **lifecycles** → a `## Lifecycle` section inside the feature document that owns the state: the `status` column (`text` with `CHECK (status IN ('draft', 'completed'))`) for sales and purchases, the four-state `purchase_orders.status` (`draft`, `confirmed`, `converted`, `cancelled`), the derived `ledger_expense_balances.status` (`pending`, `partial`, `paid`, `voided`) for expenses, the derived `ledger_payroll_settlement_balances.status` (`pending`, `partial`, `paid`, `voided`) for payroll settlements, and for auth the activity flag plus the session row — `users.is_active` is a `boolean` and a session is live while `expires_at > now()` (`docs/auth.md:331-338`);
- **flows** → the sequence the feature document already narrates, quoted against the service functions that perform it.

## Features

| Feature | What it does | Document |
|---|---|---|
| Authentication | Sessions, roles, setup, user management | [auth.md](auth.md) |
| Login rate limiting | Per-account and per-IP limits on the credential endpoints | [ratelimit.md](ratelimit.md) |
| Business profile | Store identity, contact, optional document footer, owner-only bank data, logo and the public letterhead projection | [business-profile.md](business-profile.md) |
| Catalog and stock | Products, units of measure, groups, categories, shared costs/prices, barcodes, supplier costs, the movement ledger | [catalog.md](catalog.md) |
| Stock adjustments | Auditable, reversible adjustments for damage, expiration, loss, and count corrections; movement ledger and `signed_quantity` | [stock-adjustments.md](stock-adjustments.md) |
| Sales | The server-side cart, drafts, completion, on-account sales | [sales.md](sales.md) |
| Payments | Payment methods, wallets, the unified double-entry sub-ledger and trial balance | [payments.md](payments.md) |
| Expenses | Expense categories, `EXP-XXXXXX` documents, accrual/partial/immediate payments, voiding, reversals, quick expense and consolidated outflows summary | [expenses.md](expenses.md) |
| Payroll | Owner-only employee payroll profiles 1:1 with users, `PAY-XXXXXX` settlements with base plus manual adjustments, salary advances, employee payments, voids, payment reversals and the consolidated outflows payroll block | [payroll.md](payroll.md) |
| Credit notes | Reversing a completed sale, and where the surplus goes | [credit-notes.md](credit-notes.md) |
| Customers | Counterparty records, deactivation, search | [customers.md](customers.md) |
| Customer accounts | Credit sales, receipts, allocations, receivables, aging | [customer-accounts.md](customer-accounts.md) |
| Purchases | Supplier documents, external reference, completion, linked conversion drafts | [purchases.md](purchases.md) |
| Purchase orders (Pedidos) | Generated draft orders from stock min/max, preferred/fallback supplier, confirmation, cancellation and 1:1 conversion to a purchase | [purchases.md](purchases.md#purchase-orders-pedidos-generated-drafts) |
| Purchase returns | Returning goods against a completed purchase | [purchase-returns.md](purchase-returns.md) |
| Suppliers | Counterparty records and terms | [suppliers.md](suppliers.md) |
| Supplier accounts | On-account purchases, payments, payables, aging | [supplier-accounts.md](supplier-accounts.md) |
| PDF documents | Embedded Typst on-demand A4/80 mm PDFs for all ten documents with public letterhead, localization, draft blocking and void/reversal watermarks | [pdf-documents.md](pdf-documents.md) |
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
| [0013](adr/0013-supplier-credit-limit-is-informational.md) | The supplier credit limit is informational, not a purchase ceiling |
| [0014](adr/0014-quantity-rules-follow-the-product-unit.md) | Quantity rules follow the product unit — whole quantities only for non-fractional units, no quantity rows for services, enforced by database triggers |
| [0015](adr/0015-unified-double-entry-sub-ledger.md) | Unified double-entry sub-ledger with full counterparty traceability |
| [0016](adr/0016-stock-adjustments-and-inventory-ledger-hardening.md) | Stock adjustments as auditable reversible documents; `signed_quantity` single source of truth; cost snapshots; sourceless manual movements retired |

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

These were found while writing the tree above and deliberately **not** fixed in that pass, because it only added front matter and Lifecycle sections. The one item recorded here is now resolved:

1. **[auth.md](auth.md), line 115 — resolved in `cb94520`.** The role summary there used to say "`owner` (everything) and `manager` (everything except managing users)", which omitted that store settings are owner-only too: `can_manage_settings` is also `matches!(self, Role::Owner)` (`src/auth/model.rs:70-72`). [ADR 0008](adr/0008-two-roles-with-boolean-capabilities.md) states that correctly, so the two documents disagreed. The Roles section now lists all four owner-only capabilities — users, store settings, the business profile and the global trial balance — matching ADR 0008 (`docs/auth.md:114-119`).

There are currently no unresolved prose defects tracked in this section.

## Keeping this current

Every hand-written document declares the code it describes (`sources`), the commit it was last checked against (`verified`) and its `status`. That makes drift a fact rather than a memory. The checker belongs to the `architecture-docs` agent skill, outside this repository: `<skill>` below is that skill's install directory, and this repository has no such script — its `scripts/` holds only `backup.sh`, `restore-check.sh`, `install-timer.sh`, `dev.sh`, `e2e.sh` and the shared `_backup-env.sh` helper.

```bash
node <skill>/scripts/docs-check.mjs          # stale documents, broken links, bad Mermaid, missing front matter
node <skill>/scripts/docs-check.mjs --json   # the same, machine-readable
```

When a source changes, the check reports the document as stale — re-read the changed code, update the document, and move `verified` to the new commit. The `verified` stamps here point at commits on the documentation branch; a squash merge rewrites them, because those SHAs leave `main`'s history, so the stamps must be re-pointed at the merge commit — until then `docs-check` reports every stamped document as unverified. The generated files [api/README.md](api/README.md) points at — `openapi.json` and `frontend/src/lib/api/schema.d.ts` — are the exception: they are produced by `make fe-schema` and must never be edited by hand. The page itself is written like the rest.
