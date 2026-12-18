---
title: Containers (C4 level 2)
owner: TBD
sources:
  - README.md
  - Dockerfile
  - compose.yaml
  - compose.prod.yaml
  - src/routes.rs
  - src/main.rs
  - src/bin/migrate.rs
  - src/auth/cleanup.rs
  - src/ledger/mod.rs
  - scripts/backup.sh
  - scripts/install-timer.sh
verified: f53bfa9
status: current
---

# Containers (C4 level 2)

## What runs

Production is two long-lived containers plus one one-shot container, all built
from the single image `organox:local` for the app side
(`compose.prod.yaml:40-98`). There is no separate API container and no separate
web container: the Rust binary serves `/api/v1`, `/healthz`, `/readyz`, and the
static SPA from one origin (`src/routes.rs:56-100`, `Dockerfile:75`).

The image is built in three stages (`Dockerfile:7-81`):

1. `frontend` (`node:26-alpine`): `npm ci` then `npm run build`, producing
   `frontend/build` (`Dockerfile:7-18`).
2. `backend` (`rust:1.98-bookworm`, pinned by digest): builds `organox`,
   `create-user` and `migrate` with `--locked` and `SQLX_OFFLINE=true`
   (`Dockerfile:20-51`).
3. `runtime` (`debian:bookworm-slim`): copies the three binaries and
   `frontend/build`, runs unprivileged as uid 10001, listens on `:3000`
   (`Dockerfile:53-81`).

## Container diagram

```mermaid
flowchart TB
    subgraph host["Deployment host"]
        subgraph compose["Compose project organox-prod (compose.prod.yaml:8)"]
            db[("db: postgres:19-alpine, volume db_data, no published port")]
            migrate["migrate: one-shot, sqlx migrator, restart no"]
            app["app: organox binary, serves API and SPA, uid 10001"]
            spa["frontend/build inside the app image (static files)"]
            cleanup["cleanup task: tokio task inside app, every 3600 s"]
            app -->|"reads files from disk, no network"| spa
            app -->|"in-process task, no port"| cleanup
        end
        backup["backup.sh + systemd user timer on the host"]
        backups["$HOME/organox-backups (dump files)"]
    end

    lan["LAN / tailnet client browser"]
    lan -->|"HTTP to the published host port, default 3003, forwarded to :3000"| app
    app -->|"SQL over TCP :5432"| db
    migrate -->|"SQL over TCP :5432, applies migrations then exits"| db
    backup -->|"pg_dump -Fc over the container unix socket"| db
    backup -->|"writes organox-YYYY-MM-DD.dump"| backups
```

`migrate` is a real container, not a step inside the app: `compose.prod.yaml`
gives it its own entrypoint `["migrate"]`, `restart: "no"`, and it shares the
app's environment block (`compose.prod.yaml:65-76`, `src/bin/migrate.rs:1-15`).

## Containers

| Container | Technology | Runs where | Responsibility |
|---|---|---|---|
| `db` | `postgres:19-alpine`, volume `db_data` mounted at `/var/lib/postgresql` | Compose project `organox-prod`, no published port (`compose.prod.yaml:41-63`) | Holds the whole business schema; reachable only from the compose network (`compose.prod.yaml:62-63`) |
| `migrate` | The `migrate` binary from the same image; SQLx migrator with migrations embedded at compile time | One-shot, after `db` is healthy (`compose.prod.yaml:65-76`) | Applies every pending migration, then exits (`src/bin/migrate.rs:43-44`) |
| `app` | The `organox` Rust binary (Axum + tower-http), unprivileged uid 10001 | Compose project `organox-prod`, publishes `${APP_PORT:-3003}:3000` (`compose.prod.yaml:78-98`) | Serves `/api/v1/*` (including settings, business profile and ledger routes), `/healthz`, `/readyz` and the SPA fallback; owns sessions and rate limits (`src/routes.rs:56-100`, `src/routes.rs:207-224`, `src/ledger/mod.rs:1-7`) |
| SPA build | Static assets from the `frontend` build stage | Inside the `app` image at `frontend/build` (`Dockerfile:75`) | The SvelteKit SPA, served by the `app` process; any unmatched non-`/api` path returns `index.html` (`src/routes.rs:175-193`) |
| Cleanup task | A `tokio` task, not a container | Inside the `app` process (`src/main.rs:91-97`) | Purges expired `sessions` and stale `login_attempts` once an hour, and once at startup (`src/auth/cleanup.rs:17`, `src/auth/cleanup.rs:78-107`) |
| Backup job | `scripts/backup.sh` driven by a systemd **user** timer (`scripts/install-timer.sh:18-31`) | On the host, outside compose (`docs/backup.md:23-24`) | Dumps, verifies and rotates the database to `$HOME/organox-backups` (`scripts/backup.sh:1-13`) |

## Edges, with protocol and port

| From | To | Protocol / port | Source |
|---|---|---|---|
| Browser | `app` | HTTP to the published host port `${APP_PORT:-3003}`, forwarded to container `:3000` | `compose.prod.yaml:84-86`, `Dockerfile:78-79` |
| `app` | `db` | PostgreSQL wire protocol over TCP `:5432` (`DATABASE_URL` host `db`) | `compose.prod.yaml:20` |
| `migrate` | `db` | PostgreSQL wire protocol over TCP `:5432`, one connection | `compose.prod.yaml:20`, `src/bin/migrate.rs:38-44` |
| `app` | SPA files | Local filesystem read of `frontend/build` | `src/routes.rs:161-163`, `Dockerfile:75` |
| `app` healthcheck | Itself | `curl -fsS http://127.0.0.1:3000/readyz` | `compose.prod.yaml:93-98` |
| `db` healthcheck | Itself | `pg_isready -U organox -d organox` | `compose.prod.yaml:57-61` |
| `backup.sh` | `db` | `docker compose exec -T db pg_dump -Fc`, inside the container over its unix socket | `scripts/backup.sh:73-75` |
| `backup.sh` | Host directory | POSIX file write, mode `0600` | `scripts/backup.sh:85-86` |

## What is not a container

- The TLS terminator: assumed in front, never part of this repository
  (`compose.prod.yaml:23-27`).
- The reverse proxy / load balancer: none is configured anywhere; the app is
  reached on its published port directly.
- `create-user`: shipped in the image for out-of-band password recovery and run
  by hand inside the `app` container, never as a service
  (`Dockerfile:67-69`, `README.md:116-121`).

## Open questions

- **Is a reverse proxy ever required?** Today the app binds `0.0.0.0:3000` and
  the host firewall decides who may reach it (`compose.prod.yaml:84-86`,
  `Dockerfile:78-79`). No decision is recorded about adding one.
  TBD (owner: operations).
- **Are `db` and `app` meant to be split onto different hosts?** The compose
  file assumes one host and a shared network. TBD (owner: operations).
- **Is the 10 MB × 5 log rotation per container the intended log retention?**
  It is what `compose.prod.yaml:10-14` configures, and nothing states a policy.
  TBD (owner: operations).
