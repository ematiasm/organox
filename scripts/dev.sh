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

cargo build --quiet --manifest-path "$REPO_ROOT/Cargo.toml" --bin migrate --bin organox
"$REPO_ROOT/target/debug/migrate"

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
