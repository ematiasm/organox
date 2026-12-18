---
title: Deploy and rollback
owner: TBD
sources:
  - Dockerfile
  - compose.prod.yaml
  - compose.yaml
  - README.md
  - src/bin/migrate.rs
  - src/routes.rs
  - src/config.rs
  - src/main.rs
  - Makefile
  - scripts/dev.sh
  - scripts/e2e.sh
  - scripts/restore-check.sh
  - migrations/
  - tests/deploy.rs
  - scripts/install-timer.sh
  - scripts/backup.sh
  - scripts/ci-changes.sh
  - .github/workflows/ci.yml
  - .github/workflows/e2e.yml
  - rust-toolchain.toml
  - src/error.rs
verified: f53bfa9
status: current
---

# Deploy and rollback

One host, two containers plus a one-shot migration step: `db`, `migrate`, `app`
(`compose.prod.yaml:40-98`). The application container serves both the API and
the SPA, so there is exactly one origin and the `SameSite=Strict` cookie works
without CORS (`compose.prod.yaml:1-3`).

Where each piece runs, and what the two CI workflows do, is
[../architecture/deployment.md](../architecture/deployment.md). This document is
the operational sequence, the checklist, and the rollback decision.

## What a release is

| Artifact | Built from | Source |
|---|---|---|
| The image (`organox:local`) | `Dockerfile`: SPA build, then the three release binaries, then a `debian:bookworm-slim` runtime running as uid 10001 | `Dockerfile:7-81` |
| The schema | `migrations/`, embedded into the `migrate` binary at compile time | `src/bin/migrate.rs:43` |
| The environment | `.env.prod` on the host, interpolated into `compose.prod.yaml` | `compose.prod.yaml:5-7`, `:16-38` |
| The host timer (optional) | `scripts/install-timer.sh` | `scripts/install-timer.sh:35-71` |

There is **no deployment workflow**. The two workflows build and test only:
`ci.yml` classifies changed paths (`scripts/ci-changes.sh:1-74`, invoked at
`.github/workflows/ci.yml:56-58`) and runs fmt and clippy (`:60-83`), tests
(`:85-130`), frontend checks (`:132-160`), and a "generated files are current"
guard (`:162-201`); `.github/workflows/e2e.yml` runs the browser suite on pull
requests, pushes to `main`, and on demand (`:12-32`, `:116-120`). Publishing the
image and restarting the stack are manual steps on the host
(`README.md:101-121`).

## Deploy order

The order is enforced by the compose file, not by the operator's memory:

1. **Build the image** — `docker compose -f compose.prod.yaml --env-file .env.prod build`
   (`README.md:110`). The build is offline by design: `SQLX_OFFLINE=true` checks
   every SQL macro against the committed `.sqlx/` cache and `--locked` refuses
   to resolve versions the lockfile does not hold (`Dockerfile:32-51`).
2. **Have `.env.prod` in place** — copied from `.env.prod.example`
   (`README.md:103-108`). It must define `POSTGRES_PASSWORD`, or compose cannot
   even render: `${POSTGRES_PASSWORD:?POSTGRES_PASSWORD is required}`
   (`compose.prod.yaml:20`, `:47`). The password must be URL-safe because it is
   interpolated into `DATABASE_URL` (`compose.prod.yaml:17-19`).
3. **Start the stack** — `docker compose -f compose.prod.yaml --env-file .env.prod up -d`
   (`README.md:110-111`). Compose then runs, in this order:
   - `db` starts and must pass `pg_isready` before anything else
     (`compose.prod.yaml:57-61`);
   - `migrate` runs **to completion** as its own one-shot container
     (`compose.prod.yaml:65-76`); a failure stops the deployment there because
     `app` waits for `service_completed_successfully`
     (`compose.prod.yaml:90-91`);
   - `app` starts only after both conditions are true
     (`compose.prod.yaml:87-91`).
4. **Confirm readiness** — the container's own healthcheck curls
   `http://127.0.0.1:3000/readyz` every 10 s with 5 retries and a 10 s start
   period (`compose.prod.yaml:93-98`). From the host:
   `curl -i http://localhost:3003/readyz` must return `204`
   (`README.md:114`, `src/routes.rs:233-240`).
5. **Finish first-run setup** — on an empty database, open
   `http://<host-ip>:3003` and complete `/setup` (`README.md:114`,
   `docs/auth.md:156-168`).

   Do this before opening the port to anything wider: `/setup` is
   unauthenticated by design (`docs/auth.md:194-197`).

```mermaid
flowchart LR
    build["docker compose build"]
    db["db healthy: pg_isready"]
    mg["migrate completes"]
    app["app starts"]
    ready["/readyz returns 204"]
    setup["/setup creates the first owner"]

    build --> db
    db --> mg
    mg --> app
    app --> ready
    ready --> setup
```

> Inferred: because `migrate` must complete before `app` starts, a deployment
> whose migrations fail is visibly stuck with `db` running and no `app`, instead
> of serving traffic against a half-migrated schema.

### When migration 0016 aborts: fractional data it refuses to bury

> **Stale (squashed migrations):** this section describes
> `0016_add_product_units.up.sql` from before migrations were consolidated into
> `migrations/0001_init.sql` (plus
> `migrations/0002_add_product_group_share_price.up.sql`). That migration file no
> longer exists; the product-unit tables and quantity triggers are part of the
> baseline schema in `migrations/0001_init.sql`, and the runtime conflict sentence
> is `src/error.rs:57-80`. The historical detail below is kept for databases
> created before the squash and is not an action for a fresh deployment.

Migration `0016` (product units) starts with a preflight scan. If the database
already holds fractional quantities in any of the five quantity tables
(`stock_movements`, `sale_items`, `purchase_items`, `credit_note_items`,
`purchase_return_items`), or a fractional `products.min_stock`, the migration
aborts and names the offenders: product name and id, the table and how many
rows for quantities; name, id and the `min_stock` value for minimums. The
`migrate` container exits non-zero, `app` never starts, and `0016` is rolled
back whole — there is no `product_units` table and no `products.unit_id` to
fix through the application afterwards, because the rollback removed both.
The two aborts are reported one at a time: fractional quantities are named
first, so fixing those and re-running can then surface the `min_stock` list.

The migration will not guess a unit for existing data. Assigning every product
the whole-number default `unit` would silently bury fractional history, and
the quantity ledgers are append-only — their rows cannot be rewritten to fit.
There are two resolutions, and they are different:

- **Fractional quantities:** prepare a follow-up migration that runs ahead of
  `0016`, seeds the units the shop actually needs (for example `kg` for the
  loose goods), and assigns each listed product its unit; then re-apply
  `0016`. Nothing can be assigned through the UI or API first, because the
  rolled-back migration left no unit columns behind.
- **Fractional `min_stock` only:** no schema work is needed. Set each listed
  product's minimum to a whole number with a plain `UPDATE` (for example
  rounding `2.5` to `3`), then re-run the deploy.

Splitting `0016` into a nullable step and a later `NOT NULL` migration would
not open a window for either fix: `migrate` applies every pending migration
in a single run (there is no `--to` flag), so both steps would land in the
same deploy. A database with no fractional quantities and no fractional
`min_stock` passes the preflight untouched and deploys as normal.

## The database is not published

`db` declares no `ports`, so it is reachable only from the compose network
(`compose.prod.yaml:62-63`). The only host-facing surface is
`${APP_PORT:-3003}` mapped to container port 3000 (`compose.prod.yaml:84-86`),
and the host firewall decides who reaches it (`compose.prod.yaml:85`).

## Pre-deploy checklist

Each item is a command you can run, in order. Nothing here is automated.

| # | Check | Command | Passes when |
|---|---|---|---|
| 1 | The tree is clean and built from a known commit | `git status --short && git log -1 --oneline` | No unexpected changes; note the commit |
| 2 | The local gate passed | `make check` | Exit `0` (`Makefile:21-27`) |
| 3 | The browser suite passed (if the change is UI-visible) | `make e2e` | Exit `0`, `all requested E2E checks passed` (`scripts/e2e.sh:240`) |
| 4 | `.env.prod` exists and defines a URL-safe password | `test -f .env.prod && grep -c '^POSTGRES_PASSWORD=' .env.prod` | `1` (`compose.prod.yaml:20`) |
| 5 | Compose can render the stack | `docker compose -f compose.prod.yaml --env-file .env.prod config >/dev/null` | Exit `0`; this is the same path `tests/deploy.rs:62-102` uses |
| 6 | A recent backup exists and has been proven | `scripts/backup.sh && scripts/restore-check.sh` | `backup ok:` and `restore check ok:` (`scripts/backup.sh:89`, `scripts/restore-check.sh:115`) |
| 7 | The backup timer is installed | `systemctl --user list-timers organox-backup.timer` | A next-run time (`scripts/install-timer.sh:85`) |
| 8 | Someone can reach the box if the deployment does not come back | — | Manual; no code to check. `TBD (owner: …)` |

Step 6 is the only one that makes step 3 of "Rollback" possible. Do not skip it
because the change "only touches the frontend": migrations and the image ship
together.

## Post-deploy verification

```bash
docker compose -f compose.prod.yaml --env-file .env.prod ps -a
curl -i http://localhost:3003/readyz          # 204
curl -i http://localhost:3003/healthz         # 204
docker compose -f compose.prod.yaml --env-file .env.prod logs --tail=50 app
```

- `ps -a` shows `migrate` as `Exited (0)`; anything else means step 3 did not
  finish (`README.md:114`).
- `/readyz` `204` means the pool answers `SELECT 1`; `503` means it does not
  (`src/routes.rs:233-240`).
- The log must show `starting organox` with `bind` and `db_max_connections`, and
  `listening on http://...` (`src/main.rs:34-38`, `:54`).
- Then log in and look at real data. A stack that is "up" and a screen that is
  empty is the failure the backup document exists to prevent
  (`docs/backup.md:110-111`).

## Rollback

### What is reversible

**The image.** Rebuilding from the previous commit and running `up -d` again
replaces the `app` container:

From a checkout of the previous release commit (a fresh clone is the least
disruptive way to get one on the host):

```bash
docker compose -f compose.prod.yaml --env-file .env.prod build
docker compose -f compose.prod.yaml --env-file .env.prod up -d
```

That restores the previous code. It does **not** restore the previous schema.

### What is not reversible

**Migrations.** The `migrate` binary applies pending migrations and exits:

```rust
let migrator = sqlx::migrate!("./migrations");
migrator.run(&pool).await?;
```

— `src/bin/migrate.rs:43-44`. There is no down/undo command, and the server
never migrates on startup on purpose: "A restarting process that migrates races
itself, and a fresh instance would apply migrations concurrently with the old
one. One guarded step, then the server." (`src/bin/migrate.rs:13-15`).

The repository contains one `*.down.sql` file
(`migrations/0002_add_product_group_share_price.down.sql`), but **nothing in a
deployment runs it**, and no test, script, `Makefile` target or workflow
references it: there is no `sqlx migrate revert` anywhere in the `Makefile`, the
scripts, the workflows, or `tests/`. The pre-squash down files were removed when
the schema was consolidated into `migrations/0001_init.sql`.

Consequence: after a release that added a migration, rolling the image back
leaves the **newer** schema in place and runs the **older** code against it. Any
migration that dropped or renamed something the old code still reads makes that
rollback unsafe. Nothing checks for this.

> Inferred: the safe assumption is that an applied migration is permanent except
> by restoring a backup, because that is the only mechanism the deployment
> actually provides.

### The recovery path

Restore from a backup, not from the previous image:

1. Stop `app` so nothing writes (`docker compose ... stop app`,
   `docs/backup.md:137`).
2. Follow [runbooks/restore-from-backup](runbooks/restore-from-backup.md).
3. Re-pin the image to the release that produced the backup, then bring the
   stack up and look at the data (`docs/backup.md:110-111`).

What is lost is every write between the backup and the failure. That window is
the daily timer's interval unless a manual backup runs first
(`scripts/install-timer.sh:21`). The repository defines no RPO/RTO target — see
[runbooks/restore-from-backup](runbooks/restore-from-backup.md#rpo-and-rto).

### Postgres major-version upgrades are not rollbacks

Bumping the image tag in `compose.prod.yaml` is a different operation with its
own procedure and its own volume copy: `docs/backup.md:113-188`. Do not treat it
as a deploy.

## Open questions

- Is there a maintenance window, or is downtime during `migrate` acceptable?
  Nothing in the repository states one, and `app` is simply waiting for the
  migration container (`compose.prod.yaml:87-92`). `TBD (owner: …)`
- Should the deployment image be tagged by commit instead of the fixed
  `organox:local` (`compose.prod.yaml:66`, `:79`), so a previous image can be
  re-run without rebuilding? `TBD (owner: …)`
- Should CI publish the image so the host pulls rather than builds? No workflow
  does today. `TBD (owner: …)`
- Who is on call, and how are they reached, when a deployment does not come
  back? `TBD (owner: …)`
