---
title: "Runbook: restore from backup"
owner: TBD
sources:
  - scripts/backup.sh
  - scripts/restore-check.sh
  - scripts/_backup-env.sh
  - scripts/install-timer.sh
  - compose.prod.yaml
  - src/bin/migrate.rs
  - src/routes.rs
  - src/main.rs
verified: f53bfa9
status: current
---

# Runbook: restore from backup

Put a dump back into a deployment. The authoritative prose — what is and is not
covered, the retention policy, how the dump is produced, and the Postgres
major-version procedure — is [`docs/backup.md`](../../backup.md). This runbook is
the sequence to follow under pressure and the verification that says the restore
is sound; it does not repeat that document.

Read first, if there is time: `docs/backup.md:36-44` states plainly that a backup
on the same machine protects against mistakes, not against a dead disk, a stolen
machine, or a fire.

## Before you start

| Fact | Value | Source |
|---|---|---|
| Where dumps live | `BACKUP_DIR`, default `$HOME/organox-backups` | `scripts/backup.sh:28` |
| Daily archive name | `organox-YYYY-MM-DD.dump` | `scripts/backup.sh:41-42` |
| Monthly archive name | `organox-YYYY-MM.dump`, a copy of the first dump of that month | `scripts/backup.sh:98-111` |
| Format | `pg_dump -Fc` (custom, compressed, restorable in parts, listable) | `scripts/backup.sh:73-75` |
| What is inside | the `organox` database only — **not** roles or cluster globals | `docs/backup.md:58-60` |
| What is not | an offsite copy; there is none yet | `docs/backup.md:36-44` |

Pick the archive deliberately:

```bash
ls -lt "$HOME/organox-backups" | head
```

`scripts/_backup-env.sh:56-73` defines the "latest" a script would choose: the
newest daily file, falling back to any `organox-*.dump` when only monthly
snapshots remain. Choose by the incident, not by that default: a dump from after
the corruption is worthless.

## Step 1 — Prove the archive before touching anything

```bash
docker compose -f compose.prod.yaml --env-file .env.prod exec -T db \
  pg_restore --list < ~/organox-backups/organox-YYYY-MM-DD.dump | head
```

An archive that cannot be listed cannot be restored. This is the same check the
backup script runs before it renames a dump into place
(`scripts/backup.sh:79-85`).

Then run the full proof, which restores the archive into a throwaway database,
compares every domain table against the live database, checks the stock
invariant, and drops the throwaway database whether the checks pass or fail:

```bash
scripts/restore-check.sh                                  # the newest dump
scripts/restore-check.sh ~/organox-backups/organox-YYYY-MM-DD.dump
```

Read the output for three things:

| Signal | Meaning | Source |
|---|---|---|
| `restoring <archive> into organox_restore_check` | It refused to use the live database name | `scripts/restore-check.sh:24`, `:36-39`, `:66-69` |
| `<table>: N row(s) ok` per table | Row counts match live, table by table | `scripts/restore-check.sh:75-94` |
| `restore check ok: <archive>` | Every table matched and no product would have negative stock | `scripts/restore-check.sh:96-115` |

Two limits of this proof, both important during an incident:

- It compares the archive against the **live** database, and it skips
  `_sqlx_migrations`, `sessions`, and `login_attempts`
  (`scripts/restore-check.sh:75-80`). Once the live database is destroyed the
  comparison has nothing to compare against. This check is worth running
  **before** you need it; afterwards, only the stock invariant still means
  something.
- It is not scheduled. Nothing runs it for you (`docs/backup.md:197-212`).

## Step 2 — Stop writes

```bash
docker compose -f compose.prod.yaml --env-file .env.prod stop app
```

The database keeps running so `pg_restore` can reach it, and nothing can write
after this point (`docs/backup.md:131-137`). Leaving `app` up during a restore
means requests fail against a partially restored schema and any committed write
is lost without a trace.

## Step 3 — Restore

The full sequence, including the Postgres major-version variant, is
`docs/backup.md:88-111` and `docs/backup.md:113-188`. The core of it, into a
deployment:

```bash
# 3a. Postgres only, healthy, nothing else up.
docker compose -f compose.prod.yaml --env-file .env.prod up -d --wait db

# 3b. Restore over the database.
docker compose -f compose.prod.yaml --env-file .env.prod exec -T db \
  pg_restore -U organox -d organox --no-owner --clean --if-exists \
  < ~/organox-backups/organox-YYYY-MM-DD.dump

# 3c. Bring the stack up: `migrate` runs before `app` and applies any migrations
#     newer than the backup.
docker compose -f compose.prod.yaml --env-file .env.prod up -d
```

`--no-owner` matches how the backup was taken (`scripts/backup.sh:73-75`), so the
restore does not depend on roles that are not in the archive
(`docs/backup.md:58-60`). Step 3c matters: `app` waits for
`migrate` to complete (`compose.prod.yaml:87-92`), so a backup taken before a
release is brought up to the current schema before anything serves traffic.

Restoring *before* starting `app` also avoids briefly exposing `/setup` against
an empty database (`docs/backup.md:106-108`).

## Step 4 — Verify the restore is sound

```bash
docker compose -f compose.prod.yaml --env-file .env.prod ps -a
curl -i http://localhost:3003/readyz          # 204
docker compose -f compose.prod.yaml --env-file .env.prod logs --tail=50 app
```

- `migrate` must show `Exited (0)`; anything else means step 3c did not finish
  (`compose.prod.yaml:90-91`).
- `/readyz` `204` means the pool answers `SELECT 1` on the restored database
  (`src/routes.rs:233-240`).
- The log must show `starting organox` and `listening on http://...`
  (`src/main.rs:34-38`, `:54`).

Then **log in and look at real data** (`docs/backup.md:110-111`). A restore that
"succeeded" onto an empty screen is the exact failure this whole procedure
exists to prevent. Concretely:

| Check | Why |
|---|---|
| Log in as an owner and open the dashboard | Proves the `users` table restored. `sessions` come back too: `scripts/backup.sh:74` dumps the whole database with no table excluded, so sessions issued before the backup keep working. What is gone is every session created **after** it, so those users log in again. `scripts/restore-check.sh:79` skips `sessions` only when comparing row counts |
| Open a recent sale and a recent purchase | Proves the documents and their lines restored, not just the tables |
| Open a customer account and a wallet | Proves the unified ledger accounts, journal entries, allocations and derived balances restored |
| Open **System → Business** and the logo | Proves `business_profile` and `logo_data` restored |
| Look at the last row dates in the lists | Says how much time was lost — compare against the incident time |

If any of those is empty or wrong, stop: the archive is not the one you wanted.
Repeat from Step 1 with a different dump rather than "fixing" the data by hand.

## Step 5 — Resume backups

```bash
scripts/backup.sh
scripts/restore-check.sh
```

The restored database is a new baseline: take a fresh dump and prove it. If the
outage spanned the timer's window, the run that should have happened did not
(`scripts/install-timer.sh:21`, `:58-64`).

## RPO and RTO

**Not defined in this repository.** `TBD (owner: …)`.

What the mechanism implies, as a fact rather than a target:

| Property | Mechanism |
|---|---|
| Maximum data loss if the failure is not noticed between runs | everything committed since the last successful dump. The default schedule is daily at 03:00 with `Persistent=true` (`scripts/install-timer.sh:21`, `:58-64`) |
| What the timestamps actually prove | the dump file's name and mtime, and the rotation state in `BACKUP_DIR` (`scripts/backup.sh:102-143`) |
| Restore duration | bounded by the restore itself plus Step 5; no measurement exists in the repository |
| Verification time | the duration of `scripts/restore-check.sh`, which restores the whole archive a second time |

## Escalation

`TBD (owner: …)`. No on-call rotation, contact, or severity scale exists in the
repository.

## Open questions

- What are the accepted RPO and RTO? `TBD (owner: …)`
- Should the restore check run on a schedule, so "the backup is proven" is a
  fact rather than an operator's good intention? `TBD (owner: …)`
- How is an offsite copy produced and restored? Not implemented
  (`docs/backup.md:36-44`). `TBD (owner: …)`
- Who is allowed to read a dump, and must it be encrypted outside the host?
  `TBD (owner: …)`, also raised in
  [../../security/data-classification.md](../../security/data-classification.md#open-questions).
