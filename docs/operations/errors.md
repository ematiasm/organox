---
title: Error catalog
owner: TBD
sources:
  - src/error.rs
  - src/extract.rs
  - src/routes.rs
  - src/auth/handlers.rs
  - src/auth/extract.rs
  - src/auth/service.rs
  - src/settings/handlers.rs
  - src/business_profile/handlers.rs
  - src/business_profile/service.rs
  - src/ledger/handlers.rs
  - src/catalog/handlers.rs
  - src/stock_adjustments/handlers.rs
  - src/sales/handlers.rs
  - src/purchases/handlers.rs
  - src/purchase_returns/handlers.rs
  - src/credit_notes/handlers.rs
  - src/customers/handlers.rs
  - src/suppliers/handlers.rs
  - src/customer_accounts/handlers.rs
  - src/supplier_accounts/handlers.rs
  - src/payments/handlers.rs
  - src/ratelimit/middleware.rs
  - src/ratelimit/account.rs
  - src/ratelimit/ip.rs
  - src/config.rs
  - tests/http_errors.rs
  - tests/http_limits.rs
  - tests/security.rs
  - tests/health.rs
  - frontend/src/lib/api/errors.ts
  - compose.prod.yaml
  - src/db.rs
  - tests/ratelimit.rs
verified: 13ca126
status: current
---

# Error catalog

Every error that crosses the HTTP boundary passes through one type,
`AppError`, and one response builder (`src/error.rs:13-55`, `:82-187`). There
are thirteen variants.

## The contract

- **The status code is the contract.** `type` is always the literal string
  `about:blank` (`src/error.rs:154-159`), so it distinguishes nothing. Clients
  branch on `status`.
- **The body is `application/problem+json`** (RFC 7807), set explicitly on every
  response (`src/error.rs:161-173`). A client can therefore tell an error body
  from a normal one by `Content-Type`.
- **`detail` is human text, not a machine code.** For nine variants it is a fixed
  English sentence; for `Conflict`, `BadRequest`, `UnsupportedMediaType`, and
  `Validation` it is the domain or framework message and can change with any
  wording change. The frontend displays it as-is and otherwise branches on
  `status` (`frontend/src/lib/api/errors.ts:15-29`). Do not parse it.
- **Internal detail is logged, never serialized.** For `DatabaseUnavailable` and
  `Internal`, the `sqlx` message — which "may contain a host, user or
  infrastructure details" (`src/error.rs:132-133`) — goes to the log and a fixed
  sentence goes to the client (`src/error.rs:134-143`). 5xx are logged at ERROR
  with the detail, 4xx at INFO with the status only (`src/error.rs:146-152`).
  Two `409` paths also log their database error separately: the quantity-rule
  backstop (`src/error.rs:72-80`) and a business-profile lock timeout
  (`src/business_profile/handlers.rs:415-420`).
- **`429` carries `Retry-After`.** The header is inserted only for
  `TooManyRequests` (`src/error.rs:175-183`) and holds whole seconds from
  `retry_after_secs`.

All of the above is asserted, not just documented: the `about:blank` +
`application/problem+json` shape in `tests/http_errors.rs:14-43` and
`tests/http_limits.rs:17-35` (their security headers are asserted separately in
`tests/security.rs:126-240`).

## The thirteen variants

| Variant | Status | Title | When raised | Client action |
|---|---|---|---|---|
| `Config(String)` | `500` | `Configuration Error` | Only from the startup loader (`src/config.rs`), i.e. before any request is served. Detail is the fixed sentence "The server is misconfigured." (`src/error.rs:85-89`) | None available: the process should not be serving. Treat as a deployment failure and read the process log. |
| `Unauthorized` | `401` | `Unauthorized` | No `session` cookie, or a cookie whose hash has no live row (`src/auth/extract.rs:132-141`); failed login, including unknown username, wrong password, malformed username, deactivated account, and oversized password (`src/auth/handlers.rs:324`, `:657`; `src/auth/service.rs:632-671`; `docs/auth.md:60-62`, `:68-83`) | Re-authenticate. One identical response for every cause is deliberate: it prevents account enumeration (`docs/auth.md:68-83`). |
| `Forbidden` | `403` | `Forbidden` | A `manager` calling an owner-only capability: user management through `require_user_management` (`src/auth/extract.rs:88-94`, mapped at `src/auth/handlers.rs:660`), settings through `require_settings_management` (`src/auth/extract.rs:97-103`, mapped at `src/settings/handlers.rs:141`), the business profile through `require_business_management` (`src/auth/extract.rs:107-113`, mapped at `src/business_profile/handlers.rs:414`), or the global trial balance through `require_trial_balance_access` (`src/auth/extract.rs:116-122`, `src/ledger/handlers.rs:58`) | Do not retry. Re-authenticating does not help — the role is the obstacle. |
| `Conflict(String)` | `409` | `Conflict` | Duplicate or state conflict across modules: auth username/email already registered, self-deactivation, last active owner, setup already completed (`src/auth/handlers.rs:667-681`). Catalog SKU, barcode, category name, unit conflicts, sync conflicts and quantity rules (`src/catalog/handlers.rs:1646-1692`). Customers/suppliers tax id in use (`src/customers/handlers.rs:350-355`, `src/suppliers/handlers.rs:401-406`). A business-profile lock wait timed out (`src/business_profile/handlers.rs:415-420`). Every document module maps its own "already completed / not editable / insufficient allowance" and quantity-rule conflicts the same way (`src/sales/handlers.rs:571-624`, `src/purchases/handlers.rs:712-756`, `src/purchase_returns/handlers.rs:295-331`, `src/credit_notes/handlers.rs:313-340`, `src/stock_adjustments/handlers.rs`, `src/customer_accounts/handlers.rs:737-743`, `src/supplier_accounts/handlers.rs:741-743`, `src/payments/handlers.rs:511-513`). The database `23514` quantity-rule backstop returns the fixed `QUANTITY_RULE_CONFLICT_MESSAGE` (`src/error.rs:57-80`) | Fix the request: the record already exists or the state does not allow it. `detail` names which. |
| `NotFound` | `404` | `Not Found` | A resource the caller named does not exist, or is not visible (`src/auth/handlers.rs:682`, `src/catalog/handlers.rs:1643`, `:1662`, `src/sales/handlers.rs:561-562`, `src/payments/handlers.rs:510`, `src/credit_notes/handlers.rs:312`, `src/customers/handlers.rs:356`, `src/suppliers/handlers.rs:407`, `src/customer_accounts/handlers.rs:552`, `:736`, `src/supplier_accounts/handlers.rs:554`, `:739`, and the other modules). Also every unknown route under `/api` or `/api/*` (`src/routes.rs:181-184`) | Fix the request (wrong id). Do not retry unchanged. |
| `TooManyRequests { retry_after_secs }` | `429` | `Too Many Requests` | Per-IP limit on `/setup`, `/auth/login`, `/auth/password` (`src/ratelimit/middleware.rs:31-34`); per-account lock after `APP_LOGIN_MAX_FAILURES` failures (`src/auth/handlers.rs:325-337`, mapping at `:661-663`); a locked account on password change (`src/auth/service.rs:498-505`, mapped at `src/auth/handlers.rs:661-663`) | **Retry after `Retry-After` seconds** (`src/error.rs:175-183`). Retrying sooner does **not** extend the lock: `begin_attempt` only writes when no lock is active (`src/ratelimit/account.rs:115-116`), and the per-IP bucket returns before counting a blocked attempt (`src/ratelimit/ip.rs:192-198`). Distinct from `401` on purpose (`src/auth/service.rs:41-46`) and asserted in `tests/ratelimit.rs:132-138`. |
| `BadRequest(String)` | `400` | `Bad Request` | Malformed request syntax, 7 call sites, all in the extractor wrappers: invalid JSON syntax (`src/extract.rs:73`), a path parameter that does not parse, e.g. a non-UUID id (`src/extract.rs:94`), a query parameter that does not parse, e.g. `?limit=not-a-number` (`src/extract.rs:109`), and their catch-alls (`:80`, `:87`, `:100`, `:115`) | Fix the input. Asserted across every module in `tests/http_errors.rs:180-247`. |
| `UnsupportedMediaType(String)` | `415` | `Unsupported Media Type` | A JSON route called without `Content-Type: application/json`, or with another type (`src/extract.rs:74-76`, `:84`) | Fix the input: send `Content-Type: application/json`. |
| `Validation(String)` | `422` | `Validation Error` | Syntactically valid but semantically wrong: a JSON body with the wrong field type or a missing field (`src/extract.rs:72`, `:85`); domain validation in every module (`src/auth/handlers.rs:664-666`, `src/catalog/handlers.rs:1644`, `src/sales/handlers.rs:563-570`, `:581-590`, `:618`, `src/payments/handlers.rs:508-509`, `src/purchases/handlers.rs:717-736`, `:737-753`, `src/settings/handlers.rs:140`, `src/business_profile/handlers.rs:340`, `:353`, `:356`, `:367`, `:413`, `src/customer_accounts/handlers.rs:747`, `src/supplier_accounts/handlers.rs:749`, `src/stock_adjustments/handlers.rs`, and the accounts/returns modules). A logo upload between 512 KiB and the 1 MiB global body cap, or a malformed multipart upload, answers `422` here rather than `413` (`src/business_profile/handlers.rs:340-370`, `src/business_profile/service.rs:40`, `:76-90`); a body over the global 1 MiB cap still hits `413` first | Fix the input. `detail` names the rule. |
| `PayloadTooLarge` | `413` | `Payload Too Large` | Any body over the global 1 MiB cap (`src/routes.rs:31`, `:83`), or over the 16 KiB auth cap (`src/routes.rs:35`, applied in `src/auth/handlers.rs:55`); also a body over the limit discovered while reading, mapped from the extractor (`src/extract.rs:78`, `:83`) and re-normalized from the middleware's bare `413` (`src/routes.rs:148`) | Fix the request: send less. Do not retry unchanged. Asserted in `tests/http_limits.rs:140-158` (declared length) and `tests/security.rs:210-240` (declared and streamed). |
| `GatewayTimeout` | `504` | `Gateway Timeout` | The request exceeded the 30 s timeout (`src/routes.rs:28`, `:76-82`); the middleware's bare `504` is re-normalized here (`src/routes.rs:147`) | Retry. `504` rather than `408` is deliberate so browsers do not auto-retry a non-idempotent POST (`src/routes.rs:76-78`). Asserted in `tests/http_limits.rs:76-137`. |
| `DatabaseUnavailable(String)` | `503` | `Service Unavailable` | **Only** `GET /readyz`, when `SELECT 1` fails (`src/routes.rs:233-240`, `src/db.rs:27-34`) | Retry; this is a liveness signal for the healthcheck, not for a user action. See [runbooks/database-unavailable](runbooks/database-unavailable.md). |
| `Internal(String)` | `500` | `Internal Server Error` | An unexpected failure: a repository error mapped by any module (`src/auth/handlers.rs:683`, `src/catalog/handlers.rs:1694`, `src/sales/handlers.rs:625`, `src/payments/handlers.rs:514`, `src/credit_notes/handlers.rs:341`, `src/customers/handlers.rs:357`, `src/settings/handlers.rs:142-145`, `src/business_profile/handlers.rs:421-424`, `src/ledger/handlers.rs:61-64`, and the rest), a failed SPA read (`src/routes.rs:186-191`), or a framework rejection that is itself a 5xx (`src/extract.rs:79`, `:86`, `:95`, `:98`, `:113`) | Retry once; if it persists, report the `x-request-id` from the **response header**. The log holds the real cause but not that id (`src/routes.rs:91-99`). |

Count: 13 variants — 1 × `500` configuration, 1 × `401`, 1 × `403`, 1 × `409`,
1 × `404`, 1 × `429`, 1 × `400`, 1 × `415`, 1 × `422`, 1 × `413`, 1 × `504`,
1 × `503`, 1 × `500` internal.

## What a database outage looks like from outside

`DatabaseUnavailable` is raised in exactly one place — `/readyz`
(`src/routes.rs:236`). A database that fails during a normal API request does
**not** produce `503`: the module maps its repository error to `Internal`, so the
client sees `500` (e.g. `src/auth/handlers.rs:683`,
`src/catalog/handlers.rs:1694`). The deliberate exceptions are constraint and
lock conflicts mapped to `409` — the quantity-rule `23514` backstop
(`src/error.rs:57-80`) and the business-profile lock timeout
(`src/business_profile/handlers.rs:415-420`). `tests/health.rs:50-73` pins the
`503` for `/readyz` specifically.

> Inferred: a load balancer must therefore rely on `/readyz` (which the
> production healthcheck does, `compose.prod.yaml:93-98`) rather than on the
> status of ordinary requests to detect a database outage.

## Response headers on an error

Every error response also carries the baseline security headers, because they
are applied by an outer layer that wraps errors and middleware rejections alike
(`src/routes.rs:84-87`, `:108-130`; asserted for `204`, `401`, `404` and `413`
in `tests/security.rs:127-240`), plus `x-request-id`
(`src/routes.rs:98-99`; asserted for `504` in `tests/http_limits.rs:115-118`).

## Open questions

- Should a database failure during a normal request return `503` instead of
  `500`, now that the two are distinguishable in `src/error.rs`? The mapping is
  per-module today (e.g. `src/auth/handlers.rs:683`). `TBD (owner: …)`
- Should `detail` carry a stable machine-readable code so the frontend stops
  matching on prose? Nothing today promises stable text. `TBD (owner: …)`
