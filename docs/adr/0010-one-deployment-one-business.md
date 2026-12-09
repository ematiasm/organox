---
title: 0010 — One deployment serves one business
owner: TBD
sources:
  - README.md
  - src/openapi.rs
  - migrations/0001_init_tables.sql
verified: e27b863
status: current
---

# 0010. One deployment serves one business

- **Status:** accepted
- **Date:** 2026-12-07
- **Deciders:** TBD
- **Affects:** db schema, auth, every query, deployment

## Context

`README.md:3` describes the product as "Single-tenant business management for an SMB". `docs/auth.md:19` states the consequence for identity before any other rule: "Single-tenant: there is no `tenant_id`. One deployment = one business." The generated API description repeats it: "Single-tenant." (`src/openapi.rs:54`).

There is no `tenant_id` (or equivalent) column anywhere in `migrations/`, and no tenant parameter in the auth model: a session identifies a `users` row (`docs/auth.md:23-31`) and nothing else scopes data.

## Decision

The deployment is the tenant. Every table, unique index and constraint is global to the database, and no query filters by an owner-of-the-data column.

## Alternatives considered

> Inferred: no alternative recorded in the repository

## Consequences

- Good: the schema carries no tenant key, no composite unique indexes and no row-level-security policy, so constraints stay readable (`migrations/0001_init_tables.sql:276-294`).
- Good: "the same document exists twice" checks are plain unique indexes over the whole registry, e.g. `tax_id` unique on `upper(tax_id)` (`docs/customers.md:43-53`).
- Bad: a second business means a second deployment — its own database, secrets and backup schedule (`README.md:99-129`) — and there is no cross-business reporting.
- Bad: adding tenancy later is not a flag but a schema-wide change: every table, query and unique index would need the discriminator, which `migrations/0001_init_tables.sql` shows is currently absent everywhere.
