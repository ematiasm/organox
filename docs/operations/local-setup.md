---
title: Local setup
owner: TBD
sources:
  - README.md
  - Makefile
  - scripts/dev.sh
  - scripts/e2e.sh
  - compose.yaml
  - rust-toolchain.toml
  - Dockerfile
  - src/routes.rs
  - src/config.rs
  - src/db.rs
  - src/auth/extract.rs
  - src/auth/handlers.rs
  - frontend/vite.config.ts
  - tests/deploy.rs
  - .github/workflows/ci.yml
  - migrations/0001_init.sql
  - migrations/0002_add_product_group_share_price.up.sql
verified: f53bfa9
status: current
---

# Local setup

From a fresh clone to a logged-in development instance. The commands are the
ones in `README.md:9-27` and the `Makefile`; nothing here is an alternative
path.

The repository states no timing claim for these steps, and this document does
not invent one. The first `cargo build` (`scripts/dev.sh:33`) is the slowest
part; everything after it is interactive.

## Prerequisites

| Requirement | Version in the repository | Source |
|---|---|---|
| Rust | `1.98.1`, pinned — `rust-toolchain.toml` makes `rustup` resolve it, so nothing is hardcoded in CI | `rust-toolchain.toml`, `.github/workflows/ci.yml:69-72` |
| Node.js + npm | `node:26-alpine` in the image; CI uses `actions/setup-node` | `Dockerfile:8`, `README.md:11` |
| Docker + Docker Compose | Required, not optional: the deploy tests fail rather than skip when it is missing | `scripts/dev.sh:26`, `tests/deploy.rs:29-46` |
| `sqlx-cli` | Only to add migrations or regenerate `.sqlx/` | `README.md:11`, `Makefile:65-74` |
| `psql` on the host | Not required: `scripts/e2e.sh:75-85` falls back to `psql` inside the container | `scripts/e2e.sh:75-85` |

## Steps

```bash
cp .env.example .env          # 1
npm --prefix frontend install # 2, first time only
make dev                      # 3
```

1. **`cp .env.example .env`** (`README.md:14`). `.env` is gitignored
   (`README.md:103`). It must exist before `make dev`: `scripts/dev.sh:18`
   exits with `missing .env — run: cp .env.example .env` otherwise. It must
   supply `DATABASE_URL`, because the server refuses to start without it
   (`src/config.rs:71`, `:143-148`). The development default the E2E script
   uses is `postgres://organox:organox_dev_password@localhost:5432/organox`
   (`scripts/e2e.sh:58`), and those are exactly the credentials `compose.yaml`
   creates (`compose.yaml:8-10`).
2. **`npm --prefix frontend install`** (`README.md:15`). `scripts/dev.sh:19`
   refuses to start without `frontend/node_modules`.
3. **`make dev`** (`Makefile:18-19`) runs `scripts/dev.sh`, which:
   - sources `.env` with `set -a`, so every variable in it reaches the backend
     (`scripts/dev.sh:21-24`);
   - starts Postgres and waits for its healthcheck
     (`scripts/dev.sh:26`, `compose.yaml:25-29`);
   - builds and runs the one-shot `migrate` binary — the server itself never
     migrates (`scripts/dev.sh:33-34`, `README.md:96`);
   - starts the backend on `:3000` and Vite on `:5173`, and kills both on
     Ctrl-C (`scripts/dev.sh:51-57`, `:37-47`).

Open **http://localhost:5173** (`README.md:19`).

```mermaid
flowchart LR
    browser["Browser :5173"]
    vite["Vite dev server :5173"]
    api["organox :3000"]
    pg[("Postgres :5432, compose.yaml")]

    browser -->|"page + HMR"| vite
    browser -->|"/api proxy"| vite
    vite -->|"same-origin proxy"| api
    api --> pg
```

> Inferred: the proxy is what keeps the browser on one origin, which is why
> the `SameSite=Strict` cookie works without CORS in development
> (`frontend/vite.config.ts:27-38`, `README.md:19`).

## The first owner account

On an empty database the app redirects to `/setup`, which calls
`GET /api/v1/setup/status` and `POST /api/v1/setup` to create the initial
`owner` and start its session in one step (`README.md:19`, `docs/auth.md:156-168`).

`/setup` closes permanently once any user exists: a second attempt returns
`409 Conflict` "initial setup has already been completed"
(`src/auth/handlers.rs:679-681`).

There is deliberately no account seeded at startup, and no password in the
environment: the table in `docs/auth.md:184-192` explains why.

## A repeatable account

Set `DEV_PASSWORD` (12+ characters) in `.env`, then:

```bash
make dev-user
```

It creates the account on the first run and resets its password and revokes its
sessions on later runs (`docs/auth.md:217-232`, `Makefile:57-63`). Defaults:
`DEV_USERNAME=owner`, `DEV_DISPLAY_NAME="Store Owner"`, `DEV_ROLE=owner`
(`Makefile:60-62`); `DEV_ROLE` is applied on creation only. Avoid `#` and `$` in
the password: `.env` is parsed as make syntax first (`docs/auth.md:229`).

A reset does **not** clear a failed-login lockout, so a rejected login right
after `make dev-user` is the lock at work, not a failed reset
(`Makefile:54-56`, `docs/auth.md:234-237`).

## Resetting the database

```bash
make db-reset
```

It asks for the literal word `yes`, runs `docker compose down -v`, brings the
stack back up, and re-applies migrations (`Makefile:40-44`). The development
data is disposable (`docs/backup.md:190-191`; the same `down -v` is a disaster
in production, which is what backups exist for).

## Daily commands

| Command | What it does | Source |
|---|---|---|
| `make check` | The pre-commit gate that matches CI: `cargo fmt --all --check`, offline clippy with `-D warnings`, `cargo test`, frontend unit tests, `svelte-check`, `vite build` | `Makefile:21-27` |
| `make migrate` | Applies pending migrations to `DATABASE_URL` | `Makefile:37-38` |
| `make fmt` | `cargo fmt --all` | `Makefile:32-33` |
| `make prepare` | Migrates the dev database with `cargo sqlx migrate run`, then regenerates the committed `.sqlx/` cache with `--all-targets`, which CI needs | `Makefile:65-74` |
| `make fe-schema` | Regenerates `openapi.json` and the frontend types | `Makefile:76-78` |
| `make e2e` | Full browser suite in an ephemeral database on `:3001` | `Makefile:29-30`, `scripts/e2e.sh:1-15`, `README.md:45-57` |
| `make help` | Lists every target | `Makefile:15-16` |

`make check` requires Postgres to be running, because the Rust suite uses
`#[sqlx::test]` against a real database (`README.md:47`).

## Verifying it is up

```bash
curl -i http://localhost:3000/healthz   # 204 No Content
curl -i http://localhost:3000/readyz    # 204 No Content
```

`/healthz` returns `204` without touching any dependency; `/readyz` returns
`204` only if `SELECT 1` succeeds against Postgres, otherwise problem+json `503`
(`src/routes.rs:227-240`, `src/db.rs:27-34`). Neither route needs a session.

Note that `:3000` serves the SPA from the build directory, not live sources
(`src/routes.rs:161-162`, `src/config.rs:14`). To check the single-server
production shape locally: `npm --prefix frontend run build && cargo run` and open
`http://localhost:3000` (`README.md:23-27`).

## Troubleshooting

### The port pair

Two ports, two jobs (`README.md:19`):

| Port | Serves | Started by |
|---|---|---|
| `5173` | Vite dev server with HMR; proxies `/api` to `:3000` | `scripts/dev.sh:54` |
| `3000` | The Axum backend: the API, `/healthz`, `/readyz`, and the SPA build from `frontend/build` | `scripts/dev.sh:51`, `src/config.rs:76` |
| `5432` | Postgres, published by the development compose file | `compose.yaml:11-12` |

Browse `:5173` in development. If you browse `:3000` you get the last
`npm run build` output, not your live frontend.

### Login works, then every request returns 401

`APP_COOKIE_SECURE=true` over plain `http://`: the browser silently drops a
`Secure` cookie, so the login succeeds and the next request has no session.
Set `APP_COOKIE_SECURE=false` for a plain-HTTP development instance
(`src/config.rs:91`, cookie construction in `src/auth/extract.rs:24-42`,
`docs/auth.md:95-98`).

### The login does not stick at all / cross-origin errors

`SameSite=Strict` means the cookie is not sent on cross-site requests. Use the
Vite origin (`:5173`) so the proxy keeps everything same-origin, or serve the
built SPA from `:3000`. Running the frontend on a different host from the API
requires changing the cookie policy, which is a deployment decision and not a
local workaround (`docs/auth.md:91-102`).

### `error: missing .env` or `missing frontend/node_modules`

Both are deliberate guards with the fix in the message
(`scripts/dev.sh:18-19`).

### A build fails on a SQL macro while the database is down

Compiling does not need a database when `SQLX_OFFLINE=true`: the macros are
checked against the committed `.sqlx/` cache, which is what CI and the image do
(`Dockerfile:32-35`, `.github/workflows/ci.yml:31-34`). If a query changed and
the cache was not regenerated, clippy fails on purpose — run `make prepare`
with the database up (`Makefile:65-74`).

### A login keeps being rejected right after a reset

The account is locked by the failed-attempt limiter (`login_attempts`), and
`make dev-user` does **not** clear it: it resets the password and leaves the
lock alone (`Makefile:54-63`). Wait for `APP_LOGIN_BLOCK_MINUTES` (default 5,
`src/config.rs:94`) or clear the row. `make db-reset` does clear it — by wiping
the whole volume with `docker compose down -v` (`Makefile:40-44`) — which is
exactly why it is not the tool to reach for when only a lockout is in the way.

### `make migrate` stops at migration 0016

> **Stale (squashed migrations):** `0016_add_product_units.up.sql` no longer
> exists; migrations were consolidated into `migrations/0001_init.sql` (and
> `migrations/0002_add_product_group_share_price.up.sql`). The product-unit
> schema and quantity rules are part of the baseline now, so a fresh database
> cannot hit this preflight. The note below is kept for pre-squash databases.

Migration `0016` (product units) refuses to run over a database that already
holds fractional quantities or a fractional `min_stock`, and lists the
affected products. Fractional quantities are resolved with a follow-up
migration that seeds the needed units and assigns them per product;
a fractional `min_stock` is a plain `UPDATE` to a whole number. The
production deploy sees the same abort; see "When migration 0016 aborts" in
[`deploy-and-rollback.md`](deploy-and-rollback.md).

### Postgres is up but the backend exits immediately

Read the first lines of its output: the configuration loader refuses to start on
a missing or unparsable variable and names the one to fix
(`src/config.rs:1-5`, `:143-148`, `:169-172`).

## Open questions

- The repository pins the toolchain and the Postgres image but not a minimum
  Docker/Compose version; `tests/deploy.rs` only probes that `docker compose`
  runs. `TBD (owner: …)`
- Whether a contributor should need `psql` on the host is left implicit: only
  `scripts/e2e.sh:75-85` falls back to the container. `TBD (owner: …)`
