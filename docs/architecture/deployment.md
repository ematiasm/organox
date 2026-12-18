---
title: Deployment
owner: TBD
sources:
  - README.md
  - compose.yaml
  - compose.prod.yaml
  - Dockerfile
  - Makefile
  - scripts/dev.sh
  - scripts/e2e.sh
  - scripts/backup.sh
  - src/bin/migrate.rs
  - migrations/0001_init.sql
  - migrations/0002_add_product_group_share_price.up.sql
  - migrations/0002_add_product_group_share_price.down.sql
  - .github/workflows/ci.yml
  - .github/workflows/e2e.yml
  - scripts/ci-changes.sh
  - Cargo.toml
  - tests/integration.rs
  - tests/config.rs
  - tests/schema_baseline.rs
verified: f53bfa9
status: current
---

# Deployment

## Where each piece runs

| Environment | Postgres | Application | SPA | Source |
|---|---|---|---|---|
| Development | Container `organox_db` from `compose.yaml`, publishing `5432:5432` | `target/debug/organox` on `:3000`, run by `scripts/dev.sh` | Vite dev server on `:5173`, proxying `/api` to `:3000` | `compose.yaml:2-29`, `scripts/dev.sh:26-55` |
| Production | Container `db` in compose project `organox-prod`, **no published port** | Container `app`, publishing `${APP_PORT:-3003}:3000` | `frontend/build` inside the `app` image, served by the same process | `compose.prod.yaml:8-98` |

`make dev` is the only entry point needed locally: it starts Postgres and waits
for its healthcheck, builds and runs the one-shot `migrate` binary, then starts
the backend and Vite in the same terminal (`Makefile:18-19`, `scripts/dev.sh:26-55`).
`make check` is the fast gate and `make e2e` the browser suite (`Makefile:21-30`).

> Inferred: development deliberately keeps a published `5432` and a Vite proxy
> so `SameSite=Strict` cookies work on one origin, while production has no Vite
> at all — the SPA is static files behind the same Axum router
> (`compose.yaml:12`, `README.md:19`).

## Production release

```bash
docker compose -f compose.prod.yaml --env-file .env.prod build
docker compose -f compose.prod.yaml --env-file .env.prod up -d
```

(`README.md:110-111`.) Every app-side container uses the same image
`organox:local`, built from the repository `Dockerfile`
(`compose.prod.yaml:65-68`, `compose.prod.yaml:78-81`).

## Migration ordering is a compose guarantee

`migrate` waits for `db` to be healthy and `app` waits for `migrate` to *complete
successfully*, not merely to start:

```yaml
    depends_on:
      db:
        condition: service_healthy
      migrate:
        condition: service_completed_successfully
```

(`compose.prod.yaml:87-91`.) `migrate` itself has `restart: "no"`, so a failed
migration stops the release instead of being retried into a half-applied state
(`compose.prod.yaml:76`).

The server never migrates on startup, and the reason is recorded in the binary
that does: "A restarting process that migrates races itself, and a fresh
instance would apply migrations concurrently with the old one. One guarded step,
then the server." (`src/bin/migrate.rs:13-15`.) The development path applies the
same rule by running `target/debug/migrate` before `target/debug/organox`
(`scripts/dev.sh:33-35`).

## CI pipelines

### `.github/workflows/ci.yml`

Runs on every pull request and by hand, and on pushes to `main` only when a
dependency/toolchain manifest or the workflow itself changed (`ci.yml:3-16`);
the manifest filter lets normal code merges skip the duplicate post-merge run
while manifest and workflow merges still refresh the shared `refs/heads/main`
caches. Pull requests stay unfiltered because Ruleset `#26649011` requires the
exact check names `Format and lints`, `Tests`, `Frontend`, and `Generated files
are current`; a lightweight `changes` job classifies the pull-request diff and
the four heavy jobs are skipped per job when their bucket is untouched
(`ci.yml:37-58`, `scripts/ci-changes.sh`). Docs-only changes skip all four,
pure frontend changes run only `Frontend`, and the classifier fails safe (all
jobs enabled) on non-pull-request events, a missing merge parent, or an empty
diff. The workflow env sets `SQLX_OFFLINE=true` and
`CARGO_PROFILE_DEV_DEBUG=line-tables-only` for every job (`ci.yml:25-34`), so no
job needs a database to build and dev/test debuginfo keeps `file:line` without
full DWARF:

| Job | What it proves | Source |
|---|---|---|
| `changes` | Classifies the PR diff into `rust`, `frontend`, and `generated` outputs with `scripts/ci-changes.sh` (`fetch-depth: 2`) | `ci.yml:37-58` |
| `lint` | `cargo fmt --all --check` and `cargo clippy --all-targets -- -D warnings`, gated on `rust` | `ci.yml:60-83` |
| `test` | `cargo test` against a `postgres:19-alpine` service whose `/var/lib/postgresql` is mounted as tmpfs; `#[sqlx::test]` creates and drops one database per test, so there is no migrate step; gated on `rust` | `ci.yml:85-130` |
| `frontend` | `npm ci`, `npm test`, `npm run check` (`svelte-check`), `npm run build`; gated on `frontend` | `ci.yml:132-160` |
| `generated` | Regenerates with `make fe-schema`, then fails if `openapi.json` or `frontend/src/lib/api/schema.d.ts` changed; gated on `generated` | `ci.yml:162-201` |

Each Cargo job installs the pinned toolchain and then restores
`Swatinem/rust-cache@v2` with its own `shared-key` (`lint`, `test`,
`generated`), instead of a raw `actions/cache` entry for `target`
(`ci.yml:71-77`, `ci.yml:118-124`, `ci.yml:171-177`).

The Rust test suite is split into two explicit targets (`Cargo.toml:7-18`):
`tests/integration.rs` compiles every other module into one binary, while
`tests/config.rs` stays separate because it mutates process-global environment
variables (`tests/integration.rs:1-9`, `tests/config.rs:1-5`). Neither needs a
migrate step in CI: `#[sqlx::test]` applies `./migrations` to each ephemeral
database (`ci.yml:126-130`).

### `.github/workflows/e2e.yml`

Browser probes run on pull requests that touch code (`docs/**`, `odd/**`,
`design/**`, and `**/*.md` are ignored because `Browser probes` is not a
required ruleset check), on pushes to `main` limited to the manifest paths plus
`.github/workflows/e2e.yml`, and on demand via `workflow_dispatch` with an
optional `probe` input (`e2e.yml:12-32`). Stale runs are cancelled on pull
requests only (`e2e.yml:37-39`). The 45-minute job mounts the Postgres data
directory on tmpfs, installs the pinned toolchain before restoring
`Swatinem/rust-cache@v2` (`shared-key: e2e`), caches and installs Chromium, then
runs `scripts/e2e.sh` (`e2e.yml:51-132`). It is deliberately not part of
`make check`, which stays fast and browser-free (`e2e.yml:3-10`). The same
script runs locally through `make e2e`, using an ephemeral database on the
running Postgres instance and port `3001` so it can run beside `make dev`
(`scripts/e2e.sh:1-14`, `README.md:57`).

## Rollback

### Migrations are forward-only

**A release moves the schema forward; nothing in the repository moves it back.**
`migrations/0001_init.sql` is the consolidated pre-production baseline
(`migrations/0001_init.sql:1-13`),
`migrations/0002_add_product_group_share_price.up.sql` is the first additive
migration, and `README.md:87` records the rule that migrations are immutable
versioned SQL. The only entry point applies pending migrations via
`sqlx::migrate!("./migrations")` and has no revert step
(`src/bin/migrate.rs:32-47`, `src/bin/migrate.rs:43-44`); the side-by-side
`migrations/0002_add_product_group_share_price.down.sql` is not invoked by any
deployment path. Tests apply the migrations forward to fresh databases
(`tests/schema_baseline.rs:1-6`).

Rolling back is therefore a redeploy of the previous image, not an undo. It works
only when the newer migration was additive, and nothing in the repository checks
that, so it stays a judgement call at deploy time — TBD (owner: operations) for a
written rule.

The procedure, and the restore that is the only real way back, live in
[deploy-and-rollback](../operations/deploy-and-rollback.md) and
[restore-from-backup](../operations/runbooks/restore-from-backup.md). One home
for the procedure; this section states only the architectural constraint.

### Application rollback mechanics

- The image tag used by compose is fixed at `organox:local`, built locally, so a
  rollback means rebuilding from the previous commit and running `up -d` again
  (`compose.prod.yaml:66-68`, `compose.prod.yaml:79-81`, `README.md:114`).
- Data-bearing volumes are not part of a release: `db_data` is a named volume
  and survives `up -d` (`compose.prod.yaml:49-56`, `compose.prod.yaml:100-101`).
- A Postgres **major** bump has its own volume-swap procedure, including a
  rollback copy of the old volume (`docs/backup.md:112-195`).

## Open questions

- **What is the supported rollback window and who decides it?** Nothing in the
  repository states one. TBD (owner: operations).
- **Is any migration guaranteed additive?** No rule or check exists today.
  TBD (owner: engineering lead).
- **Who runs the release, and from which machine?** `README.md:101-114` shows
  the commands but names no operator or access model. TBD (owner: operations).
- **Is there a staging environment?** None is configured in
  `compose.prod.yaml` or the workflows. TBD (owner: operations).
