---
title: 0007 — Migrations run out of band, never on server start
owner: TBD
sources:
  - README.md
  - src/bin/migrate.rs
  - Dockerfile
  - compose.prod.yaml
  - Makefile
  - scripts/dev.sh
verified: b60b781
status: current
---

# 0007. Migrations run out of band, never on server start

- **Status:** accepted
- **Date:** 2026-11-05
- **Deciders:** TBD
- **Affects:** api, db, deployment

## Context

`README.md:94` states the invariant: "`organox` never migrates on boot; `migrate` runs explicitly as a one-shot step (`scripts/dev.sh` locally, the `migrate` service in `compose.prod.yaml`)." The rationale is in the binary itself: "The server deliberately does not migrate on startup. A restarting process that migrates races itself, and a fresh instance would apply migrations concurrently with the old one. One guarded step, then the server." (`src/bin/migrate.rs:13-15`).

Migrations are embedded at compile time, "so the runtime image never needs the `migrations/` directory" (`src/bin/migrate.rs:10-11`, `sqlx::migrate!("./migrations")` at `src/bin/migrate.rs:43`), and the image ships the binary as a separate entrypoint (`Dockerfile:70-71`).

## Decision

Schema changes are applied by a dedicated process the deploy runs once, before the server: `migrate` locally (`Makefile:35-36`, `scripts/dev.sh:28-29`) and a one-shot compose service in production (`compose.prod.yaml:65-71`). The server binary never touches the schema.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Migrate on server startup | "A restarting process that migrates races itself, and a fresh instance would apply migrations concurrently with the old one" | `src/bin/migrate.rs:13-15` |

## Consequences

- Good: starting or restarting the server is never a schema change, so a crash loop cannot replay migrations.
- Good: the migration run is unambiguous — one connection, because "one connection is all a migration run needs, and it makes the lock that sqlx holds during the run unambiguous" (`src/bin/migrate.rs:36-41`).
- Bad: every deploy path needs two steps that can fail separately. The compose service is `restart: "no"` (`compose.prod.yaml:65-71`) and the app waits on `service_completed_successfully` (`compose.prod.yaml:90-91`), so a failed migration leaves the app down rather than half-migrated.
- Bad: `migrate` is a hard runtime dependency of the image and needs its own `DATABASE_URL` (`src/bin/migrate.rs:33-34`), which is why the deploy must ship it alongside `organox` (`Dockerfile:66-71`).
