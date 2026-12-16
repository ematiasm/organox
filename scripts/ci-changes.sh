#!/usr/bin/env bash
set -euo pipefail

# Classify changed paths into the three CI job groups. Fail-safe: unknown
# paths, a non-pull-request event, a missing merge parent, or an empty diff
# enables every job. `--from-stdin` reads newline-separated paths directly so
# the classification rules are deterministic to test.

rust=false
frontend=false
generated=false

fail_safe_all() {
  rust=true
  frontend=true
  generated=true
}

classify() {
  local path="$1"
  case "$path" in
    docs/*|odd/*|design/*|.github/ISSUE_TEMPLATE/*|.github/PULL_REQUEST_TEMPLATE.md|*.md)
      ;;
    .github/workflows/ci.yml|scripts/ci-changes.sh)
      rust=true
      frontend=true
      generated=true
      ;;
    frontend/package.json|frontend/package-lock.json|frontend/src/lib/api/schema.d.ts)
      frontend=true
      generated=true
      ;;
    frontend/*)
      frontend=true
      ;;
    *)
      rust=true
      generated=true
      ;;
  esac
}

classify_stream() {
  local path
  local seen=false
  while IFS= read -r path || [ -n "$path" ]; do
    if [ -z "$path" ]; then
      continue
    fi
    seen=true
    classify "$path"
  done
  if [ "$seen" = false ]; then
    fail_safe_all
  fi
}

if [ "${1:-}" = "--from-stdin" ]; then
  classify_stream
else
  if [ "${GITHUB_EVENT_NAME:-}" != "pull_request" ]; then
    fail_safe_all
  elif ! git rev-parse --verify -q HEAD^2 >/dev/null; then
    fail_safe_all
  elif ! diff_output=$(git -c core.quotepath=false diff --no-renames --name-only HEAD^1 HEAD); then
    fail_safe_all
  elif [ -z "$diff_output" ]; then
    fail_safe_all
  else
    classify_stream <<<"$diff_output"
  fi
fi

printf 'rust=%s\nfrontend=%s\ngenerated=%s\n' "$rust" "$frontend" "$generated"
