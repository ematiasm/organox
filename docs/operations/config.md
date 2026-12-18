---
title: Configuration reference
owner: TBD
sources:
  - README.md
  - src/config.rs
  - src/db.rs
  - src/telemetry.rs
  - src/routes.rs
  - src/auth/extract.rs
  - src/auth/handlers.rs
  - src/auth/model.rs
  - src/auth/service.rs
  - src/auth/cleanup.rs
  - src/bin/migrate.rs
  - src/business_profile/service.rs
  - compose.prod.yaml
  - compose.yaml
  - Dockerfile
  - Makefile
  - scripts/dev.sh
  - scripts/e2e.sh
  - scripts/backup.sh
  - scripts/restore-check.sh
  - scripts/install-timer.sh
  - scripts/_backup-env.sh
  - .github/workflows/ci.yml
  - .github/workflows/e2e.yml
  - rust-toolchain.toml
  - tests/deploy.rs
  - tests/security.rs
verified: f53bfa9
status: current
---

# Configuration reference

Every environment variable this repository reads, with the value the code uses
when it is unset. **Nothing here is a recommendation**: the `Default` column is
what `src/config.rs` or the script falls back to, quoted from the source.

Two rules the loader enforces (`src/config.rs:1-5`): a missing or invalid value
stops the process instead of falling back silently, and no secret is defaulted.
`DATABASE_URL` and `POSTGRES_PASSWORD` have no default at all — the process or
`docker compose` refuses to start (`src/config.rs:71`, `:143-148`;
`compose.prod.yaml:20`, `:47`).

## How the value reaches the process

| Path | Mechanism | Source |
|---|---|---|
| Local development | `make dev` → `scripts/dev.sh` sources `.env` with `set -a` before starting the backend | `scripts/dev.sh:21-24` |
| Any `make` target | `-include .env` plus a bare `export`, so every variable in `.env` is in every recipe's environment | `Makefile:1-11` |
| Production | `docker compose --env-file .env.prod` interpolates `compose.prod.yaml`, which passes `x-app-env` to both `migrate` and `app` | `compose.prod.yaml:5-7`, `:16-38`, `:71`, `:82` |
| E2E suite | `scripts/e2e.sh` exports its own values, and sources `.env` only when `DATABASE_URL` is not already set | `scripts/e2e.sh:50-56`, `:141-152` |
| Build and CI | `SQLX_OFFLINE=true` at compile time, in the image and in both workflows | `Dockerfile:32-35`, `.github/workflows/ci.yml:25-34`, `.github/workflows/e2e.yml:41-49` |

## Application variables

Read once at startup by `Config::from_env` (`src/config.rs:70-137`). A value
that fails to parse aborts startup with a message naming the key.

| Variable | Default | Where read | Effect | Who changes it |
|---|---|---|---|---|
| `DATABASE_URL` | **none — required**; startup fails with "missing environment variable DATABASE_URL. Copy .env.example to .env" | `src/config.rs:71`, `:143-148`; parsed in `src/db.rs:17-25`; also read by the migration binary (`src/bin/migrate.rs:33`) | The Postgres connection string. Production builds it in compose from `POSTGRES_PASSWORD` (`compose.prod.yaml:20`) | Deployer (prod), developer (`.env`) |
| `APP_DB_MAX_CONNECTIONS` | `5` (`src/db.rs:11`) | `src/config.rs:72-75` | Postgres pool size; must be ≥ 1 or startup fails (`src/config.rs:97-101`) | Deployer |
| `APP_BIND_ADDR` | `0.0.0.0:3000` | `src/config.rs:76`; overridden to the same value in the image (`Dockerfile:78`) | Listen address. The container always listens on 3000 and compose maps `${APP_PORT}` to it | Deployer |
| `APP_LOG_FORMAT` | `pretty`; `compose.prod.yaml` sets `json` (`compose.prod.yaml:21`) | `src/config.rs:77-85`; consumed in `src/telemetry.rs:14-17` | `json` or `pretty`; any other value aborts startup (`src/config.rs:82`) | Deployer |
| `APP_RUST_LOG` | `organox=debug,tower_http=debug,sqlx=warn`; `compose.prod.yaml` sets `organox=info,tower_http=info,sqlx=warn` (`compose.prod.yaml:22`) | `src/config.rs:86-87`; consumed in `src/telemetry.rs:8` | `tracing` `EnvFilter` directive. An unparsable filter falls back to `info` instead of aborting (`src/telemetry.rs:8`) | Deployer / developer |
| `APP_FRONTEND_DIR` | `frontend/build` (`src/config.rs:14`) | `src/config.rs:88-90` | Directory of the built SPA served by the fallback (`src/routes.rs:161-162`) | Deployer |
| `APP_COOKIE_SECURE` | `true` in the loader (`src/config.rs:91`); `compose.prod.yaml` sets `false` (`compose.prod.yaml:27`) | `src/config.rs:91`; used in `src/auth/extract.rs:31`, `:48` and `src/routes.rs:123-128` | Feature flag: adds `Secure` to the `session` cookie and emits `Strict-Transport-Security`. `true` over plain `http://` makes the browser drop the cookie, so every request after login returns `401` (`compose.prod.yaml:23-27`, `docs/auth.md:95-98`) | Deployer — **safe production value depends on transport**: `true` behind TLS, `false` only over a LAN/tailnet that is already encrypted |
| `APP_ENABLE_DOCS` | `false` (`src/config.rs:92`); `compose.prod.yaml` keeps `false` (`compose.prod.yaml:30`). `README.md:71` records that the development template turns it on | `src/config.rs:92`; used in `src/routes.rs:199-205` | Feature flag: mounts Swagger UI at `/api/v1/docs` and the spec at `/api/v1/openapi.json`. Absent by default, asserted in `tests/security.rs:43-69` | Deployer — **safe production value: `false`** (`compose.prod.yaml:28-30`) |
| `APP_LOGIN_MAX_FAILURES` | `5` | `src/config.rs:93`; becomes `AccountPolicy::max_failures` (`src/config.rs:52-56`) | Failed attempts per account inside the 15-minute window before the account locks; must be ≥ 1 (`src/config.rs:103-106`) | Deployer |
| `APP_LOGIN_BLOCK_MINUTES` | `5` | `src/config.rs:94`; converted to seconds (`src/config.rs:49-55`) | Lock duration after the threshold; must be ≥ 1 (`src/config.rs:107-111`) and small enough that `× 60` does not overflow (`src/config.rs:112-116`) | Deployer |
| `APP_LOGIN_IP_MAX_PER_MINUTE` | `30` | `src/config.rs:95`; becomes `IpPolicy` with a 60 s window and burst 10 (`src/config.rs:59-65`) | Requests per minute per client IP on `/setup`, `/auth/login`, `/auth/password` only (`src/auth/handlers.rs:32-43`); must be ≥ 1 (`src/config.rs:117-121`) | Deployer |

Boolean variables accept `true`/`1`/`yes` and `false`/`0`/`no`, case-insensitive;
anything else aborts startup (`src/config.rs:151-162`). Empty or whitespace-only
values count as unset (`src/config.rs:139-141`), so `APP_ENABLE_DOCS=` behaves
like the default.

## Development variables

Read by `make dev-user` only; documented with the same defaults in
`docs/auth.md:227-232`.

| Variable | Default | Where read | Effect | Who changes it |
|---|---|---|---|---|
| `DEV_PASSWORD` | **none — required**; the target exits with an error naming `.env` | `Makefile:58` | The dev account's password, 12+ chars. The value is expanded by the shell, not by make, so it never appears in `ps` (`Makefile:46-63`) | Developer |
| `DEV_USERNAME` | `owner` | `Makefile:60` | Dev login handle | Developer |
| `DEV_DISPLAY_NAME` | `Store Owner` | `Makefile:61` | Public label | Developer |
| `DEV_ROLE` | `owner` | `Makefile:62` | Applied on creation only; a reset keeps the existing role (`docs/auth.md:232`) | Developer |

## Build, CI, and test variables

| Variable | Default | Where read | Effect | Who changes it |
|---|---|---|---|---|
| `SQLX_OFFLINE` | unset locally; `true` in CI, in the image, and inside `scripts/e2e.sh` | `Makefile:23-24`, `Dockerfile:35`, `.github/workflows/ci.yml:34`, `.github/workflows/e2e.yml:49`, `scripts/e2e.sh:143` | Compiles `sqlx::query!` against the committed `.sqlx/` cache instead of a live database. Also why clippy fails when a query changed without `make prepare` (`Makefile:65-74`) | CI / developer |
| `CARGO_TERM_COLOR`, `RUST_BACKTRACE` | set by the workflow, not by the code | `.github/workflows/ci.yml:26-27`, `.github/workflows/e2e.yml:42-43` | Compiler output and panic backtraces | CI |
| `CARGO_PROFILE_DEV_DEBUG` | set by the workflow to `line-tables-only`, not by the code | `.github/workflows/ci.yml:30`, `.github/workflows/e2e.yml:46` | Keeps `file:line` in `RUST_BACKTRACE=1` backtraces while shrinking debuginfo and link time for dev/test builds | CI |
| `ORGANOX_DEPLOY_TESTS` | unset; `skip` disables the rendered compose assertions | `tests/deploy.rs:33-46` | Without Docker the deploy tests fail rather than skipping silently; `skip` is the deliberate opt-out and prints a message | Developer / CI |
| `PROBE` | none — runs the whole suite | `Makefile:29-30` (`make e2e PROBE=drawer`) | Names one Playwright spec or legacy probe to run (`README.md:52-54`) | Developer |
| `PROBE_INPUT` | none | `scripts/e2e.sh:19` | Same target, for calling `scripts/e2e.sh` directly instead of through `make` | Developer |
| `E2E_PORT` | `3001` | `scripts/e2e.sh:141`, `:145` | Port the E2E server binds, chosen so it can run beside `make dev` on 3000 | Developer / CI |
| `E2E_BASE` | `http://localhost:${E2E_PORT}` | `scripts/e2e.sh:147` | Base URL the browser specs and probes target | Developer |
| `E2E_USERNAME` | `owner` | `scripts/e2e.sh:148`, `:168-169` | Seeded ephemeral account | Developer |
| `E2E_DISPLAY_NAME` | `Store Owner` | `scripts/e2e.sh:149`, `:169` | Seeded public label | Developer |
| `E2E_PASSWORD` | `probe-owner-password` | `scripts/e2e.sh:150`, `:168` | Seeded password for a throwaway database | Developer |
| `E2E_SKIP_FRONTEND_BUILD` | `0` (builds unless `1`) | `scripts/e2e.sh:152` | Skips `npm run build` when the SPA is already built | Developer |
| `E2E_PGUSER` | `organox` | `scripts/e2e.sh:81` | Role used for the `psql` inside the dev container when no host `psql` exists | Developer |
| `GITHUB_ACTIONS` | unset | `scripts/e2e.sh:29`, `:37`, `:43`, `:71` | Switches log grouping to Actions annotations and skips starting the dev compose stack | CI |

## Production and compose variables

| Variable | Default | Where read | Effect | Who changes it |
|---|---|---|---|---|
| `POSTGRES_PASSWORD` | **none — required**; compose refuses to render without it | `compose.prod.yaml:20`, `:47` | Single source of the database password. It is interpolated into `DATABASE_URL`, so it must be URL-safe: letters, digits, `-`, `_` (`compose.prod.yaml:17-19`) | Deployer, once, in `.env.prod` |
| `APP_PORT` | `3003` | `compose.prod.yaml:86` | Host port published to container port 3000. Dev (`:3000`) and prod (`:3003`) coexist by default (`README.md:103`) | Deployer |

`POSTGRES_USER`, `POSTGRES_DB` are not configurable: both are the literal
`organox` in `compose.prod.yaml:46`, `:48` and `compose.yaml:8`, `:10`, and
`scripts/backup.sh` defaults `BACKUP_DB_USER`/`BACKUP_DB_NAME` to match.

## Backup script variables

Read from the process environment first, then from the `BACKUP_*` keys of the
compose env file, with process environment winning (`scripts/_backup-env.sh:6-9`,
`:31-34`). Only those six keys are read; nothing else in the file is evaluated
and no `source`/`eval` is used (`scripts/_backup-env.sh:6-9`).

| Variable | Default | Where read | Effect | Who changes it |
|---|---|---|---|---|
| `BACKUP_DIR` | `$HOME/organox-backups` | `scripts/backup.sh:28`, `scripts/restore-check.sh:21`, `scripts/install-timer.sh:20` | Destination of the dumps. `$HOME`/`${HOME}` in an env-file value is expanded (`scripts/_backup-env.sh:45-48`) | Deployer |
| `BACKUP_DAILY_KEEP` | `14` | `scripts/backup.sh:29`; validated numeric and ≥ 1 (`scripts/backup.sh:47-50`) | Daily dumps retained; `organox-YYYY-MM-DD.dump` | Deployer |
| `BACKUP_MONTHLY_KEEP` | `12` | `scripts/backup.sh:30` | Monthly snapshots retained; `organox-YYYY-MM.dump`. `0` disables promotion (`scripts/backup.sh:107-111`) | Deployer |
| `BACKUP_ON_CALENDAR` | `*-*-* 03:00:00` | `scripts/install-timer.sh:21`, written into the timer unit (`:59`) | systemd `OnCalendar` of the backup timer | Deployer |
| `BACKUP_DB_USER` | `organox` | `scripts/backup.sh:31`, `scripts/restore-check.sh:22` | Role `pg_dump`/`pg_restore`/`psql` run as inside the container | Deployer |
| `BACKUP_DB_NAME` | `organox` | `scripts/backup.sh:32`, `scripts/restore-check.sh:23` | Database dumped and compared against | Deployer |
| `COMPOSE_FILE` | `<repo>/compose.prod.yaml` | `scripts/backup.sh:18`, `scripts/restore-check.sh:15`, `scripts/install-timer.sh:12` | Which compose file is used to reach the `db` service. The installer bakes the resolved path into the unit (`scripts/install-timer.sh:42`) | Deployer |
| `COMPOSE_ENV_FILE` | `<repo>/.env.prod` | `scripts/backup.sh:23`, `scripts/restore-check.sh:16`, `scripts/install-timer.sh:13` | Where compose reads `POSTGRES_PASSWORD` and the scripts read `BACKUP_*`. Passed explicitly because systemd starts the unit with an almost empty environment (`scripts/backup.sh:19-22`) | Deployer |
| `XDG_CONFIG_HOME` | `$HOME/.config` | `scripts/install-timer.sh:18` | Where the user unit and timer are written | Deployer |

The authoritative prose for the backup knobs — what they mean operationally and
how to change the destination safely — is `docs/backup.md:259-271`. This table
only records where each one is read.

## Fixed by code, not configurable

| Value | Value | Source |
|---|---|---|
| Session lifetime, sliding | 7 days | `src/auth/model.rs:157` |
| Session absolute cap | 30 days | `src/auth/model.rs:162` |
| Session refresh interval | 1 hour | `src/auth/model.rs:167` |
| Lockout counting window | 15 minutes | `src/config.rs:54` |
| Per-IP window / burst | 60 s / 10 | `src/config.rs:62-63` |
| Request timeout | 30 s, answered `504` | `src/routes.rs:28` |
| Global body limit | 1 MiB | `src/routes.rs:31` |
| Auth route body limit | 16 KiB | `src/routes.rs:35` |
| Pool acquire timeout | 5 s | `src/db.rs:15` |
| Cleanup interval | 1 hour | `src/auth/cleanup.rs:17` |
| Minimum `login_attempts` retention | 24 hours | `src/auth/cleanup.rs:20` |
| Concurrent Argon2 tasks | 4 | `src/auth/service.rs:21` |
| Business profile lock wait | 5 s | `src/business_profile/service.rs:33` |
| Business logo max size | 512 KiB | `src/business_profile/service.rs:40` |
| Rust toolchain | `1.98.1` | `rust-toolchain.toml` |
| Database image | `postgres:19-alpine` | `compose.prod.yaml:42`, `compose.yaml:4` |

## Open questions

- Which values belong in a committed deploy template versus an operator's
  private env file is not decided beyond `.env`/`.env.prod` being gitignored
  (`README.md:103`). `TBD (owner: …)`
- No mechanism validates a deployment's env file before `up -d` beyond
  `compose.prod.yaml`'s own `${VAR:?}` guards and the startup checks in
  `src/config.rs`. Whether a preflight script is wanted is `TBD (owner: …)`.
