---
title: "Runbook: database unavailable"
owner: TBD
sources:
  - src/routes.rs
  - src/db.rs
  - src/error.rs
  - src/main.rs
  - src/auth/cleanup.rs
  - src/auth/handlers.rs
  - src/auth/repository.rs
  - src/ratelimit/account.rs
  - src/config.rs
  - compose.prod.yaml
  - scripts/backup.sh
  - frontend/src/lib/api/errors.ts
  - scripts/install-timer.sh
verified: f53bfa9
status: current
---

# Runbook: database unavailable

The application process is running but cannot talk to Postgres. It is alive and
not ready.

## Symptom

| What you observe | What it means | Source |
|---|---|---|
| `GET /readyz` returns `503` with `application/problem+json` and detail "The database is not responding." | `SELECT 1` failed; the pool cannot reach Postgres | `src/routes.rs:233-240`, `src/db.rs:27-34`, `src/error.rs:134-137` |
| `GET /healthz` still returns `204` | The process itself is fine. Liveness and readiness are deliberately different signals | `src/routes.rs:227-231` |
| The `app` container shows `unhealthy` after 5 failed checks | The compose healthcheck curls `/readyz` every 10 s with 5 retries | `compose.prod.yaml:93-98` |
| A user sees "An unexpected error occurred." | A normal API request that hits the database maps its repository error to `Internal` (`500`), not to `503`; the frontend displays `detail` verbatim | `src/auth/handlers.rs:683` and the other module mappers; `frontend/src/lib/api/errors.ts:15-29` |
| Requests hang for ~30 s and then return `504` | The database is reachable but stalled; the request timeout fires before the pool gives up | `src/routes.rs:28`, `:79-82` |
| `failed to purge expired sessions` / `failed to purge stale login attempts` warnings once an hour | The background cleanup pass could not reach the database and reported `0` deleted | `src/auth/cleanup.rs:44-58`, `:17` |

Sessions survive: they live in Postgres (`src/auth/repository.rs:613-619`), so a
database outage logs nobody out by itself. Sessions *expire* during it, and the
hourly purge that would remove them simply fails until the database is back
(`src/auth/cleanup.rs:44-50`).

## Triage order

```mermaid
flowchart LR
    look["ps -a and /readyz 503"]
    isup{"is db running?"}
    start["up -d db, wait healthy"]
    ready{"pg_isready ok?"}
    logs["read db logs"]
    pool{"pool saturated?"}
    restart["restart app"]
    restore["data lost: restore from backup"]

    look --> isup
    isup -->|"no"| start
    isup -->|"yes"| ready
    start --> ready
    ready -->|"no"| logs
    ready -->|"yes"| pool
    pool -->|"yes"| restart
    logs --> restore
```

### 1. Container state

```bash
docker compose -f compose.prod.yaml --env-file .env.prod ps -a
```

`migrate` should read `Exited (0)` from the last deployment; `db` should be
running and healthy; `app` shows the healthcheck state (`compose.prod.yaml:57-61`,
`:93-98`).

### 2. Is Postgres accepting connections?

```bash
docker compose -f compose.prod.yaml --env-file .env.prod exec -T db \
  pg_isready -U organox -d organox
```

`accepting connections` means the server is up and the problem is on the
application side. This is the same command the compose healthcheck runs
(`compose.prod.yaml:58`).

### 3. Postgres's own logs

```bash
docker compose -f compose.prod.yaml --env-file .env.prod logs --tail=200 db
```

Look for the cluster refusing to start, a crash recovery, or a full disk. A
major-version image change that finds the previous major's data is a different
problem with its own procedure (`docs/backup.md:113-188`).

### 4. The application's logs

```bash
docker compose -f compose.prod.yaml --env-file .env.prod logs --tail=200 app
```

5xx are logged at ERROR **with** the internal detail, which is never sent to the
client (`src/error.rs:132-143`, `:146-152`). The startup line reports the pool
size actually in use (`src/main.rs:34-38`), which is the first thing to compare
against `APP_DB_MAX_CONNECTIONS` (default 5, `src/db.rs:11`).

### 5. Pool saturation

A saturated pool looks like requests that fail after ~5 s with an acquire
timeout in the log, while Postgres itself is idle. The acquire timeout is fixed
at 5 s (`src/db.rs:15`) and the pool size comes from `APP_DB_MAX_CONNECTIONS`
(`src/config.rs:72-75`).

To see what Postgres is actually doing:

```bash
docker compose -f compose.prod.yaml --env-file .env.prod exec -T db \
  psql -U organox -d organox -c \
  "select state, count(*) from pg_stat_activity where datname = 'organox' group by state"
```

Writes blocked on one long transaction show as `idle in transaction` here.
Nothing in this repository kills such a session; decide deliberately before
you do.

## Fixes, in order

1. **`db` is not running.** Start it and wait for health:
   `docker compose -f compose.prod.yaml --env-file .env.prod up -d --wait db`.
   Do **not** pass `-v`; that deletes the data volume (`docs/backup.md:31`).
2. **`db` is running but `pg_isready` fails.** Read its log (step 3). A cluster
   that is still recovering will come back on its own; a cluster that refuses to
   start will not, and touching the volume makes it worse.
3. **Disk full.** The volume is `organox-prod_db_data`
   (`compose.prod.yaml:8`, `:56`); a full filesystem stops Postgres mid-write.
   Free space, then re-check `pg_isready`. Nothing in the code handles this case.
4. **`db` is healthy but `app` is not ready.** Restart the application:
   `docker compose -f compose.prod.yaml --env-file .env.prod restart app`.
   Shutdown is graceful — the pool is drained and closed
   (`src/main.rs:115-125`) — so a restart does not abandon connections.
5. **The pool is saturated.** Either raise `APP_DB_MAX_CONNECTIONS` (a
   deployment change: edit `.env.prod`, then `up -d`) or fix whatever holds the
   connections. Raising it without a cause moves the failure rather than fixing
   it: each connection is a Postgres backend.
6. **The data is gone or corrupt.** Stop trying to start the app and restore —
   [restore-from-backup](restore-from-backup.md).

## What is at risk

| Risk | Detail | Source |
|---|---|---|
| Writes in flight at the moment of failure | Requests that had not committed fail; there is no queue and no retry buffer on the server | `src/routes.rs:76-87` |
| Deployments are blocked | `app` waits for `migrate` to complete, and `migrate` needs the database | `compose.prod.yaml:73-76`, `:87-92` |
| **Backups stop silently while the database is down** | `scripts/backup.sh` refuses to run unless the `db` service is running and exits non-zero, so an outage spanning 03:00 leaves the day with no dump | `scripts/backup.sh:58-63` |
| Sessions expire but are not purged | The hourly purge warns and continues; nothing else breaks | `src/auth/cleanup.rs:44-50` |
| Login lockouts keep counting | `login_attempts` cannot be read or written, so attempted logins fail as `500`, not as `429` | `src/ratelimit/account.rs`, `src/auth/handlers.rs:683` |

The single most damaging operator action during this incident is
`docker compose down -v`: it deletes the volume, including data a restart would
have kept (`docs/backup.md:27-34`).

## After recovery

```bash
curl -i http://localhost:3003/readyz        # 204
scripts/backup.sh                           # if today's run was missed
scripts/restore-check.sh                    # prove the newest archive
```

Then log in and look at real data, not just the health endpoint.

## Escalation

`TBD (owner: …)`. Nothing in this repository defines an on-call rotation, a
contact, or a severity scale.

## Open questions

- Is there a monitored alert for `/readyz` failing, or does the operator only
  find out from a user? The compose healthcheck marks the container unhealthy
  (`compose.prod.yaml:93-98`); nothing else reacts to it. `TBD (owner: …)`
- Should a missed backup run raise an alert instead of only a journal entry
  (`scripts/install-timer.sh:48-51`)? `TBD (owner: …)`
- Should a database failure during a normal request return `503` instead of
  `500`, so a proxy can distinguish "retry" from "bug"? `TBD (owner: …)`, also
  raised in [../errors.md](../errors.md).
