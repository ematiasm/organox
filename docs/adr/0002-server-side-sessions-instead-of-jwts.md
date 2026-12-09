---
title: 0002 — Server-side sessions instead of JWTs
owner: TBD
sources:
  - src/auth/service.rs
  - src/auth/repository.rs
  - src/auth/extract.rs
verified: fca520e
status: current
---

# 0002. Server-side sessions instead of JWTs

- **Status:** accepted
- **Date:** 2026-12-07
- **Deciders:** TBD
- **Affects:** auth, sessions, every authenticated route

## Context

Authentication state is a row, not a signed token: "Session | Row in `sessions`, key = SHA-256 of the token" and "Token | 32 bytes from a CSPRNG, base64url. Sent in an `HttpOnly` cookie" (`docs/auth.md:28-29`). `AuthUser` is the only way a handler learns who the actor is (`src/auth/extract.rs:1-5`).

The rationale is stated in full at `docs/auth.md:33-38`: "A web admin needs **real logout** and **immediate revocation**. With JWT, logout is a suggestion to the client and revocation requires a blacklist in the DB—in other words, bringing back the state it avoids. Here logout deletes the row and the token stops working on the next request."

Only the token hash is persisted (`docs/auth.md:40-45`): the token already carries 256 bits of CSPRNG entropy, so SHA-256 suffices, and reading the table reveals that sessions exist, not how to use them.

## Decision

A login inserts a `sessions` row; every authenticated request resolves the cookie to that row through `authenticate_session` (`src/auth/service.rs:713`, called by the extractor at `src/auth/extract.rs:120`); logout deletes it through `logout_by_hash` (`src/auth/service.rs:753`, called at `src/auth/handlers.rs:338`, delete in `src/auth/repository.rs:603`). Nothing the client holds is self-sufficient.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Stateless JWT | "logout is a suggestion to the client and revocation requires a blacklist in the DB—in other words, bringing back the state it avoids" | `docs/auth.md:35-38` |

## Consequences

- Good: revocation is immediate and unconditional — a password change or reset revokes every session of the account in the same transaction (`docs/auth.md:255-266`), and deactivation revokes sessions atomically (`docs/auth.md:26`).
- Good: nothing in the cookie is trusted, so a leaked table dump does not yield usable tokens (`docs/auth.md:40-45`).
- Bad: every authenticated request costs a database read on `sessions` (`src/auth/service.rs:713`), so the session table sits on the hot path of the whole API.
- Bad: expiry is managed, not implied. Sliding refresh is throttled to once per `SESSION_REFRESH_INTERVAL` with a 30-day absolute cap (`docs/auth.md:105-111`), and expired rows are purged by an hourly task started in `src/main.rs` (`docs/auth.md:276-280`) — a job that must keep running for the table not to grow.
