---
title: System context (C4 level 1)
owner: TBD
sources:
  - README.md
  - compose.prod.yaml
  - migrations/0001_init.sql
  - src/auth/model.rs
  - src/routes.rs
  - src/ledger/mod.rs
  - src/payments/service.rs
  - scripts/backup.sh
verified: f53bfa9
status: current
---

# System context (C4 level 1)

## What organox is

organox is a single-tenant business management system for a small or medium
business: catalog and stock, POS sales, purchases, and customer and supplier
accounts and wallets (`README.md:3`). "Single-tenant" is literal — one
deployment serves one business, there is no `tenant_id` anywhere
(`docs/auth.md:19`).

It is one process serving both the JSON API and the static SPA from a single
origin, so there is no separate frontend server and no CORS configuration
(`README.md:5`, `src/routes.rs:56-100`).

Store-wide general settings (`app_settings`) and the owner-only business profile
(`business_profile`, including bank data and an optional logo) live in the same
database (`migrations/0001_init.sql:473-508`). All financial events post through
one unified double-entry sub-ledger (`src/ledger/mod.rs:1-7`).

## Actors

Human actors are the two roles in the `user_role` enum. The role is the only
authorization axis in the code: the four boolean capabilities
(`can_manage_users`, `can_manage_settings`, `can_manage_business_profile`,
`can_view_trial_balance`) all return true only for `owner`
(`src/auth/model.rs:46-48`, `src/auth/model.rs:65-84`).

| Actor | How it enters | Source |
|---|---|---|
| `owner` | Logs in with `username` + password; gets an `HttpOnly` session cookie; sole role for user management, store settings, business profile and trial balance | `src/auth/model.rs:46-48`, `src/auth/model.rs:65-84`, `src/auth/extract.rs:22-42` |
| `manager` | Same login, fewer privileges: cannot manage users, store settings, the business profile or the trial balance | `src/auth/model.rs:65-84` |
| Host operator | Shell access to the deployment host; runs `scripts/backup.sh` and `docker compose` | `scripts/backup.sh:1-13`, `docs/backup.md:23-24` |

Customers and suppliers are **not** logins. They are counterparties recorded as
rows (`customers`, `suppliers`) and projected onto documents by name; they never
authenticate, the system never contacts them, and each links 1:1 to a
`ledger_account_id` in the unified ledger
(`migrations/0001_init.sql:564-573`, `migrations/0001_init.sql:852-861`).

## External systems

| System | Relationship | Source |
|---|---|---|
| PostgreSQL 19 | The only stateful dependency; reached over the compose network at `db:5432` | `compose.prod.yaml:20`, `compose.prod.yaml:41-63` |
| Host-level backup target | A directory on the deployment host (`$HOME/organox-backups` by default); the app cannot read or write it | `scripts/backup.sh:28`, `docs/backup.md:23-24` |
| TLS terminator | Assumed to sit in front when `APP_COOKIE_SECURE=true`; not part of this repository | `compose.prod.yaml:23-27` |

> Inferred: the deployment is expected to run on a LAN or tailnet over plain
> HTTP by default, with TLS added in front rather than terminated by the app —
> `compose.prod.yaml:23-27` documents exactly that trade-off, and the app itself
> never reads a certificate.

## Context diagram

```mermaid
flowchart LR
    owner["owner (human actor, role owner)"]
    manager["manager (human actor, role manager)"]
    hostop["Host operator (human actor, shell on the host)"]

    subgraph boundary["organox — system in scope, one deployment one business"]
        app["organox server: Axum API /api/v1 plus /healthz and /readyz"]
        spa["Static SPA build (frontend/build, served by the same process)"]
        app -->|"reads files from disk, no network"| spa
    end

    tls["TLS terminator (assumed in front, not in this repository)"]
    db[("PostgreSQL 19 database organox")]
    backupjob["Host backup script (scripts/backup.sh + systemd user timer)"]
    backupdir["Host backup directory (dump files on the same machine)"]

    owner -->|"HTTPS through the terminator"| tls
    manager -->|"HTTPS through the terminator"| tls
    tls -->|"plain HTTP to the published host port, default 3003"| app
    app -->|"SQL over TCP :5432"| db
    hostop -->|"runs the script and the timer"| backupjob
    backupjob -->|"pg_dump -Fc over the container unix socket"| db
    backupjob -->|"writes organox-YYYY-MM-DD.dump"| backupdir
```

## Outside the boundary

Everything below is deliberately outside; the system has no code for any of it.

- **Customers and suppliers as users.** No portal, no self-service, no login.
- **The SPA's development server.** Vite on `:5173` exists only in development;
  it is not part of a deployment (`scripts/dev.sh:54`).
- **Payment processors, fiscal printers, e-invoicing, accounting exports,
  email and SMS.** No integration code exists in `src/`; financial events are
  recorded through manual wallet movements and the in-process unified
  double-entry sub-ledger (`src/ledger/mod.rs:1-7`, `src/payments/service.rs:190-198`).
- **Offsite storage.** The backup file never leaves the machine, and the
  repository says so plainly (`docs/backup.md:35-43`).
- **The TLS terminator, the host firewall, and the Docker daemon.** The app
  exposes a port and trusts whatever reaches it (`compose.prod.yaml:84-86`).
- **CI.** It formats, lints, tests and type-checks the code and checks the
  generated files; it never builds the image, and there is no container registry
  here (`.github/workflows/ci.yml:1-201`). The image is built on the host at
  release time (`deployment.md`).

## Open questions

- **Is there a second deployment or a second business per host?** The schema
  says no (`docs/auth.md:19`), but nothing records the intended ceiling.
  TBD (owner: product owner).
- **Who terminates TLS, and is HTTPS mandatory?** The repository only states
  the cookie consequence (`compose.prod.yaml:23-27`). TBD (owner: operations).
- **Where do backups go offsite, and who is accountable for that?** Offsite
  copy is explicitly unimplemented (`docs/backup.md:41-43`).
  TBD (owner: operations).
