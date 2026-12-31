---
title: API contract
owner: TBD
sources:
  - README.md
  - openapi.json
  - frontend/src/lib/api/schema.d.ts
  - src/openapi.rs
  - src/bin/openapi.rs
  - src/routes.rs
  - src/error.rs
  - src/auth/extract.rs
  - src/auth/model.rs
  - src/auth/handlers.rs
  - src/config.rs
  - src/money.rs
  - src/sales/repository.rs
  - src/catalog/validation.rs
  - compose.prod.yaml
  - Makefile
  - migrations/0001_init.sql
  - migrations/0015_stock_adjustments_enum.sql
  - migrations/0016_stock_adjustments.sql
  - migrations/0017_stock_movements_require_source.sql
  - src/stock_adjustments/**
  - .github/workflows/ci.yml
verified: 13ca126
status: current
---

# API contract

## The contract files are generated; this page is not

The contract is the Rust code. `openapi.json` at the repository root and
`frontend/src/lib/api/schema.d.ts` are both build outputs; editing either by
hand is overwritten on the next run and rejected by CI.

Regenerate both with one command:

```bash
make fe-schema
```

which is exactly (`Makefile:76-78`):

```bash
cargo run --quiet --bin openapi > openapi.json
npm --prefix frontend run prepare-schema
```

The first line prints the spec from `organox::openapi::spec()` to stdout
(`src/bin/openapi.rs:1-16`); the second generates the TypeScript client types
from that file. The spec's `info.title` is `organox` and its `info.version` is
the crate version, so it tracks `Cargo.toml` automatically
(`src/openapi.rs:50-53`).

CI fails when either file is stale: the `generated` job runs `make fe-schema`
and then fails on any diff in those two paths
(`.github/workflows/ci.yml:194-206`).

**Never copy the spec into this document.** Read `openapi.json`, or run the app
with docs enabled and open Swagger UI.

## Where the contract is served

| Surface | Condition | Source |
|---|---|---|
| `/api/v1/openapi.json` | Only when `APP_ENABLE_DOCS=true` | `src/routes.rs:199-205`, `src/config.rs:92` |
| `/api/v1/docs` (Swagger UI) | Same flag | `src/routes.rs:199-205` |
| `openapi.json` at the repository root | Always, committed | `Makefile:76-78` |

`APP_ENABLE_DOCS` defaults to `false` in code and in the production compose
environment, so a deployment does not publish its API surface unless someone
turns it on (`src/config.rs:92`, `compose.prod.yaml:28-30`).

## Shape of the API

The generated contract groups its operations under 19 tags: `auth`, `settings`,
`business_profile`, `catalog`, `expenses`, `customers`, `customer_accounts`,
`debit_notes`, `sales`, `payments`, `payroll`, `credit_notes`, `suppliers`,
`supplier_accounts`, `purchases`, `purchase_orders`, `purchase_returns`,
`stock_adjustments` and `ledger` (`src/openapi.rs`, `openapi.json`).

### Base path and health endpoints

Everything is under `/api/v1`, from day one — versioning later breaks clients,
versioning now is free (`src/routes.rs:1-2`, `src/routes.rs:64-69`). Two routes
sit outside the version prefix:

- `GET /healthz` → `204 No Content`, never touches the database.
- `GET /readyz` → `204` when `SELECT 1` succeeds, `503` otherwise.

(`src/routes.rs:65-66`, `src/routes.rs:227-240`.)

Any unmatched path under `/api` returns a JSON `404`, never `index.html`; every
other unmatched path returns the SPA
(`src/routes.rs:175-193`).

### Authentication is a cookie session

There is no bearer token and no API key. A client authenticates by posting
credentials to `/api/v1/auth/login` and keeping the cookie:

| Cookie attribute | Value | Source |
|---|---|---|
| Name | `session` | `src/auth/extract.rs:20` |
| `HttpOnly` | yes | `src/auth/extract.rs:30` |
| `SameSite` | `Strict` | `src/auth/extract.rs:35` |
| `Path` | `/` | `src/auth/extract.rs:36` |
| `Secure` | from `APP_COOKIE_SECURE`, default `true` | `src/auth/extract.rs:31`, `src/config.rs:91` |
| `Expires` | the exact database expiry | `src/auth/extract.rs:37-40` |

`SameSite=Strict` is what removes the need for a CSRF token, and it is why the
API and the SPA must share one origin (`src/auth/extract.rs:32-34`,
`README.md:5`). Documenting the flow with `curl`:

```bash
curl -c jar.txt -X POST http://localhost:3000/api/v1/auth/login \
  -H 'content-type: application/json' \
  -d '{"username":"owner","password":"..."}'
curl -b jar.txt http://localhost:3000/api/v1/auth/me
```

(`README.md:74-79`.)

### Errors are RFC 7807 problem documents

Every error crossing the HTTP boundary becomes `application/problem+json` with
exactly four members: `type` (`"about:blank"`), `title`, `status` (also the HTTP
status), and `detail` (`src/error.rs:154-170`).

| Status | When | Source |
|---|---|---|
| `400 Bad Request` | Malformed input the extractor could not parse | `src/error.rs:111` |
| `401 Unauthorized` | No session, expired session, or bad credentials | `src/error.rs:90-94`, `src/auth/extract.rs:132-141` |
| `403 Forbidden` | The role cannot perform this action | `src/error.rs:95-99`, `src/auth/model.rs:65-84` |
| `404 Not Found` | Unknown resource, and any unknown route under `/api` | `src/error.rs:101-105`, `src/routes.rs:181-184` |
| `409 Conflict` | Duplicate, stale, or idempotency-key payload mismatch | `src/error.rs:100` |
| `413 Payload Too Large` | Body over the route's cap (1 MiB, or 16 KiB on auth routes) | `src/error.rs:122-126`, `src/routes.rs:83` |
| `415 Unsupported Media Type` | Wrong `Content-Type` | `src/error.rs:112-116` |
| `422 Unprocessable Entity` | Business validation, including out-of-range decimals | `src/error.rs:117-121` |
| `429 Too Many Requests` | Account lockout or per-IP throttle, with `Retry-After` | `src/error.rs:106-110`, `src/error.rs:175-183` |
| `503 Service Unavailable` | The database is not responding | `src/error.rs:134-138` |
| `504 Gateway Timeout` | The 30 s request timeout elapsed | `src/error.rs:127-131`, `src/routes.rs:28` |

`openapi.json` declares `Set-Cookie` on login, setup and password responses and
`Retry-After` on 429 responses.

`413` and `504` produced by the router's middleware are rewritten into the same
problem shape by `map_middleware_errors`, and the `404` for an undeclared route
under `/api` is emitted directly as a problem document by the SPA fallback, so a
client never has to parse HTML from an error path (`src/routes.rs:135-151`,
`:181-184`).

### Payload conventions

- **Decimals are strings, never floats** — `"1500.50"`, so JavaScript cannot
  lose precision (`README.md:70`, `src/openapi.rs:62-63`).
- **Money and quantity are rejected, not rounded** when they carry more digits
  than the column holds (`src/money.rs:3-11`, `src/sales/repository.rs:53-85`,
  `src/catalog/validation.rs:218-225`).
- **Ids are UUIDs** in path and body (`migrations/0001_init.sql:565`).
- **Timestamps are RFC 3339 `date-time` values**, declared as such in the
generated spec and matching the `timestamp with time zone` columns
  (`openapi.json`, `migrations/0001_init.sql:572`).

## Open questions

- **Is the API a supported public contract for third parties?** Only the SPA
  consumes it today; no versioning or deprecation policy is written down.
  TBD (owner: product owner).
- **Should `APP_ENABLE_DOCS` be on in production?** It defaults to `false`
  (`compose.prod.yaml:28-30`) and no decision record exists.
  TBD (owner: security owner).
- **Is there a rate limit outside the login routes?** No: only `/setup`,
  `/auth/login` and `/auth/password` are throttled
  (`src/auth/handlers.rs:32-43`). TBD (owner: engineering lead).
- **Is a machine client (integration, import script) planned?** Nothing in
  `src/auth/` supports token auth. TBD (owner: product owner).
