---
title: 0003 — Argon2id for password hashing
owner: TBD
sources:
  - src/auth/password.rs
  - src/routes.rs
verified: b60b781
status: current
---

# 0003. Argon2id for password hashing

- **Status:** accepted
- **Date:** 2026-11-25
- **Deciders:** TBD
- **Affects:** auth, login, password change and reset

## Context

`docs/auth.md:13` fixes the rule: "Password | argon2id, PHC hash. Never plaintext, never `bcrypt`." The comparison is written at `docs/auth.md:33-39`: argon2id is the current standard (recommended by OWASP) and its cost parameters live inside the PHC string, so raising the cost does not invalidate old hashes. The measured cost on this machine is "~390 ms and ~19 MiB per hash" — intentional, and the reason hashing runs in `spawn_blocking` rather than the tokio runtime.

`src/auth/password.rs:1-8` restates the rules for the module: never compare plaintext with `==`, let the hash decide its parameters, keep `verify` in `spawn_blocking`.

## Decision

Passwords are hashed and verified with `Argon2::default()` (argon2id) and stored as PHC strings: `hash` at `src/auth/password.rs:36-44`, `verify` at `src/auth/password.rs:51-63`.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| bcrypt | argon2id is "the current standard (recommended by OWASP), and its cost parameters are in the PHC string itself: increasing the cost does not invalidate old hashes" | `docs/auth.md:33-39` |

## Consequences

- Good: raising the cost later is a code change, not a data migration (`src/auth/password.rs:5-6`).
- Good: the same slow hash doubles as an enumeration defence, because a nonexistent user is still verified against a precomputed dummy hash (`docs/auth.md:65-70`).
- Bad: the cost has to be defended everywhere, and that machinery is real code: a 16 KiB body cap on auth routes before JSON parsing (`src/routes.rs:33-35`, `docs/auth.md:44-46`), a `MAX_PASSWORD_BYTES` (1024) rejection before Argon2 on every verification path (`src/auth/password.rs:47-54`, `docs/auth.md:47-49`), and a per-process semaphore capping concurrent hashes (`docs/auth.md:50-53`).
- Bad: login latency is bounded below by the hash cost (~390 ms per attempt, `docs/auth.md:35-37`), and that cost is itself an attack surface — "authentication traffic" could "turn that cost into a memory or CPU denial of service" (`docs/auth.md:41-42`), which is what the three guards above exist to prevent.
