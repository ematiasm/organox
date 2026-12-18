---
title: Backup and restore
owner: TBD
sources:
  - scripts/backup.sh
  - scripts/_backup-env.sh
  - scripts/restore-check.sh
  - scripts/install-timer.sh
  - compose.prod.yaml
  - compose.yaml
  - .github/workflows/ci.yml
  - .github/workflows/e2e.yml
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Backup and restore

The deployment's data is the business: stock, sales and cash records that cannot
be rebuilt. This document says what is backed up, what is **not**, and how to
prove a backup is real.

Backups run on the **host**, not inside the application. The application has no
knowledge of them and no ability to read them.

## What this covers

| Failure | Covered |
|---|---|
| `docker compose down -v` deletes the volume | yes |
| A migration corrupts or drops data | yes, up to the last backup |
| Someone deletes a product or a sale from the UI | yes, up to the last backup |
| The database container is rebuilt from scratch | yes |

## What this does NOT cover

**A dead disk, a stolen machine, or a fire.** The backup lives in
`$HOME/organox-backups/`, on the same machine. If that machine is gone, the
backups are gone with it.

An offsite copy is the next slice and is not implemented. Until it exists, this
is a protection against mistakes, not against disaster. Say it out loud before
trusting it with data that matters.

## What is backed up

One `pg_dump` of the `organox` database, in the **custom format** (`-Fc`):

- compressed, roughly a third of the plain SQL size
- verifiable without restoring (`pg_restore --list`)
- restorable in parts, if one table is ever needed

The business logo is backed up with everything else: its bytes are a
`bytea` column (`logo_data`) on `business_profile`, not files on a volume,
so no separate filesystem backup exists for it.

Not backed up: the Postgres roles and cluster globals. The image recreates the
`organox` role from `POSTGRES_USER`, so a restore into a fresh deployment works
as long as the new deployment uses the same `POSTGRES_USER`.

## How it works

`scripts/backup.sh`:

1. Checks that the `db` service is running and the destination is writable.
2. Runs `pg_dump` **inside the database container**, over its unix socket. No
   password is passed on a command line or held in an environment variable: the
   image's `POSTGRES_USER` is already authenticated there.
3. Writes to a `.partial` file and verifies it with `pg_restore --list`.
4. Renames it to `organox-YYYY-MM-DD.dump` only after verification passes.
5. Rotates: keeps the last 14 daily files and the last 12 monthly ones.

The order is load-bearing. **Rotation runs last**, so a failed dump or a corrupt
archive can never delete the previous good backup. A `.partial` file left behind
by an interruption is never mistaken for a backup.

### Retention

- **Daily**: `organox-YYYY-MM-DD.dump`, last 14.
- **Monthly**: `organox-YYYY-MM.dump`, last 12. Created by copying the first
  successful dump of each month (so a machine off on the 1st still keeps a
  monthly snapshot), letting the daily policy expire the original.

Retention is computed from what is **in the directory**, never from a remembered
list. That is what makes changing the destination safe.

## Restoring

Into a fresh deployment:

```bash
# 1. Start only Postgres and wait until it is healthy (do not start `app` yet).
docker compose -f compose.prod.yaml --env-file .env.prod up -d --wait db

# 2. Restore the dump into the database.
docker compose -f compose.prod.yaml --env-file .env.prod exec -T db \
  pg_restore -U organox -d organox --no-owner --clean --if-exists \
  < ~/organox-backups/organox-2026-11-05.dump

# 3. Bring up the rest of the stack (`migrate` applies any newer migrations
#    before `app` starts).
docker compose -f compose.prod.yaml --env-file .env.prod up -d
```

Restoring before starting `app` avoids briefly exposing `/setup` on an empty
database and guarantees `migrate` runs over the restored schema if the backup
came from an earlier release.

After restoring, **log in and look at the data**. A restore that "succeeded" and
an empty screen is the failure this document exists to prevent.

## Upgrading across a Postgres major version

Postgres keeps its data in a directory named after the major version, and both
compose files mount the **parent** (`db_data:/var/lib/postgresql`). A new image
tag migrates nothing: it looks in its own major's directory. Observed on the real
images with a seeded 18 volume:

- `postgres:19-alpine` finds `18/docker` and exits 1 with `there appears to be
  PostgreSQL data in /var/lib/postgresql/18/docker`. Compose keeps restarting
  the failed container, so the deployment stays down and loud until this runbook
  runs; it never comes half-up on the wrong major.
- The 18 cluster is untouched. Re-pinning `postgres:18-alpine` on the same volume
  serves the old data again, so a failed attempt is a rollback, not a loss.

An upgrade is one dump on the old major and one restore into a fresh cluster of
the new one. Keep a copy of the old volume until the restored deployment has been
looked at.

```bash
# 1. Quiesce the app before the dump. The database keeps running so the dump can
#    reach it, and nothing can write after this point: the dump and the shutdown
#    are one cut-off, so no committed write falls between them and the restore.
#    Steps 1 to 4 run against the container of the OLD major: do not check out
#    the commit that bumps the image tag until step 5 needs it.
docker compose -f compose.prod.yaml --env-file .env.prod stop app

# 2. Dump, then prove the dump restores.
scripts/backup.sh
scripts/restore-check.sh

# 3. Stop the deployment. The data volume keeps the old cluster.
docker compose -f compose.prod.yaml --env-file .env.prod down

# 4. Copy the volume before anything deletes it. compose.prod.yaml sets the
#    project name `organox-prod`, so the volume is `organox-prod_db_data`.
docker volume create organox-prod_db_data_18
docker run --rm \
  -v organox-prod_db_data:/from \
  -v organox-prod_db_data_18:/to \
  alpine:3 sh -c 'cd /from && cp -a . /to'

# 5. Delete the old volume and rebuild an empty schema on the new major.
#    `down -v` is why step 4 comes first. This is the step that needs the commit
#    bumping the image tag: from here compose.prod.yaml must point at 19. Only
#    `db` and the one-shot `migrate` service run, so the app never comes up
#    against a migrated-but-not-restored schema where a write would be lost by
#    step 6.
docker compose -f compose.prod.yaml --env-file .env.prod down -v
docker compose -f compose.prod.yaml --env-file .env.prod up -d db
docker compose -f compose.prod.yaml --env-file .env.prod run --rm -T migrate

# 6. Restore the dump over the migrated database.
docker compose -f compose.prod.yaml --env-file .env.prod exec -T db \
  pg_restore -U organox -d organox --no-owner --clean --if-exists \
  < ~/organox-backups/organox-YYYY-MM-DD.dump

# 7. Bring the whole deployment up and look at the data (see "Restoring").
docker compose -f compose.prod.yaml --env-file .env.prod up -d

# 8. Only once the deployment looks right, drop the rollback copy.
docker volume rm organox-prod_db_data_18
```

Rolling back between step 5 and step 8 loses whatever was written since step 7,
which is what a rollback means. Re-pin the previous image tag first (revert the
commit that bumped it), then swap the volumes back:

```bash
docker compose -f compose.prod.yaml --env-file .env.prod down -v
docker volume create organox-prod_db_data
docker run --rm \
  -v organox-prod_db_data_18:/from \
  -v organox-prod_db_data:/to \
  alpine:3 sh -c 'cd /from && cp -a . /to'
docker compose -f compose.prod.yaml --env-file .env.prod up -d
```

Development data is disposable and needs no dump: `docker compose down -v`,
`docker compose up -d`, `make migrate`.

The same tag lives in `.github/workflows/ci.yml:96` and
`.github/workflows/e2e.yml:62`: bump it in the same change, or the suites keep
testing the previous major while the deployment runs the new one.

## Proving a backup is real

An archive nobody restored is a hope. `scripts/restore-check.sh` restores the
most recent dump into a throwaway database, compares row counts table by table
against the live database, checks the stock invariant on the restored copy, and
drops the throwaway database — whether the checks pass or fail.

```bash
scripts/restore-check.sh                # the most recent dump
scripts/restore-check.sh path/to.dump   # a specific one
```

It refuses to run if the throwaway database name collides with the live one.

**Run it before you need it.** A backup is proven by a successful restore, not by
a successful dump.

## Scheduling

`scripts/install-timer.sh` writes a systemd **user** timer (Linux only) and enables
lingering so it runs without an open session.

Why a user timer and not a system unit: the backup runs unprivileged as the
operator user who owns `$HOME/organox-backups`, avoiding root-owned dumps and
unnecessary root privileges.

```
OnCalendar=*-*-* 03:00:00
Persistent=true
```

`Persistent=true` recovers a missed run: a machine that was off at 03:00 is
backed up when it comes back.

```bash
systemctl --user list-timers organox-backup.timer
journalctl --user -u organox-backup        # every run, and why it failed
systemctl --user start organox-backup      # run one now
```

A failed run is visible in the journal and exits non-zero. It is not silent.

## Changing the destination

`BACKUP_DIR` is read from the environment or the deployment `.env.prod`. Change it and
reload the timer:

```bash
# 1. Edit BACKUP_DIR in .env.prod, then reinstall the timer so the unit carries it.
scripts/install-timer.sh

# 2. Move the existing dumps, or the new directory starts a fresh policy and the
#    old files are never rotated again.
mv ~/organox-backups/*.dump /mnt/disco2/organox/

# 3. Prove the new location.
scripts/backup.sh && scripts/restore-check.sh
```

Step 2 is manual on purpose: deleting or moving historical backups is a decision
only the operator can make.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `BACKUP_DIR` | `$HOME/organox-backups` | Destination on the host |
| `BACKUP_DAILY_KEEP` | `14` | Daily files retained (minimum 1) |
| `BACKUP_MONTHLY_KEEP` | `12` | Monthly files retained |
| `BACKUP_ON_CALENDAR` | `*-*-* 03:00:00` | systemd timer schedule |
| `COMPOSE_ENV_FILE` | `.env.prod` beside compose | Where compose reads `POSTGRES_PASSWORD` and backup scripts read `BACKUP_*` |

These live in the deployment `.env.prod`, next to `POSTGRES_PASSWORD`, and **not** in
the application's `/settings`. Backup configuration cannot live in the database
it protects: `down -v` would delete the record of how the data was being saved.

A future `/settings` screen will **show** backup status (last run, size, last
verified restore). It will not configure it.
