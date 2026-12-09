---
title: 0001 — Serve the SPA from the API origin
owner: TBD
sources:
  - README.md
  - src/routes.rs
  - src/lib.rs
  - Dockerfile
verified: e27b863
status: current
---

# 0001. Serve the SPA from the API origin

- **Status:** accepted
- **Date:** 2026-12-06
- **Deciders:** TBD
- **Affects:** api, web (deployment topology), session cookies

## Context

`README.md:5` states the topology: a Rust backend (Axum + SQLx + PostgreSQL) serves "a static SvelteKit 3 / Svelte 5 / TypeScript 6 / Tailwind v4 SPA from a single origin — no separate frontend server, no CORS". `README.md:96` repeats it as an invariant: Axum serves `/api/v1/*`, `/healthz` and `/readyz` first, then falls back to `frontend/build/index.html`. The crate has no CORS layer.

The router implements that split literally: `/api/v1` is nested at `src/routes.rs:67` and the SPA fallback is declared last, with the reason written down — "if declared earlier, an API `fetch` matching no route receives `index.html` instead of a JSON 404, and the frontend fails with an uninformative parsing error" (`src/routes.rs:68-70`). The runtime image copies the built assets to `frontend/build` (`Dockerfile:75`), the directory named by `APP_FRONTEND_DIR` (`src/lib.rs:60-62`).

Development keeps the same single origin by proxying instead of serving: Vite proxies `/api` to `:3000` "so `SameSite=Strict` cookies work on one origin" (`README.md:19`).

## Decision

One process and one origin serve everything: the API routes, the two health endpoints, and every other path as the SPA. There is no separate frontend server, no CORS layer, and no cross-origin cookie configuration.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Frontend on another origin (`app.<domain>` + `api.<domain>`) | `SameSite=Strict` stops working there; it requires `Lax` with a common parent domain, or `None` plus an explicit CSRF token | `docs/auth.md:101-103` |

## Consequences

- Good: the session cookie is safe by default — "`SameSite=Strict`: it is not sent on requests originating from another site. This stops CSRF without a CSRF token, provided the frontend is served from the same origin" (`docs/auth.md:93-95`).
- Good: one image, one port, one release unit (`Dockerfile:66-75`).
- Bad: route order is load-bearing. The fallback must stay declared after `/api/v1` (`src/routes.rs:68-71`), so any new top-level mount added after it silently converts API 404s into `index.html`.
- Bad: a frontend-only change still rebuilds and redeploys the whole image (`Dockerfile:53-75`), because the assets are baked into the backend image.
