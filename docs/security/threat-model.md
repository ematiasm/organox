---
title: Threat model
owner: TBD
sources:
  - README.md
  - src/routes.rs
  - src/auth/extract.rs
  - src/auth/model.rs
  - src/auth/token.rs
  - src/auth/password.rs
  - src/auth/handlers.rs
  - src/auth/service.rs
  - src/auth/repository.rs
  - src/ratelimit/ip.rs
  - src/ratelimit/account.rs
  - src/ratelimit/middleware.rs
  - src/db.rs
  - src/error.rs
  - src/main.rs
  - src/extract.rs
  - src/config.rs
  - src/settings/handlers.rs
  - src/settings/service.rs
  - src/business_profile/handlers.rs
  - src/business_profile/service.rs
  - src/ledger/handlers.rs
  - src/bin/migrate.rs
  - src/credit_notes/repository.rs
  - src/purchase_returns/repository.rs
  - scripts/install-timer.sh
  - scripts/backup.sh
  - scripts/restore-check.sh
  - compose.prod.yaml
  - Dockerfile
  - .github/workflows/ci.yml
  - migrations/0001_init.sql
  - tests/security.rs
  - rust-toolchain.toml
verified: f53bfa9
status: current
---

# Threat model

STRIDE per trust boundary, for the deployment `compose.prod.yaml` describes: a
single host running Postgres and one application container, reachable over a
LAN or a tailnet, over plain HTTP by default (`compose.prod.yaml:23-27`).

Every scenario names the code it runs through. Controls are only listed when
they exist in the repository. A threat with no control says so explicitly and
carries an open question.

The audience is the person operating one deployment, not a public SaaS: the
threats that matter most are the ones reachable by someone already on the LAN,
by a stolen laptop holding a session cookie, and by an accidental `down -v`.

## Boundaries

```mermaid
flowchart LR
    client["Browser on LAN / tailnet"]
    host["Host operator"]
    subgraph proc["organox process :3000"]
        http["Axum listener + layer stack"]
        anon["Unauthenticated routes"]
        auth["AuthUser-gated routes"]
        owner["Owner-only routes"]
        spa["SPA static fallback"]
    end
    db[("Postgres :5432, no published port")]
    backups["BACKUP_DIR on host, mode 0600"]

    client -->|"HTTP, session cookie"| http
    http --> anon
    http --> auth
    http --> owner
    http --> spa
    auth -->|"role owner required"| owner
    anon --> db
    auth --> db
    owner --> db
    host -->|"scripts/backup.sh"| db
    db -->|"pg_dump over unix socket"| backups
```

| # | Boundary | Where it is in the code |
|---|---|---|
| B1 | Network → Axum listener | Layer stack in `src/routes.rs:60-100`; published port `compose.prod.yaml:84-86` |
| B2 | Browser ↔ API (session cookie) | `src/auth/extract.rs:24-42`, `:125-152` |
| B3 | App → Postgres | `src/db.rs:17-25`; `compose.prod.yaml:20`, `:62-63` |
| B4 | Host → backup directory | `scripts/backup.sh`, `scripts/restore-check.sh` |
| B5 | Unauthenticated surface vs `AuthUser`-gated surface | `src/routes.rs:65-71`, `src/auth/extract.rs:125-152` |
| B6 | Authenticated → owner-only capability | `src/auth/model.rs:59-84`, `src/auth/extract.rs:88-122` |

## B1 — Network to Axum

Reachable by anything that can route to `:3003` on the host, which is the whole
LAN unless a firewall says otherwise (`compose.prod.yaml:84-86`: "The host
firewall decides who may reach this port"). The listener itself has no
transport authentication and, by default, no TLS.

Applied to every request: a 30 s timeout answered as `504`
(`src/routes.rs:28`, `:79-82`), a 1 MiB body cap (`src/routes.rs:31`, `:83`),
security headers (`src/routes.rs:108-130`), and an `x-request-id`
echoed in the response (`src/routes.rs:98-99`) — the value never reaches the
log, because the span records no headers. Middleware rejections are normalized
into RFC 7807: `504` and `413` by `map_middleware_errors` (`src/routes.rs:135-151`),
`400` by the extractor wrappers (`src/extract.rs:70-119`), and `404` for an
undeclared `/api` route by the SPA fallback (`src/routes.rs:181-184`).

The business-logo upload route is a multipart body under the same global 1 MiB
cap. Its handler streams the `logo` field and stops as soon as the running
total passes `MAX_LOGO_BYTES` = 512 KiB (`src/business_profile/handlers.rs:345-360`,
`src/business_profile/service.rs:40`, `:76-90`), answering `422` without storing
anything; a declared `Content-Length` over 1 MiB is rejected first with `413`
(`src/routes.rs:83`, `:148`).

| STRIDE | Scenario grounded in the code | Existing control (`path:line`) | Residual risk |
|---|---|---|---|
| **S**poofing | An attacker on the LAN talks to `:3003` directly. There is no client certificate, no mTLS, and no proxy-authentication header the app trusts. | Nothing at the transport level. Credential checking is the only authentication: Argon2id verification (`src/auth/password.rs:51-63`), per-IP limit (`src/ratelimit/middleware.rs:17-37`), per-account lockout (`src/ratelimit/account.rs:73-157`) | Accepted, no control in code. Anyone who can reach the port can attempt logins; the only barrier is password strength plus the two limits. Network placement (LAN/VPN) is the control, and it is outside the code. |
| **S**poofing | A passive listener on the LAN reads the `session` cookie from a plain-HTTP request. Defaults ship plain HTTP: `APP_COOKIE_SECURE` defaults to `false` in compose (`compose.prod.yaml:23-27`) although `src/config.rs:91` defaults it to `true`. | `HttpOnly` + `SameSite=Strict` (`src/auth/extract.rs:24-42`); `Secure` when `APP_COOKIE_SECURE=true` (`src/auth/extract.rs:31`); 30-day absolute cap limits the value of a stolen cookie (`src/auth/model.rs:162`) | Accepted, no control in code. Over plain HTTP the cookie is readable on the wire. Encryption is delegated to the network layer (LAN, WireGuard/tailnet) or to a TLS terminator, neither of which exists in this repository. |
| **T**ampering | A request or response is modified in transit on a plain-HTTP LAN. | None in code; RFC 7807 bodies carry no signature, and there is no request signing. | Accepted, no control in code. |
| **R**epudiation | A user denies making a change. | Attribution exists on ledger rows (`created_by`, e.g. `migrations/0001_init.sql:932-944`), not on HTTP actions. Request logs carry method, path, status and latency (`src/routes.rs:91-99`) but neither the actor nor the request id. | Accepted, no per-action audit trail in code. Open question below. |
| **I**nformation disclosure | Error responses leaking internals: database host, user, constraint names. | `DatabaseUnavailable` and `Internal` serialize fixed text and log the detail instead (`src/error.rs:132-143`, `:146-152`); `Retry-After` is the only extra header on `429` (`src/error.rs:175-183`) | Low. The internal text still reaches the log stream, which is `Confidential` in aggregate (see [data-classification](data-classification.md#logs)). |
| **I**nformation disclosure | Response headers letting another site frame the app and click-jack an owner. | `X-Frame-Options: DENY`, `Content-Security-Policy: frame-ancestors 'none'`, `nosniff`, `Referrer-Policy: no-referrer` on every response including errors (`src/routes.rs:108-130`, asserted in `tests/security.rs:11-41`) | None for framing. The CSP has no `script-src`, so it does not mitigate injected script — see B2. |
| **D**enial of service | A client streams a huge body or holds many slow requests, pinning pool connections and worker tasks. | Global 1 MiB cap and 16 KiB cap on auth routes (`src/routes.rs:31-35`, `:83`, `src/auth/handlers.rs:55`); 30 s timeout returns `504` rather than holding the connection (`src/routes.rs:76-82`); pool acquire timeout 5 s so an exhausted pool fails instead of hanging (`src/db.rs:15`, `:22`); logo upload stops at 512 KiB (`src/business_profile/handlers.rs:345-360`) | Partial. Nothing bounds concurrent TCP connections or total request rate outside the three guarded auth routes (`src/auth/handlers.rs:32-43`). Accepted, no control in code. |
| **D**enial of service | Forcing expensive Argon2id hashes to exhaust CPU/memory. | `MAX_CONCURRENT_HASHES = 4` semaphore with the permit held inside `spawn_blocking` (`src/auth/service.rs:21`, `:812-823`); `MAX_PASSWORD_BYTES` (1024) rejected before hashing (`src/auth/password.rs:52-54`); per-IP limit is in memory so an attack costs no database work (`src/ratelimit/ip.rs:1-19`) | Low for CPU. The per-IP limit is per process, so N replicas give N× the limit and a restart resets it (`src/ratelimit/ip.rs:12-19`). |
| **E**levation | Path traversal or route confusion: a request that looks like an API call is answered with the SPA's `index.html` with status 200, so a client parses HTML as data. | `/api` and `/api/*` with no declared route return a problem+json `404` before the SPA fallback runs (`src/routes.rs:181-184`); the fallback is declared last and after `/api/v1` (`src/routes.rs:64-71`) | None known. |

## B2 — Browser to API (session cookie)

The session is a row in `sessions` keyed by the SHA-256 of a 32-byte CSPRNG
token (`src/auth/token.rs:23-46`); the browser holds only the plaintext, in an
`HttpOnly; SameSite=Strict; Path=/` cookie (`src/auth/extract.rs:24-42`). Every
handler that needs an actor asks for the `AuthUser` extractor, which is the only
way to learn who is calling (`src/auth/extract.rs:1-5`, `:125-152`).

| STRIDE | Scenario grounded in the code | Existing control (`path:line`) | Residual risk |
|---|---|---|---|
| **S**poofing | A stolen cookie is replayed from another machine. | Only the SHA-256 is stored, so a database read does not yield a usable token (`src/auth/token.rs:39-46`, `docs/auth.md:40-45`); logout, password change, reset, and deactivation delete the row (`src/auth/repository.rs:424-447`, `:601-610`); sliding 7-day expiry with a 30-day absolute cap (`src/auth/model.rs:156-167`) | Accepted, no control in code. There is no binding to IP or user agent, so a stolen cookie works from anywhere until it expires. |
| **T**ampering | Cross-site request forgery: another origin makes the browser POST as the user. | `SameSite=Strict` means the cookie is not sent on cross-site requests, which removes the need for a CSRF token (`src/auth/extract.rs:32-35`, `docs/auth.md:91-98`) | None **while the SPA is served from the same origin**, which is how the router is built (`src/routes.rs:71`, `:161-162`) and how production compose is wired (`compose.prod.yaml:1-3`). Moving the frontend to another origin would need `Lax` or `None` plus an explicit CSRF token (`docs/auth.md:100-102`); that change is not in the code. |
| **I**nformation disclosure | Injected script reads the cookie or calls the API as the user. | `HttpOnly` blocks reading the cookie (`src/auth/extract.rs:30`); the frontend is a static SPA, not server-rendered HTML — every route is served from the build (`src/routes.rs:153-163`), and Svelte escapes interpolated text, with no `{@html}` anywhere under `frontend/src`. | Accepted, no control in code. There is no `script-src` in the CSP (`src/routes.rs:115-118`), so an injection point in stored data would execute. No such point is known; none is prevented by a header. |
| **R**epudiation | The same cookie is shared by two people on one browser profile. | None: one session row per login, many logins per user (`src/auth/repository.rs:481-505`), and `sessions.user_agent` is the only distinguishing metadata. | Accepted, no control in code. |
| **D**enial of service | Repeated login attempts lock a known account out. | The lock is the control against brute force (`src/ratelimit/account.rs`), and it is also the attack: `429` with `Retry-After` for the victim (`src/auth/handlers.rs:325-337`) | Accepted, no control in code. Anyone who knows a username can lock that account for `APP_LOGIN_BLOCK_MINUTES` (default 5, `src/config.rs:94`). |
| **E**levation | An unauthenticated caller reaches a protected handler. | The extractor fails closed with `401` when the cookie is missing or the session is invalid/expired (`src/auth/extract.rs:132-141`); handlers must name `AuthUser` in their signature to get an identity (`src/auth/extract.rs:1-5`) | None known. |

## B3 — App to Postgres

One `DATABASE_URL`, one role, one password (`compose.prod.yaml:20`, `:46-47`).
The database publishes no port, so it is reachable only from the compose
network (`compose.prod.yaml:62-63`).

| STRIDE | Scenario grounded in the code | Existing control (`path:line`) | Residual risk |
|---|---|---|---|
| **S**poofing | Something else on the compose network answers on `db:5432`. | None. The connection string is plain, without TLS (`compose.prod.yaml:20`). | Accepted, no control in code. |
| **T**ampering | SQL injection through a user-supplied value. | Every user-supplied value is bound into a compile-time-checked, parameterized `sqlx::query!`/`query_scalar!` macro (e.g. `src/auth/repository.rs:490-500`, `src/ratelimit/account.rs:339-348`); the build reads the committed `.sqlx/` cache, so a changed query cannot silently skip the check (`Dockerfile:32-35`, `.github/workflows/ci.yml:31-34`). Five runtime `sqlx::query(...)` calls exist in non-test code — `src/db.rs:32`, `src/credit_notes/repository.rs:270`, `src/purchase_returns/repository.rs:573`, `src/business_profile/service.rs:277`, `:328` — and they bind only nothing or the fixed `PROFILE_LOCK_TIMEOUT` value; no `sqlx::raw_sql` exists under `src/` | None known. |
| **R**epudiation | Someone edits a ledger row directly in Postgres and no one can tell. | Append-only/immutability triggers reject updates and deletes on stock movements, closed documents, credit notes, purchase returns and the four ledger tables (`migrations/0001_init.sql:1937-1944`, `:2021`, `:2035-2049`, `:2070-2077`, `:2098`, `:2523-2537`); `README.md:97`. There is **no audit history table** and no trigger recording who changed an editable row | Accepted, no control in code. Direct database access can still edit editable rows without a durable actor trail. |
| **I**nformation disclosure | The application leaks the connection string or driver detail to a client. | `AppError::DatabaseUnavailable(_)` and `Internal(_)` never serialize their payload (`src/error.rs:132-143`); `DATABASE_URL` is parsed into a pool and never logged (`src/db.rs:17-25`, `src/main.rs:34-38`) | Low. `AppError::Config` startup failures **do** echo an unparsable value, but only to stderr, before any logger exists (`src/config.rs:158-160`, `:172`; `src/main.rs:23-24`), while a missing `DATABASE_URL` echoes only the key name (`src/config.rs:143-148`). |
| **D**enial of service | The pool is exhausted by slow queries. | Pool size default 5 (`src/db.rs:8-11`), 5 s acquire timeout (`src/db.rs:15`), 30 s request timeout (`src/routes.rs:28`); `/readyz` reports the outage as `503` so the healthcheck notices (`src/routes.rs:233-240`) | Partial: a single long-running query can still block the pool; there is no per-statement timeout. |
| **E**levation | The application's database role is more privileged than it needs to be. | None. The app connects as `POSTGRES_USER` (`compose.prod.yaml:46-47`), which the official Postgres image creates as a superuser; no migration creates a restricted application role | Accepted, no control in code. Any SQL injection or application compromise therefore owns the whole cluster, including `pg_read_file`-class capabilities. Open question below. |

## B4 — Host to backup directory

Backups run on the host, not in the application, and the application cannot read
them (`docs/backup.md:24-25`). The dump is written by `pg_dump` running *inside*
the database container over its unix socket, so no password appears on a command
line or in an environment variable (`scripts/backup.sh:67-75`).

| STRIDE | Scenario grounded in the code | Existing control (`path:line`) | Residual risk |
|---|---|---|---|
| **S**poofing | The script dumps from the wrong database or as the wrong role. | The service name, database, and role are fixed by compose and `BACKUP_*` variables (`scripts/backup.sh:18-32`); the run refuses to start unless the `db` service is running (`scripts/backup.sh:58-63`) | Low. |
| **T**ampering | A truncated or corrupt dump silently replaces the last good backup. | Written to `.organox-YYYY-MM-DD.dump.partial` and renamed only after `pg_restore --list` reads it (`scripts/backup.sh:41-45`, `:77-85`); rotation runs last, so a failed dump cannot delete a previous good file (`scripts/backup.sh:91-96`, `:143`) | Low. |
| **I**nformation disclosure | Anyone on the host reads a dump: every password hash, session hash, and customer record. | `umask 077` (`scripts/backup.sh:15`), file mode `0600` (`:86`), directory created with `umask 077` (`scripts/install-timer.sh:30`) | Accepted, no control in code. Dumps are unencrypted and stay on the same machine (`docs/backup.md:36-44`); an offsite copy does not exist yet. Anyone who can `sudo` or read the operator's home has the business. |
| **R**epudiation | Which restore happened, from which archive, and when? | Every run logs to the journal (`scripts/install-timer.sh:48-51`); `scripts/restore-check.sh:66` and `:115` print the archive they restored | Accepted, no record of an actual production restore in code. |
| **D**enial of service | The destination is full or read-only. | The run fails loudly before dumping (`scripts/backup.sh:52-53`); a failure exits non-zero and is visible in `journalctl --user -u organox-backup` (`docs/backup.md:231-237`) | Partial: nothing alerts on a missed run except the operator reading the journal. |
| **E**levation | The backup unit runs as root. | Deliberately a **user** unit running as the operator (`scripts/install-timer.sh:5-7`), so no root-owned dumps and no root privileges | Low. |
| **I**nformation disclosure | A backup that was never proven is trusted during an incident. | `scripts/restore-check.sh` restores the newest dump into a throwaway database, compares row counts table by table against live data, and checks the negative-stock invariant (`scripts/restore-check.sh:60-113`) | Partial: nothing schedules this check; it runs only when an operator runs it (`docs/backup.md:197-212`). |

## B5 — Unauthenticated surface vs `AuthUser`-gated surface

What answers without a session:

| Route | Method | Source | What it reveals |
|---|---|---|---|
| `/healthz` | GET | `src/routes.rs:65`, `:227-231` | Nothing: `204`, does not touch the database |
| `/readyz` | GET | `src/routes.rs:66`, `:233-240` | Whether Postgres answers: `204` or problem+json `503` |
| `/api/v1/setup/status` | GET | `src/auth/handlers.rs:47`, `:204-209` | Whether the installation still needs its first owner |
| `/api/v1/setup` | POST | `src/auth/handlers.rs:37`, `:232-283` | Creates the first `owner` and its session |
| `/api/v1/auth/login` | POST | `src/auth/handlers.rs:38`, `:307-359` | Issues a session |
| `/api/v1/docs`, `/api/v1/openapi.json` | GET | `src/routes.rs:199-205` | Only when `APP_ENABLE_DOCS=true` |
| Everything not under `/api` | GET | `src/routes.rs:71`, `:175-193` | The SPA build |

Everything else under `/api/v1` names `AuthUser` in its handler signature and
fails with `401` without a valid session (`src/auth/extract.rs:125-152`).

| STRIDE | Scenario grounded in the code | Existing control (`path:line`) | Residual risk |
|---|---|---|---|
| **S**poofing | Whoever reaches a fresh instance first runs `/setup` and becomes the owner. There is no setup token. | `/setup` closes permanently once any user exists: `409 Conflict` "initial setup has already been completed" (`src/auth/handlers.rs:679-681`), guarded by an advisory lock (`src/auth/service.rs:183-188`, `src/auth/repository.rs:145-155`), and the deployment assumption is stated at `docs/auth.md:194-197` | Accepted, no control in code. `docs/auth.md:194-197` states the deployment assumption explicitly: complete `/setup` before exposing the instance. |
| **T**ampering | A second `/setup` in a race creates two owners. | Atomic transaction with `pg_advisory_xact_lock` (`src/auth/service.rs:183-188`, `src/auth/repository.rs:145-155`) | None known. |
| **R**epudiation | The first owner is created by someone unknown to the operator. | None: `/setup` takes no token and the created account is a normal user row (`src/auth/service.rs:190-223`) | Accepted, no control in code. |
| **I**nformation disclosure | `/setup/status` and `/readyz` let an unauthenticated caller map the deployment. | Both return a single bit; `/setup/status` returns `{ needs_setup }` only (`src/auth/handlers.rs:62-65`, `:204-209`) | Accepted, low impact, no control in code. |
| **D**enial of service | `/setup` is unauthenticated and runs Argon2id plus a transaction. | Per-IP limit on `/setup`, `/auth/login`, `/auth/password` (`src/auth/handlers.rs:32-43`); Argon2 concurrency capped at 4 (`src/auth/service.rs:21`); 16 KiB body cap (`src/auth/handlers.rs:55`) | Partial, as in B1: the IP limit is in-memory and per process. |
| **E**levation | Swagger UI or the raw spec exposes more than intended. | Docs routes are absent unless `APP_ENABLE_DOCS=true` (`src/config.rs:92`, `src/routes.rs:199-205`), asserted in `tests/security.rs:43-69`; the production compose template defaults it to `false` (`compose.prod.yaml:30`) | Low. The OpenAPI spec describes the API surface to anyone who can reach the port when enabled. |

## B6 — Authenticated to owner-only capability

The authorization boundary is one set of functions on `Role`
(`src/auth/model.rs:59-84`) — "The ONLY point of role-based authorization". The
role is read from the database session join (`src/auth/repository.rs:525`),
never from client input.

| Owner-only capability | Enforced at | Thwarted attempt returns |
|---|---|---|
| List users | `src/auth/extract.rs:88-94` via `src/auth/handlers.rs:428` | `403 Forbidden` (`src/auth/extract.rs:92`) |
| Create a user | `src/auth/extract.rs:88-94` via `src/auth/handlers.rs:472` | `403` |
| Update a user, reset a password | `src/auth/extract.rs:88-94` via `src/auth/handlers.rs:519`, `:630` | `403` |
| Change store settings (timezone, locale, hour format, out-of-stock sales) | `src/auth/extract.rs:97-103` via `src/settings/handlers.rs:120`, validated at `src/settings/service.rs:81-96` | `403` (`src/auth/extract.rs:101`) |
| Read or update the business profile (identity, contact, bank data) | `src/auth/extract.rs:107-113` via `src/business_profile/handlers.rs:165`, `:197` | `403` (`src/auth/extract.rs:111`) |
| Upload or delete the business logo | `src/auth/extract.rs:107-113` via `src/business_profile/handlers.rs:335`, `:396` | `403` (`src/auth/extract.rs:111`) |
| Read the global trial balance | `src/auth/extract.rs:116-122` via `src/ledger/handlers.rs:58` | `403` (`src/auth/extract.rs:120`) |

The logo `GET` (`src/business_profile/handlers.rs:255-305`) is deliberately not
in this table: it carries no bank data and any authenticated user may read it
(owner or manager).

| STRIDE | Scenario grounded in the code | Existing control (`path:line`) | Residual risk |
|---|---|---|---|
| **S**poofing | A client sends its own `role` to become an owner. | The role is never read from a request body; it comes from the joined `users.role` column of the session's user (`src/auth/repository.rs:518-560`) | None known. |
| **E**levation | A `manager` calls an owner-only route. | Role checks in the extractor and handlers (`src/auth/extract.rs:88-122`, `src/settings/handlers.rs:120`, `src/business_profile/handlers.rs:165`, `:197`, `:335`, `:396`, `src/ledger/handlers.rs:58`) | None known. |
| **T**ampering | An owner removes their own access or the installation's last owner. | Both rejected with `409 Conflict` — "cannot deactivate your own account", "cannot deactivate the last active owner" (`src/auth/handlers.rs:673-678`) | Low. There is still an out-of-band path by design: the `create-user` binary in the runtime image (`Dockerfile:67-69`, `README.md:116-121`) can reset any owner password from a shell on the host. |
| **E**levation | A `manager` reads data beyond their function (customers, financials). | None: those handlers apply no role check. Only user management, general settings, the business profile and the trial balance are gated (`src/auth/model.rs:59-84`) | Accepted, no control in code. Whether `manager` should read customer PII and financials is a policy question, not a code fact — see Open questions. |
| **I**nformation disclosure | A manager or any authenticated user fetches the business logo. | The logo `GET` is `AuthUser`-gated but not owner-only (`src/business_profile/handlers.rs:255-305`, `src/business_profile/service.rs:338-345`); it carries no bank data and the app shell shows it to managers | Accepted; whether any authenticated user should read it is an open policy question. |

## What this model does not cover

- **Physical access to the host.** The database volume and the dumps are both on
  it, unencrypted (`docs/backup.md:36-44`).
- **Supply chain.** Dependency and base-image pinning is described in
  `Dockerfile:20-29`, `rust-toolchain.toml`, and `Cargo.lock`; reviewing it is out
  of scope here.
- **The frontend's own attack surface** beyond the cookie and CSP facts above.
- **Availability targets.** No SLO exists in the repository, so nothing here is
  quantified against one. `TBD (owner: …)`

## Open questions

- Should the deployment terminate TLS in front of the app, and if so where?
  Today the default is plain HTTP with `APP_COOKIE_SECURE=false`
  (`compose.prod.yaml:23-27`). `TBD (owner: …)`
- Should the application connect as a restricted Postgres role instead of
  `POSTGRES_USER` (a superuser in the official image)?
  `TBD (owner: …)` — would need a migration that creates the role and grants.
- Is a per-action audit trail (who changed what, when) required? No such table
  or trigger exists. `TBD (owner: …)`
- Should the CSP gain a `script-src`? Today it only sets `frame-ancestors`
  (`src/routes.rs:115-118`). `TBD (owner: …)`
- Should `/setup` accept a one-time token so an accidentally exposed fresh
  instance cannot be claimed by a stranger? `docs/auth.md:194-197` describes the
  current LAN assumption. `TBD (owner: …)`
- Should `manager` be able to read customer PII and business financials?
  `TBD (owner: …)`
- Should the business logo remain readable by any authenticated user, or become
  owner-only like the rest of the business profile?
  `TBD (owner: …)`
