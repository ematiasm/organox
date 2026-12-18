---
title: Non-functional requirements
owner: TBD
sources:
  - src/routes.rs
  - src/config.rs
  - src/db.rs
  - src/error.rs
  - src/auth/model.rs
  - src/auth/cleanup.rs
  - src/auth/handlers.rs
  - src/auth/service.rs
  - src/ratelimit/ip.rs
  - src/main.rs
  - compose.prod.yaml
  - scripts/backup.sh
  - scripts/install-timer.sh
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Non-functional requirements

This document records only constants the code actually holds. Anything the
repository does not decide is `TBD` with an owner, never a guess.

## Timeouts and size limits

| Constant | Value | Where |
|---|---|---|
| Per-request HTTP timeout | 30 s, answered as `504 Gateway Timeout` | `src/routes.rs:28`, `src/routes.rs:79-82` |
| Global request body cap | 1 MiB (1 048 576 bytes) | `src/routes.rs:31` |
| Auth and user-management body cap | 16 KiB | `src/routes.rs:35`, `src/auth/handlers.rs:53-55` |
| Database pool acquire timeout | 5 s | `src/db.rs:15` |
| Database pool size | 5 connections by default, `APP_DB_MAX_CONNECTIONS` overrides it | `src/db.rs:11`, `src/config.rs:72-75` |
| Graceful shutdown wait | No fixed budget: it waits for `SIGINT`/`SIGTERM`, then finishes in-flight requests | `src/main.rs:105-125`, `src/main.rs:128-154` |

Two deliberate choices around the timeout: `504` is used instead of `408`
because a browser may auto-retry `408` on a non-idempotent `POST`, and Axum's
implicit 2 MiB extractor limit is disabled so `RequestBodyLimitLayer` is the
single source of truth (`src/routes.rs:73-83`).

Every response, including middleware rejections and errors, carries
`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
`Content-Security-Policy: frame-ancestors 'none'` and `Referrer-Policy:
no-referrer`; `Strict-Transport-Security: max-age=31536000` is added only when
`APP_COOKIE_SECURE=true` (`src/routes.rs:102-130`).

## Concurrency and rate limiting

| Limit | Value | Where |
|---|---|---|
| Failed logins per account before lockout | 5 (`APP_LOGIN_MAX_FAILURES`) | `src/config.rs:93` |
| Lockout duration | 5 minutes (`APP_LOGIN_BLOCK_MINUTES`) | `src/config.rs:94` |
| Account counting window | 15 minutes, fixed in code | `src/config.rs:54` |
| Login attempts per IP | 30 per minute (`APP_LOGIN_IP_MAX_PER_MINUTE`) | `src/config.rs:95`, `src/config.rs:62` |
| Per-IP burst allowance | 10 | `src/config.rs:63` |
| IP buckets held in memory | 100 000 | `src/ratelimit/ip.rs:29` |
| IP bucket key | IPv4 stays `/32`; IPv4-mapped IPv6 unwraps to IPv4; other IPv6 masks to `/64` | `src/ratelimit/ip.rs:31-52` |

The per-IP limiter is applied only to the credential-checking and
account-creation routes (`/setup`, `/auth/login`, `/auth/password`), never to the
whole API (`src/auth/handlers.rs:32-43`).

Concurrency has exactly one bulkhead: `MAX_CONCURRENT_HASHES = 4`, a semaphore
bounding concurrent Argon2id evaluations per process so a burst of logins cannot
exhaust memory or the blocking pool (`src/auth/service.rs:15-21`). No other
request-concurrency cap, queue or bulkhead exists; the rest is bounded
indirectly by the database pool size (`src/db.rs:11-25`).

## Sessions and data retention

| Item | Value | Where |
|---|---|---|
| Session lifetime, sliding | 7 days | `src/auth/model.rs:157` |
| Absolute session lifetime | 30 days, even if used every day | `src/auth/model.rs:162` |
| Minimum extension before sliding | 1 hour (avoids a DB update and `Set-Cookie` per request) | `src/auth/model.rs:167` |
| Expired-session and attempt purge cadence | Every 3600 s, plus one pass at startup | `src/auth/cleanup.rs:17`, `src/auth/cleanup.rs:74-107` |
| `login_attempts` retention | At least 24 h, and always longer than `window + block_duration` | `src/auth/cleanup.rs:20`, `src/auth/cleanup.rs:22-26` |
| Backup dumps kept | 14 daily, 12 monthly (env-overridable) | `scripts/backup.sh:29-30` |
| Backup schedule | Daily at 03:00 by systemd user timer | `scripts/install-timer.sh:21` |
| Container log rotation | 10 MB per file, 5 files per container | `compose.prod.yaml:10-14` |

Business records (sales, purchases, stock and the unified double-entry ledger)
have **no retention policy** in code: the append-only triggers exist precisely
so nothing is deleted (`migrations/0001_init.sql:1934-1944`,
`migrations/0001_init.sql:2095-2098`, `migrations/0001_init.sql:2523-2537`).

## Health and observability

| Probe / signal | Behaviour | Where |
|---|---|---|
| `GET /healthz` | `204 No Content`; never touches the database. Failure means restart the process | `src/routes.rs:227-231` |
| `GET /readyz` | `SELECT 1` against the pool; `204` or `503`. Failure means take it out of rotation, not restart | `src/routes.rs:233-240`, `src/db.rs:31-34` |
| `app` container healthcheck | `curl -fsS http://127.0.0.1:3000/readyz`, every 10 s, 3 s timeout, 5 retries, 10 s start period | `compose.prod.yaml:93-98` |
| `db` container healthcheck | `pg_isready`, every 5 s, 3 s timeout, 10 retries | `compose.prod.yaml:57-61` |
| Request tracing | `tower-http` trace layer at `INFO`; the request id is generated and returned in the response, but the span records no headers, so the id is not in the log line | `src/routes.rs:91-99` |
| 5xx logging | Logged at `error` with details; 4xx at `info` without internal details | `src/error.rs:146-152` |

## Explicitly unknown targets

The repository states none of the following. Every number here is
`TBD (owner: …)`; do not fill one in without a recorded decision.

| Target | Status |
|---|---|
| Service level objectives (availability, error budget) | TBD (owner: operations) |
| Availability target (e.g. "during business hours") | TBD (owner: operations) |
| Latency budget per endpoint or percentile | TBD (owner: engineering lead) |
| Supported scale (products, customers, sales per day, concurrent cashiers) | TBD (owner: product owner) |
| Database size and disk sizing | TBD (owner: operations) |
| RPO (acceptable data loss window) | TBD (owner: operations) |
| RTO (acceptable restore duration) | TBD (owner: operations) |
| Legal retention period for sales and tax records | TBD (owner: business owner) |
| Maximum acceptable backup age verified by restore | TBD (owner: operations) |
| Outage communication and escalation path | TBD (owner: operations) |

## Open questions

- **What load is one deployment expected to carry?** The code ships a 5-connection
  pool by default and calls that "deliberately small", deferring the number to
  measurement (`src/db.rs:8-11`). Nobody has recorded the measurement.
  TBD (owner: engineering lead).
- **Is plain HTTP acceptable in production?** `APP_COOKIE_SECURE` defaults to
  `true` in code and `false` in the production compose environment, so the
  shipped deployment runs without `Secure` on the cookie
  (`src/config.rs:32-34`, `compose.prod.yaml:23-27`). That is a risk decision
  nobody has written down. TBD (owner: security owner).
- **What is the backup story beyond the single host?** Offsite copy is
  unimplemented and stated as such (`docs/backup.md:41-43`).
  TBD (owner: operations).
- **Is there any alerting?** The probes exist; nothing watches them besides the
  container healthcheck. TBD (owner: operations).
- **What is the retention period for `sessions` and `login_attempts` in a legal
  sense?** Only the technical purge windows above are defined.
  TBD (owner: security owner).
