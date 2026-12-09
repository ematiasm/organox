---
title: 0004 — SameSite=Strict session cookie instead of a CSRF token
owner: TBD
sources:
  - src/auth/extract.rs
  - src/config.rs
  - src/lib.rs
  - src/routes.rs
  - README.md
verified: 25e07f9
status: current
---

# 0004. SameSite=Strict session cookie instead of a CSRF token

- **Status:** accepted
- **Date:** 2026-12-07
- **Deciders:** TBD
- **Affects:** auth, CSRF defence, every deployment

## Context

The session cookie is built in one place with uniform attributes (`src/auth/extract.rs:24-42`). The choice is written in the code: "`Strict`: the cookie does not travel on requests originating from another site, stopping CSRF at the root for this API. Lax would also support a frontend on another origin, but would require an explicit CSRF token" (`src/auth/extract.rs:32-35`). `docs/auth.md:86-103` documents the same attributes for operators, including that `SameSite=Strict` "stops CSRF without a CSRF token, provided the frontend is served from the same origin".

`Secure` is the one attribute taken from configuration (`src/auth/extract.rs:31`), defaulting to `true` (`src/config.rs:91`). The reason is stated where the flag lives: "`Secure` keeps the cookie off unencrypted connections, but the browser then drops it over `http://` entirely: login succeeds and every later request returns 401" (`src/lib.rs:48-54`).

## Decision

The session cookie is `HttpOnly; SameSite=Strict; Path=/`, with `Secure` from `APP_COOKIE_SECURE` (default `true`). No CSRF token, header or double-submit cookie exists anywhere in the API.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| `SameSite=Lax` | "would also support a frontend on another origin, but would require an explicit CSRF token" | `src/auth/extract.rs:32-35` |
| `SameSite=None` + explicit CSRF token | only needed if the frontend moves to another origin | `docs/auth.md:101-103` |
| `Secure` always on | the browser drops the cookie silently over plain `http://`, so login succeeds and every later request answers `401` | `src/lib.rs:48-53`, `docs/auth.md:96-99` |

## Consequences

- Good: no CSRF token to issue, store, rotate or forget to check, and no token exchange in the API spec.
- Good: `HttpOnly` keeps the token out of JavaScript, so XSS cannot read the session (`docs/auth.md:92`).
- Bad: correctness depends on transport knowledge. A plain-HTTP deployment (LAN, tailnet) must set `APP_COOKIE_SECURE=false` (`README.md:106`) or every request after login returns `401` with no error to explain it (`docs/auth.md:96-99`), and HSTS is then not emitted at all (`src/routes.rs:105-107`, `src/routes.rs:124-128`).
- Bad: the decision is coupled to the topology. Moving the SPA to another origin reopens it, as `docs/auth.md:101-103` says explicitly.
