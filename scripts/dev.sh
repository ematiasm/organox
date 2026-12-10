#!/usr/bin/env bash
#
# Single-terminal development launcher for organox.
#
# Starts Postgres (waiting for its healthcheck), applies pending migrations as
# a one-shot step (the `organox` server binary never migrates on startup), and
# runs the Rust backend (:3000) together with Vite HMR (:5173). Ctrl-C shuts
# both processes down cleanly.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BACKEND_PID=""
FRONTEND_PID=""

die() { printf 'error: %s\n' "$*" >&2; exit 1; }

[ -f "$REPO_ROOT/.env" ] || die "missing .env — run: cp .env.example .env"
[ -d "$REPO_ROOT/frontend/node_modules" ] || die "missing frontend/node_modules — run: npm --prefix frontend install"

set -a
# shellcheck disable=SC1091
source "$REPO_ROOT/.env"
set +a

docker compose -f "$REPO_ROOT/compose.yaml" up -d --wait

# Migrate before the full build. The app's sqlx macros prepare their queries
# against the live database, so a migration that adds the schema those queries
# read has to land before the first compile — otherwise the build fails and the
# migration never runs. The committed offline cache (`make prepare`) is what lets
# the migrate binary itself compile before its own migration ran.
SQLX_OFFLINE=true cargo build --quiet --manifest-path "$REPO_ROOT/Cargo.toml" --bin migrate
"$REPO_ROOT/target/debug/migrate"
cargo build --quiet --manifest-path "$REPO_ROOT/Cargo.toml" --bin organox

cleanup() {
    trap - INT TERM EXIT
    if [ -n "$BACKEND_PID" ]; then
        kill "$BACKEND_PID" 2>/dev/null || true
    fi
    if [ -n "$FRONTEND_PID" ]; then
        kill "$FRONTEND_PID" 2>/dev/null || true
    fi
    wait "$BACKEND_PID" "$FRONTEND_PID" 2>/dev/null || true
}
trap cleanup INT TERM EXIT

printf 'Backend on http://localhost:3000, frontend on http://localhost:5173 (proxy /api)\n'

(cd "$REPO_ROOT" && exec ./target/debug/organox) &
BACKEND_PID=$!

npm --prefix "$REPO_ROOT/frontend" run dev &
FRONTEND_PID=$!

wait -n "$BACKEND_PID" "$FRONTEND_PID"
