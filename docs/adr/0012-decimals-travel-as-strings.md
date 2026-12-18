---
title: 0012 — Decimals travel as strings, never as JSON numbers
owner: TBD
sources:
  - src/openapi.rs
  - README.md
  - AGENTS.md
  - tests/catalog.rs
verified: f53bfa9
status: current
---

# 0012. Decimals travel as strings, never as JSON numbers

- **Status:** accepted
- **Date:** 2026-12-08
- **Deciders:** TBD
- **Affects:** every money and quantity field, the OpenAPI spec, the frontend client

## Context

Money and fractional quantities cross the HTTP boundary as text: "Every decimal travels as a **string**" (`docs/catalog.md:568-572`), because "An `f64` in JSON loses precision for money and fractional quantities" (`docs/catalog.md:574`). `README.md:70` states the same rule to API consumers: "Decimals serialize as strings (`"1500.50"`), never floats."

The rule is also written into the spec module: outputs are `String` in DTOs, "An `f64` in JSON loses monetary precision" (`src/openapi.rs:12-16`). Inputs additionally tolerate JSON numbers because `rust_decimal` parses them, but the spec documents strings only, "because that is the contract the frontend must use. Accepting numbers is parsing tolerance, not part of the contract" (`src/openapi.rs:17-21`). Formatting is fixed per type: money and percents with two decimals, quantities with no trailing zeros (`docs/catalog.md:577-581`).

## Decision

All decimal fields are strings in both directions. The API normalizes at the boundary so the storage scale does not leak: `numeric(12,3)` makes `SUM` return `"12.500"` (`docs/catalog.md:583-585`).

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| JSON numbers (`f64`) for money and quantities | "An `f64` in JSON loses precision for money and fractional quantities" | `docs/catalog.md:574`, `src/openapi.rs:16` |

## Consequences

- Good: exactness end to end — the string the API emits is the value the column holds, not a nearby binary float (`docs/catalog.md:574-575`).
- Good: the generated TypeScript types are `string`, so the frontend cannot silently do float arithmetic on money (`src/openapi.rs:3-8`, `AGENTS.md:57`).
- Bad: every client must parse decimals explicitly — `decimal.js`, `Decimal`, `BigDecimal` (`docs/catalog.md:574-575`).
- Bad: the boundary must normalize the storage scale, otherwise the `numeric(12,3)` sum ships as `"12.500"` (`docs/catalog.md:583-585`); and the input tolerance for numbers is extra parsing code with its own contract test (`src/openapi.rs:17-21`, `tests/catalog.rs:1543-1598`).
