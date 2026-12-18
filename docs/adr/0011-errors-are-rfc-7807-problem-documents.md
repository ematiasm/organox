---
title: 0011 — Errors are RFC 7807 problem documents keyed by HTTP status
owner: TBD
sources:
  - src/error.rs
  - src/openapi.rs
  - src/routes.rs
  - README.md
verified: f53bfa9
status: current
---

# 0011. Errors are RFC 7807 problem documents keyed by HTTP status

- **Status:** accepted
- **Date:** 2026-11-26
- **Deciders:** TBD
- **Affects:** every route, the generated OpenAPI spec, the frontend client

## Context

One error type covers the whole application: "Every error crossing the HTTP boundary is converted here, with a consistent body (`application/problem+json`, RFC 7807). Internal details are logged, never serialized to the client." (`src/error.rs:1-5`). `README.md:70` states it to API consumers: "Errors follow RFC 7807 (`application/problem+json`)."

The body has one shape for every status: `type`, `title`, `status`, `detail` (`src/error.rs:154-159`), with `type` hard-coded to `about:blank` (`src/error.rs:155`). The spec documents the same four fields as the only error schema (`src/openapi.rs:30-46`), and the content type is set explicitly — `application/problem+json` — with the reason written down: "without it, a client cannot distinguish an error body from a normal response, and errors are parsed as data. This was documented before it was implemented: the OpenAPI contract test caught this bug" (`src/error.rs:161-164`). A `429` additionally carries `Retry-After` (`src/error.rs:175-183`).

## Decision

The HTTP status code is the machine-readable contract. There is one problem schema, `type` is always `about:blank`, and two errors of the same class are distinguished only by their human-readable `detail`. Middleware rejections are re-rendered into the same shape so the contract does not leak a plain-text body (`src/routes.rs:132-150`).

## Alternatives considered

> Inferred: no alternative recorded in the repository

## Consequences

- Good: one schema to generate, document and consume; the frontend types come from the spec, so an error shape change breaks `svelte-check` instead of a user (`src/openapi.rs:3-8`, `src/openapi.rs:30-46`).
- Good: internal failures stay opaque — a sqlx message "may contain a host, user or infrastructure details" and is never sent (`src/error.rs:132-143`).
- Bad: a client cannot act on a `409` or `422` beyond showing text, because the distinguishing information lives in free-form `detail` strings (`src/error.rs:100`, `src/error.rs:117-121`).
- Bad: `type` is present but carries no information (`src/error.rs:155`, `src/openapi.rs:34`), so introducing typed problem URIs later changes the meaning of a field clients already receive.
