---
title: 0008 — Two roles with boolean capability methods
owner: TBD
sources:
  - src/auth/model.rs
  - src/auth/extract.rs
verified: fca520e
status: current
---

# 0008. Two roles with boolean capability methods

- **Status:** accepted
- **Date:** 2026-12-07
- **Deciders:** TBD
- **Affects:** auth, authorization, user management, settings

## Context

The system has two roles — `owner` (everything) and `manager` (everything except user management and store settings, the only two capabilities `impl Role` gates) — and no authorization tables: "**There are no `roles`/`permissions` tables.** With two roles and no permission that crosses roles, a permissions table is unused scaffolding. The rule lives in one place" (`docs/auth.md:113-119`; `docs/auth.md:115` summarizes the split as "everything except managing users", which the second capability narrows: settings are owner-only too, `src/auth/model.rs:70-72`).

That one place is `impl Role` (`src/auth/model.rs:51-73`), documented as "The ONLY point of role-based authorization". Handlers never inspect a role; they call a capability method such as `require_user_management()` (`src/auth/extract.rs:88`) or `require_settings_management()` (`src/auth/extract.rs:97`). A `manager` therefore passes every other route in the API — customers, catalog, sales, purchases, payments, accounts — because no handler applies a third check.

## Decision

Authorization is a `match` inside a boolean method per capability: `can_manage_users()` and `can_manage_settings()` (`src/auth/model.rs:65-72`). There is no permission data, no join table, and no per-route role string.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| `permissions` + `role_permissions` tables | "With two roles and no permission that crosses roles, a permissions table is unused scaffolding" | `docs/auth.md:117-118` |
| Checking the role at each handler | the rule would be duplicated per route instead of having one source of truth | `docs/auth.md:133-136`, `src/auth/model.rs:59-64` |

## Consequences

- Good: adding a capability that is still owner-only is a method plus its callers; the rule stays readable in one file (`docs/auth.md:133-136`).
- Good: because handlers ask for a capability rather than a role, introducing a permissions table later changes only the `can_*` bodies (`docs/auth.md:129-136`).
- Bad: the day a permission crosses roles, the change is a migration plus every `can_*` body, not a data row (`docs/auth.md:129-133`).
- Bad: both capabilities are currently the same expression — `matches!(self, Role::Owner)` (`src/auth/model.rs:65-72`) — so the two-method split carries no behavioral difference yet, only a placeholder for divergence.
