# First-run web setup and user creation UI

- Branch: `feat/first-run-setup`
- Status: complete

## Specs

- **S1 (`GET /api/v1/setup/status`)**: Public endpoint returning `200 OK` with `{ "needs_setup": true }` when `users` is empty and `{ "needs_setup": false }` once any user exists. Not IP rate-limited.
- **S2 (`POST /api/v1/setup`)**: Public endpoint protected by `limit_by_ip` and the 16 KiB auth body limit. When `users` is empty, atomically creates the initial `owner` (role fixed server-side) and a session inside one Postgres transaction guarded by `pg_advisory_xact_lock`, sets the `session` cookie (`HttpOnly`, `SameSite=Strict`, `Secure=cookie_secure`), and returns `201 Created` with `LoginResponse`. Once any user exists, fast-paths to `409 Conflict` (`"initial setup has already been completed"`) without running Argon2id or creating users.
- **S3 (Frontend `/setup`)**: Centered setup card creating the initial `owner` (email, password >= 12 chars, confirm password). Redirects to `/products` on `201`, and redirects to `/login` if `needs_setup` is `false` on load or on `409`.
- **S4 (Frontend `/login` guard)**: `frontend/src/routes/login/+page.ts` checks `GET /api/v1/setup/status` and redirects to `/setup` when `needs_setup === true` (falling through cleanly to `/login` on network error).
- **S5 (Frontend `/users` creation UI)**: Adds a "New user" button and creation dialog (`user-create-dialog.svelte`) on `/users` wired to `POST /api/v1/users` (`manager` default / `owner` selector, password + confirmation, `invalidateAll` refresh).
- **S6 (Remove `bootstrap` service)**: Remove `bootstrap` from `compose.prod.yaml` and update `tests/deploy.rs` while keeping the `create-user` binary in the Docker image and `make dev-user` as rescue/dev tools.
- **S7 (Docs)**: Update `README.md` and `docs/auth.md` so web first-run setup is the primary onboarding flow, document `create-user` strictly for recovery/dev, and explicitly record the LAN/VPN security assumption for unauthenticated `/setup`.

## Tasks

- [x] **T1** (`S1`, `S2`) — Backend setup status & atomic initial owner endpoints, OpenAPI, `.sqlx/` cache, and integration tests. Route: inline. Risk: item 2 (security: unauthenticated initial owner creation), item 4 (concurrency: atomic one-time setup lock). Commits: `b6e4c2f`, `97de0a8` (verifier fix).
- [x] **T2** (`S3`, `S4`, `S5`) — Frontend `/setup`, `/login` auto-redirect, API client methods, and `/users` create dialog. Route: inline. Risk: none. Commit: `811a0f5`.
- [x] **T3** (`S6`, `S7`) — Remove `bootstrap` service from `compose.prod.yaml`, update `tests/deploy.rs`, `README.md`, and `docs/auth.md`. Route: inline. Risk: item 5 (delivery/environment: `compose.prod.yaml`). Commit: T3 closing commit.

## Log

- **L1** (user): "analiza como está implementada la creacion de user en la app. Lo que hoy está implementado es por desicion de un agente. Antes de armarlo le dije que preferia lo mas sencillo que era usar un .env para conexion a db y una primera pantalla con creacion del user admin para controlar toda la app, pero como me dijo el agente que seria imposible correr los tests de esa forma terminamo optando por lo que existe hoy en día, pero quiero que lo analices y me propongas si hay una mejor alternativa"
- **L2** (user): "solo en red local/VPN. Dale arma el plan"
- **L3** (user): "si agrega al plan la limpieza de bootstrap si ya no se va a usar mas"
- **L4** (verification): Independent read-only review of T1 (`b6e4c2f`) passed `S2` (security, auth, concurrency, transaction atomicity, rate-limiting, cookies, CodeQL) and reported 1 blocker on `S1` (misplaced `/// Log in.` doc comment above `setup_status` in `src/auth/handlers.rs`). Fixed in `97de0a8`, regenerated `openapi.json` and `schema.d.ts`, spot-checked both OpenAPI operations, and re-verified full `cargo test`, `clippy -D warnings`, `SQLX_OFFLINE=true cargo check --all-targets`, `svelte-check`, and `vite build`.
