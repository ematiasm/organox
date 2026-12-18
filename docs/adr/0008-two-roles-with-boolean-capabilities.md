---
title: 0008 — Two roles with boolean capability methods
owner: TBD
sources:
  - src/auth/model.rs
  - src/auth/extract.rs
verified: f53bfa9
status: current
---

# 0008. Two roles with boolean capability methods

- **Status:** accepted
- **Date:** 2026-12-07
- **Deciders:** TBD
- **Affects:** auth, authorization, user management, settings, business profile, trial balance

## Context

The system has two roles — `owner` (everything) and `manager` (everything except user management, store settings, the business profile and the global trial balance, the four capabilities `impl Role` gates) — and no authorization tables: "**There are no `roles`/`permissions` tables.** With two roles and no permission that crosses roles, a permissions table is unused scaffolding. The rule lives in one place" (`docs/auth.md:113-119`; `docs/auth.md:115` summarizes the split as "everything except managing users", which the other capabilities narrow: settings, the business profile (including its owner-only bank data, `src/auth/model.rs:74-78`) and the global trial balance (`src/auth/model.rs:80-84`) are owner-only too).

That one place is `impl Role` (`src/auth/model.rs:51-85`), documented as "The ONLY point of role-based authorization". Handlers never inspect a role; they call a capability method such as `require_user_management()` (`src/auth/extract.rs:88`), `require_settings_management()` (`src/auth/extract.rs:97`), `require_business_management()` (`src/auth/extract.rs:107`) or `require_trial_balance_access()` (`src/auth/extract.rs:116`). A `manager` therefore passes every route that requires only authentication — customers, catalog, sales, purchases, payments, accounts — while those four capability-gated areas stay owner-only.

## Decision

Authorization is a `match` inside a boolean method per capability: `can_manage_users()`, `can_manage_settings()`, `can_manage_business_profile()` and `can_view_trial_balance()` (`src/auth/model.rs:65-84`). There is no permission data, no join table, and no per-route role string.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| `permissions` + `role_permissions` tables | "With two roles and no permission that crosses roles, a permissions table is unused scaffolding" | `docs/auth.md:117-118` |
| Checking the role at each handler | the rule would be duplicated per route instead of having one source of truth | `docs/auth.md:133-136`, `src/auth/model.rs:59-64` |

## Consequences

- Good: adding a capability that is still owner-only is a method plus its callers; the rule stays readable in one file (`docs/auth.md:133-136`).
- Good: because handlers ask for a capability rather than a role, introducing a permissions table later changes only the `can_*` bodies (`docs/auth.md:129-136`).
- Bad: the day a permission crosses roles, the change is a migration plus every `can_*` body, not a data row (`docs/auth.md:129-133`).
- Bad: all four capabilities are currently the same expression — `matches!(self, Role::Owner)` (`src/auth/model.rs:65-84`) — so the four-method split carries no behavioral difference yet, only a placeholder for divergence.
