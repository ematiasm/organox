# User Identity Refactor & ActorRef

Branch: `feat/user-identity-actor-ref`
Base: `main` (`d0fa166`)
Delivery strategy: `ask-on-risk` (forecast: ~1,200 authored changed lines across 5 slices, generated files excluded)
Test runner: `make check`

## Specs

- **S1**: Add reversible migration `migrations/0013_user_identity_and_status.{up,down}.sql` adding `username` (`citext NOT NULL`, non-blank, unconditional unique index `users_username_unique`), `display_name` (`text NOT NULL`, non-blank), and `is_active` (`boolean NOT NULL DEFAULT true`) to `public.users`; making `email` nullable (`citext NULL`, non-blank when present, partial unique index `users_email_unique WHERE email IS NOT NULL`); and renaming `public.login_attempts.email` to `username`.
- **S2**: Refactor `src/auth/`, `src/ratelimit/account.rs`, and `src/bin/create-user.rs` so login and rate limiting use `ValidatedUsername` (`3..=32` ASCII `[a-z0-9._-]`, start/end alphanumeric), users carry `display_name` (`1..=80` non-blank, no control chars), optional `email`, and `is_active`. Enforce `is_active` across login (timing-safe Argon2id verify, no `record_success`, identical `401` body) and `find_session_user` (`AND u.is_active`). Add owner-only `PATCH /api/v1/users/{id}` supporting `display_name`, tri-state `email`, and `is_active` with atomic session revocation on deactivation plus guards forbidding self-deactivation and deactivating the last active `owner`. Update `create-user` CLI to `--username` (required), `--display-name` (optional, defaults to username), and `--email` (optional).
- **S3**: Define shared `ActorRef { id: Uuid, display_name: String }` in `src/auth/model.rs` (re-exported from `src/auth/mod.rs` and registered in `src/openapi.rs`) and apply it to `purchases` (`Purchase.operator: Option<ActorRef>`, `PurchaseResponse.operator: Option<ActorRef>`, replacing `operator_email`), preserving historical attribution for deactivated users (no `is_active` filter on purchase read joins) and returning `null` when the user row is absent.
- **S4**: Update all Rust integration tests (`tests/schema_baseline.rs`, `tests/auth.rs`, `tests/ratelimit.rs`, `tests/purchases.rs`, `tests/common/mod.rs`, `tests/e2e_workflow.rs`, `tests/openapi.rs`, and remaining domain test files), `Makefile` (`dev-user`), and `scripts/e2e.sh`; regenerate `.sqlx/` (`make prepare`), `openapi.json`, and `frontend/src/lib/api/schema.d.ts` (`make fe-schema`).
- **S5**: Update frontend (`client.ts`, `/login`, `/setup`, `app-shell.svelte`, `system-users-tab.svelte`, `user-create-dialog.svelte`, `user-edit-dialog.svelte`, `user-password-reset-dialog.svelte`, `operations/purchases/+page.svelte`, `en.ts`/`es.ts` i18n parity) and all 18 `frontend/e2e/` specs/probes.
- **S6**: Update documentation (`docs/auth.md`, `docs/ratelimit.md`, `docs/purchases.md`, `README.md`) in English.
- **S7**: Run full `make check` (and `./scripts/e2e.sh` when available) plus one feature-end independent read-only verification of `S1`–`S6` against base `d0fa166` (High Risk item 2: auth/security).

## Tasks

- [x] **T1** (`S1-S2`, route: inline, Risk: item 1 DB migration & item 2 auth/security): Migration `0013_user_identity_and_status`, `src/auth/` (`ActorRef`, `ValidatedUsername`, `ValidatedDisplayName`, optional `ValidatedEmail`, `is_active` login/session enforcement, `PATCH /api/v1/users/{id}` with guards & atomic revocation), `src/ratelimit/account.rs`, `src/bin/create-user.rs`, `src/openapi.rs`, and `tests/{schema_baseline,auth,ratelimit}.rs` (`cargo test --lib` 177/177, `schema_baseline` 1/1, `ratelimit` 24/24, `auth` 59/59). Commit: `c8daf32`.
- [x] **T2** (`S3`, route: inline, Risk: item 3 public API contract): `src/purchases/` (`operator: Option<ActorRef>` replacing `operator_email`) and `tests/purchases.rs` (completed list/single fetch, draft creator fallback, deactivated operator preserved, missing user -> `null`; `cargo test --test purchases` 29/29). Commit: `fd007f8`.
- [x] **T3** (`S4`, route: inline, Risk: none): Remaining Rust integration tests, `Makefile`, `scripts/e2e.sh`, `make prepare` (`.sqlx/`), `make fe-schema` (`openapi.json` + `schema.d.ts`), and full Rust `fmt`/`clippy -D warnings`/`SQLX_OFFLINE=true cargo test` (all targets green). Commit: `c28c31f`.
- [x] **T4** (`S5`, route: inline, Risk: none): Frontend UI (`client.ts`, `/login`, `/setup`, `app-shell.svelte`, `system-users-tab.svelte`, `user-create-dialog.svelte`, `user-edit-dialog.svelte`, `user-password-reset-dialog.svelte`, `operations/purchases/+page.svelte`), `en.ts`/`es.ts` i18n, and all 18 `frontend/e2e/` specs/probes (`frontend test` 71/71, `svelte-check` 0 errors/0 warnings, `frontend build` OK). Commit: `37c1f73`.
- [x] **T5** (`S6-S7`, route: inline, Risk: item 2 feature-end independent verification): Docs (`docs/auth.md`, `docs/ratelimit.md`, `docs/purchases.md`, `README.md`, commit `6019c93`), full `make check` green (`cargo fmt --all --check`, `SQLX_OFFLINE=true cargo clippy --all-targets -- -D warnings`, `SQLX_OFFLINE=true cargo test`, `npm --prefix frontend test` 71/71, `svelte-check` 0 errors/0 warnings, `frontend build` OK), and independent read-only verifier against `d0fa166` (`S1`–`S6` ALL MET, 0 blockers). Browser E2E (`./scripts/e2e.sh`) pending manual/CI run.

## Log

- **L1** (user request, 2026-12-07):
  > en el ultimo PR implementamos que las compras muestren el user que las crea, pero al ser solo un email el review tiro un warning como que se muestra informacion sensible y tiene razon. Para solucionarlo pensé en agregar un campo a la tablas user con el nombre, para reemplazarlo por la info que se muestra en los documentos. Pero quiero que lo revises y veas si hay alguna mejor forma. Al estar en desarrollo recien sin deply tenes la libertad de proponer cambios en la arquitectura
- **L2** (user direction, 2026-12-07):
  > vamos con username y display name, tambien inclui is_active. Tambien agregale el campo email opcional a la tabla user, por si el día de mañana lo necesitamos. Con respecto a ActorRef, para que sería?
- **L3** (user authorization, 2026-12-07):
  > si usemos actorRef, arranca con compras y después extendemos a todos los documentos
