---
title: Authentication and authorization
owner: TBD
sources:
  - src/auth/**
  - src/config.rs
  - src/main.rs
  - src/bin/create-user.rs
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Authentication and authorization

## Model

Single-tenant: there is no `tenant_id`. One deployment = one business.

| Concept | Implementation |
|---|---|
| Identity | `users.username` (`citext`, unique). Case-insensitive login (`3..=32` ASCII `[a-z0-9._-]`). |
| Public label | `users.display_name` (`text`, `1..=80` non-blank). Projected via `ActorRef { id, display_name }` on operational documents. |
| Optional contact | `users.email` (`citext`, nullable, partial unique `WHERE email IS NOT NULL`). Reserved for `/auth/me` and owner-only `/users`. |
| Lifecycle | `users.is_active` (`boolean`, default `true`). Soft deactivation revokes sessions atomically and blocks login without breaking historical ledger joins. |
| Password | argon2id, PHC hash. Never plaintext, never `bcrypt`. |
| Session | Row in `sessions`, key = SHA-256 of the token. |
| Token | 32 bytes from a CSPRNG, base64url. Sent in an `HttpOnly` cookie. |
| Actor | `AuthUser` extractor. The only way to identify who makes the request. |
| Authorization | `Role` and its `can_*` capability methods. Single source of truth. |

## Why sessions instead of JWT

A web admin needs **real logout** and **immediate revocation**. With JWT, logout
is a suggestion to the client and revocation requires a blacklist in the DB—in
other words, bringing back the state it avoids. Here logout deletes the row and
the token stops working on the next request.

## Why store only the token's SHA-256 in the DB

The token already has 256 bits of entropy from a CSPRNG: there is no dictionary
to attack. Storing the hash means reading the `sessions` table reveals that
sessions exist, not how to use them. SHA-256 (not argon2) is used because it is
calculated on every authenticated request and the token already has entropy.

## Why argon2id instead of bcrypt

argon2id is the current standard (recommended by OWASP), and its cost parameters
are in the PHC string itself: increasing the cost does not invalidate old
hashes. Cost measured on this machine: ~390 ms and ~19 MiB per hash. That is
intentional, and is why hashing runs in `spawn_blocking` rather than the tokio
runtime.

To prevent authentication traffic from turning that cost into a memory or CPU
denial of service:

- Auth and user-management routes enforce a tighter HTTP request body cap
  (`AUTH_BODY_LIMIT_BYTES`, 16 KiB) before JSON deserialization, rejecting
  larger payloads with `413 Payload Too Large` (`application/problem+json`).
- Passwords exceeding `MAX_PASSWORD_BYTES` (1024 bytes) are rejected before
  reaching Argon2 on every verification path (`login`, `change_password`, and
  `password::verify` itself).
- Concurrent Argon2 hashing and verification tasks are capped per process by a
  Tokio semaphore (`MAX_CONCURRENT_HASHES`). Each task moves its owned permit
  into `spawn_blocking`, so cancelling a caller's request future cannot free a
  slot while hashing is still running.

## Preventing user enumeration

`POST /auth/login` returns **the same 401 and the same body** for:

- nonexistent username
- incorrect password
- malformed username
- deactivated account (`is_active = false`)
- password exceeding `MAX_PASSWORD_BYTES`

In addition, when the username does not exist, the password is checked against a
dummy hash of equivalent cost, precomputed at server startup. When the account
is inactive, Argon2id still runs against the stored hash and `record_success` is
skipped so neither latency nor lockout state reveals account status. Without
warm-up, the first failed attempt paid the cost of generating the dummy hash,
and the latency exposed it as an oracle (measured: 773 ms vs 391 ms).

## Cookies

```
Set-Cookie: session=<token>; HttpOnly; Secure; SameSite=Strict; Path=/; Expires=...
```

- `HttpOnly`: JavaScript cannot read it (mitigates session theft via XSS).
- `SameSite=Strict`: it is not sent on requests originating from another site.
  This stops CSRF without a CSRF token, provided the frontend is served from the
  same origin.
- `Secure`: defaults to `true` in `src/config.rs`, and must be `true` whenever
  served behind TLS. Set `APP_COOKIE_SECURE=false` over plain HTTP (local
  `http://localhost`, LAN, or plain-HTTP tailnet); otherwise the browser drops
  the cookie silently and every request after login returns `401`.

**If the frontend is on another origin** (`app.pyme.com` + `api.pyme.com`),
`SameSite=Strict` no longer works: switch to `Lax` with a common parent domain,
or to `None` + an explicit CSRF token. This depends on the deployment decision.

## Session lifetime

- Sliding: active sessions extend by 7 days, throttled to once per
  `SESSION_REFRESH_INTERVAL` (1 hour) to avoid per-request `UPDATE`s and
  `Set-Cookie` churn.
- Absolute cap: 30 days from creation, even if used every day. Without this cap,
  a stolen cookie is valid indefinitely.

## Roles

Today: `owner` (everything) and `manager` (all other authenticated work). Four
capabilities are `owner`-only: managing users (`can_manage_users`), changing
general store settings (`can_manage_settings`; reading settings is open to any
session), reading and writing the business profile (`can_manage_business_profile`;
logo reads are open to any session while upload and delete are owner-only), and
viewing the global trial balance (`can_view_trial_balance`).

**There are no `roles`/`permissions` tables.** With two roles and no permission
that crosses roles, a permissions table is unused scaffolding. The rules live in
one place:

```rust
impl Role {
    pub fn can_manage_users(self) -> bool {
        matches!(self, Role::Owner)
    }

    pub fn can_manage_settings(self) -> bool {
        matches!(self, Role::Owner)
    }

    pub fn can_manage_business_profile(self) -> bool {
        matches!(self, Role::Owner)
    }

    pub fn can_view_trial_balance(self) -> bool {
        matches!(self, Role::Owner)
    }
}
```

When a permission crosses roles (for example, "warehouse staff enter stock but
cannot see prices"), the change is:

1. A new migration with `permissions` and `role_permissions`.
2. Change **the body** of the `can_*` functions in `src/auth/model.rs`.

Handlers do not change, because they already call
`user.require_user_management()`, `user.require_settings_management()`,
`user.require_business_management()` and `user.require_trial_balance_access()`
rather than inspecting the role manually.

## Creating the first user

On an empty database (`SELECT EXISTS (SELECT 1 FROM users)` is `false`), opening
the app redirects to `/setup`, which calls `GET /api/v1/setup/status` and
`POST /api/v1/setup` to create the initial `owner` account and start its session
in one step.

`POST /api/v1/setup` also optionally accepts the business profile fields
(trade name, legal name, address, phone, contact email as `business_email`,
tax ID, optional PDF `document_footer`, and bank name, account/CBU or alias,
account holder and note), stored atomically with the first owner. The profile
is owner-only — including the bank data, which is never shown to managers —
and can be edited later in **System → Business** (`GET`/`PATCH
/api/v1/business-profile`); see [business-profile.md](business-profile.md).

The business logo has the opposite read/write split. Its bytes are stored
in the profile row (`logo_data bytea`, capped at 512 KiB, beside the
detected `logo_content_type`; `migrations/0001_init.sql`), and validation never
trusts the client: only PNG, JPEG or WebP detected from the magic bytes
are accepted, so SVG and every other type are rejected (`422`, stored
logo unchanged). `PUT /api/v1/business-profile/logo` (`multipart/form-data`,
field `logo`) and `DELETE` on the same path are owner-only, while `GET`
is open to any authenticated user (owner or manager) — the image carries
no bank data, and managers need it for the app shell. `GET` answers the
bytes with the stored canonical `Content-Type`, a strong `ETag` and
`Cache-Control: private, max-age=60` (`304` on a matching `If-None-Match`), or
`204` empty when no logo is stored. The profile JSON itself never carries the
bytes: it reports a computed `has_logo` boolean only.

**There is still no automatic seed at startup**, deliberately:

| Seed via `.env` at boot | First-run `/setup` |
|---|---|
| Password remains plaintext in `.env` forever | Never stored in `.env` or container env |
| Race condition with 2 replicas (SELECT+INSERT) | Atomic Postgres tx + `pg_advisory_xact_lock` |
| Resurrects deleted users | Permanently closed (`409`) once any user exists |
| Overwrites changed passwords | Never overwrites |
| Works for users 2..N | Subsequent users are created from `/users` (`POST /api/v1/users`) |

**Deployment assumption (LAN / VPN):** `POST /api/v1/setup` is intentionally
unauthenticated without a setup token because Organox is deployed on a private
LAN or tailnet/VPN. If an instance is ever exposed to the public internet,
complete `/setup` before opening public traffic (or add a one-time setup token).

### Emergency recovery CLI (`create-user`)

The `create-user` binary remains in the repository and container image for
out-of-band recovery (e.g., if the sole `owner` loses their password) and local
development:

```bash
# interactive (prompts without echo)
cargo run --bin create-user -- --username owner --display-name "Store Owner" --role owner --upsert

# in Docker (interactive recovery)
docker compose -f compose.prod.yaml --env-file .env.prod exec app \
  create-user --username owner --display-name "Store Owner" --role owner --upsert
```

The password is never passed as an argument: it would be visible in `ps aux` to
any system user.

### A fixed account for development

Running `create-user` by hand every session is friction with no safety value on a
local database. `make dev-user` creates the account once and, on later runs,
**resets its password** and revokes its sessions:

```bash
make dev-user    # reads the variables below from .env, like every other target
```

| Variable | Default | Notes |
|---|---|---|
| `DEV_PASSWORD` | none, required | The only accepted home for a literal; the file is gitignored. The same 12-character minimum the tool always enforced applies. Avoid `#` and `$`: that file is parsed as make syntax before the tool sees it, so `#` starts a comment and `$` expands |
| `DEV_USERNAME` | `owner` | Not a secret |
| `DEV_DISPLAY_NAME` | `Store Owner` | Public label shown in the UI and `ActorRef` |
| `DEV_ROLE` | `owner` | Applied on creation only; a reset keeps the existing role |

A reset does not clear a failed-login lockout (`docs/ratelimit.md`): if the
account is locked, the next login is still rejected until the lock expires. A
rejected login right after `make dev-user` is that lock at work, not a failed
reset.

This does **not** reopen the decision in the table above. Nothing here runs at
startup: `make dev-user` is a command a person types, so it cannot resurrect a
deleted user between deploys or overwrite a password nobody asked it to touch.

What protects the value is that no `$(DEV_PASSWORD)` exists anywhere in the
target: make never expands it into the recipe text, so the text it hands to the
shell — and the dry run `make -n` prints, safe to paste into a log — carries
only the variable name. The shell expands `$$DEV_PASSWORD` itself and pipes the
value to the tool as data on stdin. That distinction is the whole point of the
`$$` in the target: make expands `$(VAR)` into the text it hands to the shell as
its `-c` argument, which would put the plaintext password in `ps` for the whole
pipeline — including the seconds argon2 spends hashing.

One residual, stated precisely: the recipe does pass the value to `printf` as
an argument. `printf` is a builtin in the shells make uses here (`/bin/sh`), so
normally no process `argv` ever carries the value — but that is a property of
the shell, not a guarantee of this design, and an external `printf` would expose
the value in that process's command line for as long as the pipe takes. The
environment, by contrast, is readable by its own user and by root, not by every
local user the way a command line is.

Never point it at a deployment database: the target reads `DATABASE_URL` from the
same file, so the two travel together and the mistake would be a conscious one.

## Login and password-change rate limiting

Implemented, with its own document: `docs/ratelimit.md`. Two layers, applied to
`POST /auth/login` and `POST /auth/password`: a per-account lockout in Postgres,
which survives a restart, and a per-IP fixed window in memory, which rejects
before argon2 is paid. Both answer `429` with `Retry-After`.

## Password rotation

Two password routes, both answering `204` on success:

- `POST /api/v1/auth/password` — the caller changes their own password. Body
  `{current_password, new_password}`. A wrong current password answers `401`
  with the same `invalid credentials` detail as login, so the route cannot be
  used to tell a wrong password from anything else. Rate-limited by IP and by
  account (`429` + `Retry-After`).
- `PUT /api/v1/users/{id}/password` — an `owner` resets anyone's password. Body
  `{new_password}` only: an owner cannot know another user's password, so asking
  for it would be theatre. A `manager` gets `403`, an unknown id `404`.

Both apply `validation::validate_password` to the new password and answer `422`
with that detail when it fails. The new password is validated **before** the
current one is verified: the rule is public, so checking it first reveals nothing
and saves a rate-limit slot and an argon2 round on a request that cannot succeed.

The related owner-only user update is `PATCH /api/v1/users/{id}`: an `owner`
updates `display_name`, tri-state optional `email` (absent leaves untouched,
`null`/blank clears, value sets), or `is_active`, and the route answers `200`
with the updated `UserResponse`. Deactivating (`is_active: false`) forbids
self-deactivation and deactivating the last active `owner` (`409 Conflict`), and
atomically revokes all sessions of the target in the same transaction.
`find_session_user` also filters `AND u.is_active` as defense in depth.

## Sessions die with the password they belonged to

A password change that leaves existing sessions alive is theatre: a stolen
cookie keeps working. Both routes revoke **every** session of the target inside
the same transaction that writes the new hash. When the caller changes or resets
their own password, a fresh session token is created in that same transaction
and delivered via `Set-Cookie`, so the caller's old token is revoked atomically
instead of preserved.

An owner resetting someone else ends every session of that account, including
the one the target is holding at that moment, without rotating the owner's own
cookie.

## Sliding session expiry and cleanup

Authenticated requests extend `sessions.expires_at` up to the 30-day absolute
cap (`SESSION_MAX_LIFETIME`) whenever sliding forward advances the deadline by
at least `SESSION_REFRESH_INTERVAL` (1 hour) or reaches the cap, and re-emit
the `session` cookie with the matching `Expires` timestamp so the browser stays
in sync with Postgres without churning `Set-Cookie` on every request.

A background cleanup task started in `src/main.rs` (`auth::cleanup`) runs at
startup and every hour to purge expired `sessions` and stale `login_attempts`
(preserving active locks). On `SIGINT`/`SIGTERM`, `src/main.rs` drains in-flight
HTTP requests, waits for the cleanup task to finish, and closes the Postgres
connection pool cleanly.

## What is missing

- **Manual unlock.** None, and none is wanted: the per-account lockout is soft on
  purpose and expires on its own (`APP_LOGIN_BLOCK_MINUTES`, 5 by default). A
  hard lockout would let anyone who knows the owner's username lock them out of
  their own system by typing the wrong password. `docs/ratelimit.md` has the
  reasoning and the accepted trade-off.

## Lifecycle

Two pieces of state decide whether a request is authenticated: `users.is_active`, a
boolean defaulting to `true` (`migrations/0001_init.sql:886`),
and a `sessions` row, which is live only while `expires_at > now()`
(`src/auth/repository.rs:545`). Neither is a database enum, so the state names
below are the column values and the row shapes the code reads.

```mermaid
stateDiagram-v2
    %% Account state: users.is_active
    [*] --> active: setup_initial_owner or create_user
    active --> inactive: PATCH /api/v1/users/{id} with is_active false
    inactive --> active: PATCH /api/v1/users/{id} with is_active true, or create-user --upsert
    %% Session state: one sessions row, live while expires_at > now()
    [*] --> no_session
    no_session --> live: login, setup, password change or password reset
    live --> live: authenticated request that slides expires_at
    live --> no_session: logout, password change or reset, deactivation
    live --> expired: expires_at passed
    expired --> [*]: purge_expired_sessions
```

| Transition | Trigger | Guard | Code |
|---|---|---|---|
| (none) -> `active` | `POST /api/v1/setup` | no user exists yet, serialized by `pg_advisory_xact_lock` | `src/auth/service.rs:135` `setup_initial_owner` |
| (none) -> `active` | `POST /api/v1/users` | actor `Role::can_manage_users()`; unique `username`, unique `email` when present | `src/auth/service.rs:258` `create_user` -> `src/auth/repository.rs:99` `create_user` |
| `active` -> `inactive` | `PATCH /api/v1/users/{id}` with `is_active: false` | not the caller's own account; another active `owner` must remain; every session of the target is deleted in the same transaction | `src/auth/service.rs:328` `update_user`, guards at `src/auth/service.rs:356-365`, revocation at `src/auth/service.rs:385`; row write `src/auth/repository.rs:330` |
| `inactive` -> `active` | `PATCH /api/v1/users/{id}` with `is_active: true` | actor `Role::can_manage_users()` | `src/auth/service.rs:328` `update_user` -> `src/auth/repository.rs:333` |
| `inactive` -> `active` | `create-user --upsert` on an existing username | the command's own username match; the role is left alone | `src/auth/repository.rs:365` `upsert_reset_user`, `is_active = true` at `src/auth/repository.rs:381` |
| `no_session` -> `live` | `POST /api/v1/auth/login` | the password verifies against the stored argon2id hash and the account is `active`; `expires_at = now() + SESSION_TTL` | `src/auth/service.rs:601` `login` -> `src/auth/repository.rs:481` `create_session` |
| `no_session` -> `live` | `POST /api/v1/setup` | only while no user exists; the **new** password is validated and stored — nothing is compared to it | `src/auth/service.rs:135` `setup_initial_owner` |
| `live` -> `live` (new token) | `POST /api/v1/auth/password` | the caller is authenticated and the **current** password is verified before the hash is replaced; every session of that user is revoked and replaced | `src/auth/service.rs:476` `change_password`, session replacement at `:540-542` |
| `live` -> `live` or `no_session` | `PUT /api/v1/users/{id}/password` | owner-only reset (`can_manage_users`); **no** password is compared, because an owner cannot know another user's. Every session of the target dies; a fresh one is issued only when the caller resets their own password (`caller_id == target_id`) | `src/auth/service.rs:555` `reset_password`, session branch at `:580-587` |
| `live` -> `live` | any authenticated request | sliding forward advances `expires_at` by at least `SESSION_REFRESH_INTERVAL` or reaches the absolute cap | gate `src/auth/repository.rs:514` `find_session_user` (`needs_refresh`), write `src/auth/repository.rs:572` `touch_session` |
| `live` -> `no_session` | `POST /api/v1/auth/logout` | requires a live session: the `AuthUser` extractor answers `401` when the cookie names no session, so the handler never reaches the service without one. Deleting an already-deleted row is a no-op | `src/auth/handlers.rs:373-384` (`AuthUser` + `logout_by_hash`), `src/auth/service.rs:767` `logout_by_hash` -> `src/auth/repository.rs:601` `delete_session`; `src/auth/service.rs:761` is the unauthenticated variant |
| `live` -> `no_session` | password change, password reset, user deactivation | none beyond the caller's permission; every session of the target dies | `src/auth/repository.rs:424` `delete_sessions_for_user`, called from `src/auth/service.rs:540`, `:579`, `:463`, `:385` |
| `live` -> `expired` | time passes | `expires_at <= now()`; never later than `created_at + SESSION_MAX_LIFETIME` (30 days) | cap `src/auth/model.rs:162`, comparison `src/auth/repository.rs:545`, cap applied at `src/auth/repository.rs:579` |
| `expired` -> gone | the hourly cleanup task | none; expired rows are deleted regardless of who owns them | `src/auth/repository.rs:613` `purge_expired_sessions`, driven by `run_once` in `src/auth/cleanup.rs` |

**Findings.** The schema constrains the account's state less than the API
promises. `users.is_active` is a bare `boolean NOT NULL DEFAULT true` with no
`CHECK` (`migrations/0001_init.sql:886`), so nothing in the
database refuses self-deactivation or deactivating the last active `owner`;
both rules exist only in code (`src/auth/service.rs:356-365`). Deactivation's
promise to revoke every session is code-only in the same way: `sessions` has no
trigger and its only coupling to `users` is `ON DELETE CASCADE` on user deletion
(`migrations/0001_init.sql:1377-1378`), so a session row can outlive
`is_active = false` until `src/auth/repository.rs:424` `delete_sessions_for_user`
runs; what stops such a token is the `AND u.is_active` filter in
`src/auth/repository.rs:546`.
