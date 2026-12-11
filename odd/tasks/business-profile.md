# Business Profile (store identity and bank data)

Branch: `feat/business-profile`
Base: `main` (`48958ef`)
Delivery strategy: `ask-on-risk` | Test runner: `make check` (plus `SQLX_OFFLINE=true cargo test`, frontend `test` / `svelte-check` / `build`)

## Specs

- **S1**: Add singleton `public.business_profile` table via `migrations/0019_add_business_profile.{up,down}.sql` (`id boolean NOT NULL DEFAULT true PRIMARY KEY CHECK (id)`, nullable `text` columns `trade_name`, `legal_name`, `address`, `phone`, `email`, `tax_id`, `bank_name`, `bank_account`, `bank_account_holder`, `bank_note`, `updated_at timestamptz NOT NULL DEFAULT now()`), `business_profile_set_updated_at` trigger using `public.set_updated_at()`, table/column comments, and a seeded empty singleton row. The down migration drops the table.
- **S2**: Add `src/business_profile/` module exposing `GET /api/v1/business-profile` and `PATCH /api/v1/business-profile`, both `owner`-only (unauthenticated `401`, `manager` `403`) enforced at handler and service via `Role::can_manage_business_profile` / `AuthUser::require_business_management`. Tri-state PATCH: omitted field unchanged, explicit `null` or blank string clears to `NULL`, non-blank value is trimmed and stored. Validate lengths and `email` format before any write (`422` on invalid input, stored row unchanged). Bank fields never ride on `GET /settings`.
- **S3**: Extend `POST /api/v1/setup` (`SetupRequest`) with the optional business fields (backwards-compatible via `#[serde(default)]` when omitted). Validate them before Argon2id hashing (`422` without creating the owner on invalid input) and persist into `business_profile` atomically inside the existing advisory-locked setup transaction, beside the `app_settings` update.
- **S4**: Register routes and schemas in `src/routes.rs` and `src/openapi.rs`, regenerate `.sqlx/` (`make prepare`), `openapi.json`, and `frontend/src/lib/api/schema.d.ts` (`make fe-schema`, never hand-edited), and add integration (`tests/business_profile.rs`), DB-invariant (0019 up/down round-trip), and OpenAPI tests. A rejected `422` leaves any stored business data and counters unchanged.
- **S5**: Frontend: new owner-only `Business` sidebar item in the `System` group (`app-shell.svelte`) linking to `/system?tab=business`; third `business` tab on the System page (`system/+page.svelte` / `+page.ts`) with `components/system-business-tab.svelte` mirroring `system-general-tab.svelte` (dirty-tracking PATCH, reload-on-success); business fields section on `/setup` submitted with the initial owner creation; `getBusinessProfile` / `updateBusinessProfile` in the API client; full `en`/`es` i18n parity (`en.ts` shape, `es.ts` `satisfies`).
- **S6**: Update the settings/business docs that describe first-run setup and store configuration (`README.md`, `docs/` settings page if present) so the owner-only business profile, its fields, and its System placement are documented.

## Tasks

- [x] **T1** (`S1`-`S4`, route: inline, Risk: item 2 security (bank-data authorization) & item 1 DB migration): Migration `0019_add_business_profile`, `src/business_profile/` module (owner-only GET/PATCH, tri-state), setup atomicity, OpenAPI + `.sqlx/` + `schema.d.ts` regen, tests. RED first (missing-module compile error), then GREEN: `business_profile` 5/5, full `SQLX_OFFLINE=true cargo test` green, clippy/fmt clean, independent verifier S1-S4 MET with 0 blockers. Commit: recorded in T2 closing commit (the doc cannot contain its own commit hash).
- [ ] **T2** (`S5`-`S6`, route: inline, Risk: none (server-side owner gate lands in T1)): Sidebar `Business` item, System `business` tab + component, `/setup` business fields, API client, `en`/`es` i18n, docs.

## Log

- **L1** (user): "Agrega una nueva tabla en la db para guardar los datos del negocio: nombre, direccion, telefono, email, datos bancarios, etc. agregala tanto en el setup inicial como al sidebar, donde recomendas agregarla a sistema o a administración?"
- **L2** (user decisions): "Sistema, ítem «Negocio» propio" / "Solo owner lee y edita"
- **L3** (user): "que son completo con bancarios y basicos?"
- **L4** (user decision after explanation): "Completo con bancarios" — nombre comercial y razón social separados, dirección, teléfono, email, CUIT, banco, CBU/alias, titular de la cuenta y nota bancaria opcional.
- **L5** (T1 evidence): RED = unresolved `business_profile` import; GREEN = `tests/business_profile.rs` 5/5 plus full offline suite, clippy and fmt clean; independent verifier returned S1-S4 MET, 0 blockers, and confirmed `GET /settings` still exposes only its five keys while manager reads of the profile return 403. Setup wires the business contact email as `business_email` because `SetupRequest.email` already belongs to the owner user.
