#!/usr/bin/env bash
#
# Unified browser E2E runner for local development and GitHub Actions.
#
# Creates an ephemeral Postgres database on the running Postgres instance,
# runs migrations and seeds a throwaway owner account, boots the compiled
# `organox` server on a dedicated port (default 3001 so it does not collide
# with `make dev` on 3000), runs `@playwright/test` specs and legacy `.cjs`
# probes, and tears down both the server and the database on exit.
#
# Usage:
#   scripts/e2e.sh               # run all specs and probes
#   scripts/e2e.sh drawer        # run a single probe or spec (with or without extension)
#   PROBE_INPUT=smoke scripts/e2e.sh

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:-${PROBE_INPUT:-}}"
LOG_DIR="$REPO_ROOT/probe-logs"
SERVER_PID=""
E2E_DB="organox_e2e_$$"
DB_CREATED=0

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

group_start() {
    if [ -n "${GITHUB_ACTIONS:-}" ]; then
        printf '::group::%s\n' "$1"
    else
        printf '\n==> %s\n' "$1"
    fi
}

group_end() {
    if [ -n "${GITHUB_ACTIONS:-}" ]; then
        printf '::endgroup::\n'
    fi
}

emit_error() {
    if [ -n "${GITHUB_ACTIONS:-}" ]; then
        printf '::error::%s\n' "$1"
    else
        printf 'error: %s\n' "$1" >&2
    fi
}

# Load `.env` only when DATABASE_URL is not already provided (e.g. local runs).
if [ -z "${DATABASE_URL:-}" ] && [ -f "$REPO_ROOT/.env" ]; then
    set -a
    # shellcheck disable=SC1091
    source "$REPO_ROOT/.env"
    set +a
fi

BASE_DATABASE_URL="${DATABASE_URL:-postgres://organox:organox_dev_password@localhost:5432/organox}"
BASE_DB_PREFIX="${BASE_DATABASE_URL%/*}"
ADMIN_DATABASE_URL="${BASE_DB_PREFIX}/postgres"
E2E_DATABASE_URL="${BASE_DB_PREFIX}/${E2E_DB}"

# Guard rail: never drop or overwrite the development database.
case "$E2E_DB" in
    organox_e2e_*) ;;
    *) die "refusing to use unexpected ephemeral database name: $E2E_DB" ;;
esac
[ "$E2E_DB" != "organox" ] || die "refusing to use the development database"

# Ensure local Postgres is running when outside GitHub Actions.
if [ -z "${GITHUB_ACTIONS:-}" ]; then
    docker compose -f "$REPO_ROOT/compose.yaml" up -d --wait
fi

run_sql() {
    local sql="$1"
    if command -v psql >/dev/null 2>&1; then
        psql "$ADMIN_DATABASE_URL" -v ON_ERROR_STOP=1 -c "$sql"
    elif docker compose -f "$REPO_ROOT/compose.yaml" ps --status running db >/dev/null 2>&1; then
        docker compose -f "$REPO_ROOT/compose.yaml" exec -T db \
            psql -U "${E2E_PGUSER:-organox}" -d postgres -v ON_ERROR_STOP=1 -c "$sql"
    else
        die "neither host psql nor running compose.yaml db container is available"
    fi
}

cleanup() {
    if [ -n "$SERVER_PID" ]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
        SERVER_PID=""
    fi
    if [ "$DB_CREATED" -eq 1 ]; then
        run_sql "DROP DATABASE IF EXISTS \"${E2E_DB}\" WITH (FORCE)" >/dev/null 2>&1 || true
        DB_CREATED=0
    fi
}
trap cleanup EXIT INT TERM

# Resolve target before building/booting so typos fail fast.
shopt -s nullglob
SPEC_FILES=("$REPO_ROOT"/frontend/e2e/*.spec.ts)
PROBE_FILES=("$REPO_ROOT"/frontend/e2e/*.cjs)
RUN_SETUP_SPEC=0
RUN_SPECS=()
RUN_PROBES=()

if [ -n "$TARGET" ]; then
    base="${TARGET%.spec.ts}"
    base="${base%.cjs}"
    if [ "$base" = "setup" ] && [ -f "$REPO_ROOT/frontend/e2e/setup.spec.ts" ]; then
        RUN_SETUP_SPEC=1
    elif [ -f "$REPO_ROOT/frontend/e2e/${base}.spec.ts" ]; then
        RUN_SPECS=("e2e/${base}.spec.ts")
    elif [ -f "$REPO_ROOT/frontend/e2e/${base}.cjs" ]; then
        RUN_PROBES=("$REPO_ROOT/frontend/e2e/${base}.cjs")
    else
        emit_error "no E2E probe or spec found matching '${TARGET}'"
        exit 1
    fi
else
    for spec in "${SPEC_FILES[@]}"; do
        rel="e2e/$(basename "$spec")"
        if [ "$rel" = "e2e/setup.spec.ts" ]; then
            RUN_SETUP_SPEC=1
        else
            RUN_SPECS+=("$rel")
        fi
    done
    RUN_PROBES=("${PROBE_FILES[@]}")
    if [ "$RUN_SETUP_SPEC" -eq 0 ] && [ ${#RUN_SPECS[@]} -eq 0 ] && [ ${#RUN_PROBES[@]} -eq 0 ]; then
        emit_error "no E2E specs or probes found under frontend/e2e"
        exit 1
    fi
fi

# Create ephemeral DB.
run_sql "CREATE DATABASE \"${E2E_DB}\"" >/dev/null
DB_CREATED=1

E2E_PORT="${E2E_PORT:-3001}"
export DATABASE_URL="$E2E_DATABASE_URL"
export SQLX_OFFLINE="${SQLX_OFFLINE:-true}"
export APP_COOKIE_SECURE="false"
export APP_BIND_ADDR="127.0.0.1:${E2E_PORT}"
export APP_FRONTEND_DIR="frontend/build"
export E2E_BASE="http://localhost:${E2E_PORT}"
export E2E_USERNAME="${E2E_USERNAME:-owner}"
export E2E_DISPLAY_NAME="${E2E_DISPLAY_NAME:-Store Owner}"
export E2E_PASSWORD="${E2E_PASSWORD:-probe-owner-password}"

if [ "${E2E_SKIP_FRONTEND_BUILD:-0}" != "1" ]; then
    npm --prefix "$REPO_ROOT/frontend" run build
fi

# Migrate before building the app for the same reason as in dev.sh: the sqlx
# macros prepare their queries against the live database, and the ephemeral
# database is empty until the migrate binary runs.
SQLX_OFFLINE=true cargo build --quiet --manifest-path "$REPO_ROOT/Cargo.toml" --bin migrate
"$REPO_ROOT/target/debug/migrate" >/dev/null

cargo build --quiet --manifest-path "$REPO_ROOT/Cargo.toml" \
    --bin create-user --bin organox

# When setup.spec.ts is scheduled, leave the database unseeded so the spec
# exercises first-run /setup to create $E2E_USERNAME. Otherwise seed immediately.
if [ "$RUN_SETUP_SPEC" -eq 0 ]; then
    printf '%s' "$E2E_PASSWORD" | "$REPO_ROOT/target/debug/create-user" \
        --username "$E2E_USERNAME" --display-name "$E2E_DISPLAY_NAME" --role owner --password-stdin --upsert >/dev/null
fi

mkdir -p "$LOG_DIR"
(cd "$REPO_ROOT" && exec ./target/debug/organox > "$LOG_DIR/server.log" 2>&1) &
SERVER_PID=$!

ready=0
for _ in $(seq 1 60); do
    if curl -sf -o /dev/null "http://127.0.0.1:${E2E_PORT}/readyz"; then
        ready=1
        break
    fi
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        emit_error "the server exited during startup"
        tail -50 "$LOG_DIR/server.log" >&2 || true
        exit 1
    fi
    sleep 0.5
done

if [ "$ready" -ne 1 ]; then
    emit_error "the server never answered on http://127.0.0.1:${E2E_PORT}/readyz"
    tail -50 "$LOG_DIR/server.log" >&2 || true
    exit 1
fi

failed=()

if [ "$RUN_SETUP_SPEC" -eq 1 ]; then
    group_start "setup"
    if (cd "$REPO_ROOT/frontend" && npx playwright test e2e/setup.spec.ts) 2>&1 | tee "$LOG_DIR/setup.log"; then
        say "✔ setup"
    else
        emit_error "setup failed"
        failed+=("setup")
        # Ensure subsequent specs/probes still have the expected owner account.
        printf '%s' "$E2E_PASSWORD" | "$REPO_ROOT/target/debug/create-user" \
            --username "$E2E_USERNAME" --display-name "$E2E_DISPLAY_NAME" --role owner --password-stdin --upsert >/dev/null || true
    fi
    group_end
fi

if [ ${#RUN_SPECS[@]} -gt 0 ]; then
    group_start "playwright-specs"
    if (cd "$REPO_ROOT/frontend" && npx playwright test "${RUN_SPECS[@]}") 2>&1 | tee "$LOG_DIR/playwright.log"; then
        say "✔ playwright specs"
    else
        emit_error "playwright specs failed"
        failed+=("playwright-specs")
    fi
    group_end
fi

for probe in "${RUN_PROBES[@]}"; do
    name="$(basename "$probe" .cjs)"
    group_start "$name"
    if node "$probe" 2>&1 | tee "$LOG_DIR/$name.log"; then
        say "✔ $name"
    else
        emit_error "$name failed"
        failed+=("$name")
    fi
    group_end
done

if [ ${#failed[@]} -gt 0 ]; then
    emit_error "${#failed[@]} E2E suite(s) failed: ${failed[*]}"
    exit 1
fi

say "all requested E2E checks passed"
