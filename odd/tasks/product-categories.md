# Product categories

Add a flat 1:N `categories` table (`products.category_id` nullable FK) to organize both stockable products and services, with CRUD API, product assignment/filtering, OpenAPI/TS schema, frontend management UI, i18n, and tests.
Branch: `feat/product-categories` | Delivery strategy: `ask-on-risk` (`stacked-to-main`) | Forecast: ~1000 authored changed lines (excluding generated files) | Test runner: `make check && make fe-build`

## Specs

S1. Schema migration `0007_add_categories` created with `make new-migration NAME=add_categories` (reversible `.up.sql` and `.down.sql`; baseline migrations `0001..0004` untouched).

S2. `public.categories` table: `id uuid NOT NULL PRIMARY KEY` (`categories_pkey`), `name text NOT NULL CHECK (btrim(name) <> '')` (`categories_name_not_blank`), `description text`, `is_active boolean NOT NULL DEFAULT true`, `created_at timestamptz NOT NULL DEFAULT now()`, `updated_at timestamptz NOT NULL DEFAULT now()`. Mirror `products`/`product_groups` `updated_at` trigger (`categories_set_updated_at BEFORE UPDATE ... EXECUTE FUNCTION public.set_updated_at()`).

S3. `public.categories` indexes: case-insensitive unique index `categories_name_unique` on `(lower(btrim(name)))` spanning active and inactive rows (so reactivation never collides), and trigram GIN index `categories_name_trgm_idx` on `(name gin_trgm_ops)` for substring search.

S4. Alter `public.products`: add nullable `category_id uuid` referencing `public.categories(id) ON DELETE RESTRICT` (`products_category_id_fkey`) and partial B-tree index `products_category_id_idx` on `(category_id) WHERE category_id IS NOT NULL`. Both `product` and `service` kinds may have a category (no service exclusion constraint).

S5. Categories CRUD API under `/api/v1/categories` with the same auth as `/products` (`AuthUser`: `owner` / `manager`):
- `GET /api/v1/categories`: paginated list (`search`, `include_inactive`, `limit`, `offset`) returning `{ items, limit, offset, total }`, each item carrying `product_count`.
- `POST /api/v1/categories`: creates a category (`name`, `description`), returns `201 Created` with full `CategoryResponse`. Rejects blank/too-long name (`422`) and case-insensitive duplicate name (`409`).
- `GET /api/v1/categories/{id}`: returns `200 OK` with `CategoryResponse` (including `product_count`) or `404`.
- `PATCH /api/v1/categories/{id}`: updates `name`, `description` (tri-state via `present_option` so `null` clears), and `is_active` (allows reactivation with `true`); returns `204 No Content`, `404` if missing, `422` on invalid name, `409` on duplicate name.
- `POST /api/v1/categories/{id}/deactivate`: idempotent soft-deactivate (`is_active = false`), returns `204 No Content` or `404`. Existing products keep their `category_id` FK; new assignments to an inactive category are rejected with `422`.

S6. Product-category integration on `/api/v1/products`:
- `ProductResponse` carries `category_id: Option<Uuid>` and `category: Option<CategorySummary { id, name }>` across `GET /products`, `GET /products/{id}`, `GET /products/search`, and `GET /product-groups/{id}` members.
- `POST /api/v1/products` accepts optional `category_id` for both products and services; rejects missing (`422`) or inactive (`422`) category inside the same transaction (`FOR KEY SHARE`).
- `PATCH /api/v1/products/{id}` accepts tri-state `category_id` via `present_option` (`Option<Option<Uuid>>`): omitted preserves existing (even if that category was later deactivated), `null` clears to `NULL`, `Some(uuid)` validates active category when changing. Updating `category_id` alone does not trigger `product_groups` cost-sync locks.
- `GET /api/v1/products` accepts optional `category_id` query filter (updating `total` accurately and combining with `search`, `kind`, `include_inactive`, `group_id`).

S7. Generated files & docs stay in sync: `make prepare` (`.sqlx/` with `--all-targets`, verified with `SQLX_OFFLINE=true cargo check --all-targets`), `make fe-schema` (`openapi.json` and `frontend/src/lib/api/schema.d.ts`), and `docs/catalog.md`.

S8. Frontend categories management & product integration on `/products`:
- `frontend/src/lib/api/client.ts`: `Category` type aliases, category CRUD methods, and `categoryId` filter param on `listProducts`.
- `category-panel.svelte` and `category-dialog.svelte` on `/products` (mirroring `product-group-panel.svelte` and `product-group-dialog.svelte`) supporting list, create, edit, deactivate, reactivate, and product count display.
- `/products` filter bar includes a category `<select>` backed by URL `category_id` param, and the products table displays the product's category.
- `product-drawer.svelte` includes a category `<select>` for **both** `product` and `service` (active categories plus current category even if inactive), sends tri-state `category_id` on edit, and displays category in read-only view.
- Full i18n in `frontend/src/lib/i18n/en.ts` and `es.ts` (with `tp()` plurals `_one`/`_other`), English-only everywhere else.

S9. Verification: RED->GREEN tests in `tests/catalog.rs`, OpenAPI & schema tests, `make check`, `make fe-build`, `SQLX_OFFLINE=true cargo check --all-targets`, and one independent read-only end-of-feature verifier (Risk: item 3).

## Tasks

- [x] T1 (S1-S5, S9) — DB migration `0007_add_categories` + Categories CRUD API + OpenAPI + `.sqlx` + tests | route: inline (sequential) | risk: item 3 | commit: `f60bdf8`
- [x] T2 (S6, S7, S9) — Product-category backend integration + OpenAPI + `.sqlx` + `docs/catalog.md` + tests | route: inline (depends on T1) | risk: item 3 | commit: `b29ea70`
- [x] T3 (S8, S9) — Frontend categories UI, `/products` filter, `product-drawer` selector, i18n, checks & build | route: inline (depends on T2) | risk: item 3 | commit: `c5c81bc`
- [x] T4 (S1-S9) — Independent read-only end-of-feature verification against `main` | route: delegated verifier | risk: item 3 | commit: verified (`c5c81bc`)

## Log

- L1 (2026-12-05): User request verbatim: "agrega una tabla de categorías para organizar los productos"
- L2 (2026-12-05): User confirmations verbatim:
  - Scope: "(Recommended) Full-stack completo: migración SQL, CRUD API, filtro/asignación en productos, OpenAPI, i18n y tests"
  - Model: "(Recommended) Plana 1:N (KISS): cada producto o servicio puede tener una categoría opcional (products.category_id), sin subcategorías, con desactivación lógica (is_active) como product_groups"
- L3 (2026-12-05): Created branch `feat/product-categories` off `main` (`114f71e`) and initialized this feature document.
- L4 (2026-12-05): Completed T1 (`f60bdf8`): migration `0007_add_categories.{up,down}.sql` applied, `/api/v1/categories` CRUD + deactivate/reactivate, OpenAPI + `.sqlx` + `schema.d.ts`, `cargo test --test catalog categor` (2 passed), `tests/openapi` (3 passed), `tests/schema_baseline` (1 passed), `clippy -D warnings` clean.
- L5 (2026-12-05): Completed T2 (`b29ea70`): wired `products.category_id` + `CategorySummary` across all 4 product queries, `create_product_with_relations`, `update_product_with_relations` (tri-state PATCH + `FOR KEY SHARE` validation), `list_products_filtered` (`category_id` filter), updated `docs/catalog.md`, regenerated `.sqlx/`, `openapi.json`, `schema.d.ts`; verified 87/87 `tests/catalog.rs`, 3/3 `tests/openapi.rs`, 1/1 `tests/schema_baseline.rs`, `clippy -D warnings`, `SQLX_OFFLINE=true cargo check --all-targets`.
- L6 (2026-12-05): Completed T3 (`c5c81bc`): added `Category` client types & CRUD methods + `categoryId` filter, `category-dialog.svelte`, `category-panel.svelte`, `/products` filter bar & category column, `product-drawer.svelte` category selector (both products & services) and read view, `en.ts`/`es.ts` i18n; verified full `cargo test`, `frontend` `npm test` (49/49), `svelte-check` (0 errors/warnings), `npm run build`, `clippy -D warnings`, `SQLX_OFFLINE=true cargo check --all-targets`.
- L7 (2026-12-05): Completed T4 independent read-only verification (`338e756e-2704-42f7-b16f-bdbfc627c2a6`): NO BLOCKERS across S1–S8, `frontend npm test` 49/49 passed; parent spot-checked `SQLX_OFFLINE=true cargo check --all-targets`, `clippy -D warnings`, and `svelte-check` on `HEAD`.
- L8 (2026-12-05): User selected `stacked-to-main` delivery strategy and authorized push + PRs:
  - PR #232 (`feat/product-categories-01-schema-crud` -> `main`, commit `f60bdf8`, 1,050 authored lines)
  - PR #233 (`feat/product-categories-02-product-link` -> `feat/product-categories-01-schema-crud`, commit `b29ea70`, 498 authored lines)
  - PR #234 (`feat/product-categories-03-frontend` -> `feat/product-categories-02-product-link`, commits `c5c81bc` + `50aa4b3` + log update, ~625 authored lines)
