# Accent- and word-order-insensitive search

Fold accents and case on both sides of every list search, treat whitespace as word
separators, and require every typed word to appear anywhere in the record's searched
fields. One shared SQL helper and one shared Rust normalizer keep every panel aligned.

## Specs

S1. "en el buscador de compras si tipeo azucar sin el acento, no me encuentra Azúcar.
Pasa lo mismo en ventas. cual es la mejor forma de porder parsear para que busque tanto
masyusculas, minusculas, acentos, espacios?" — a search term matches case- and
accent-insensitively (`azucar` finds `Azúcar`), in every search that shares
`crate::search`.

S2. "si quiero encontrar "Azúcar Chango", buscando "chango azucar" tambien encuentre? Es
decir, que tenga la posibilidad de encontrar sin importar el orden de las palabras." —
whitespace separates words; each typed word must match somewhere in the record's
searched fields, regardless of order.

S3. "si incluilo y arranca con la implementacion en una nueva rama" — delivered on a
new branch, `feat/accent-insensitive-search`.

S4. Existing contract stays: `%`, `_` and `\` typed by an operator are literal text, never
wildcards, and a blank box means no filter.

## Tasks

T1 | S1, S2 | inline | `migrations/0002_unaccent_search.sql`: `unaccent` extension and
`public.search_matches(text[], text)` (null tokens pass, every token must match).
T2 | S1, S2, S4 | inline | `src/search.rs`: `normalize` trims, drops control chars,
collapses whitespace runs and cuts at the bound; `contains` returns one escaped
`%token%` per word.
T3 | S1, S2 | inline | Services and repositories switch the pattern from `Option<&str>`
to `Option<&[String]>` and every `ILIKE` site to `public.search_matches(...)` with a
`concat_ws` haystack (catalog, customers, suppliers, accounts, purchases, payments).
T4 | S1, S2, S4 | inline | Tests: unit tests in `src/search.rs`; API tests that
`azucar` finds `Azúcar` and `chango azucar` finds `Azúcar Chango` in customers, catalog,
purchases and payments.
T5 | S1-S4 | inline | Regenerate `.sqlx/` offline cache and run `make check`; commit work
units on the branch. Commits b148d32, 6cf4e9d, 35f79f9, e4d3f88, 22fdeeb.

## Log

L1. "Consulto porque encontré que en el buscador de compras si tipeo azucar sin el acento,
no me encuentra Azúcar. Pasa lo mismo en ventas. cual es la mejor forma de porder parsear
para que busque tanto masyusculas, minusculas, acentos, espacios?"

L2. "si, vamos a implementar, pero antes de continuar otra consulta: es posible sin mucha
ingieneria ni tradeoff poder implementar un buscador que tambien resuelva busquedas como
por ejemplo si quiero encontrar "Azúcar Chango", buscando "chango azucar" tambien
encuentre? Es decir, que tenga la posibilidad de encontrar sin importar el orden de las
palabras."

L3. "si incluilo y arranca con la implementacion en una nueva rama"

L4. Evidence (map): every search goes through `src/search.rs` (`normalize`, `contains`)
into 68 `ILIKE` sites across `src/catalog/repository.rs`, `src/customers/repository.rs`,
`src/suppliers/repository.rs`, `src/customer_accounts/repository/reads.rs`,
`src/supplier_accounts/repository/reads.rs`, `src/purchases/repository.rs` and
`src/payments/operational_reads.rs`. The frontend pickers search server-side
(`party-picker.svelte`, `product-picker.svelte`), so no browser-side filter compares
text; the sales module has no list search of its own (its searches are the product and
customer pickers hitting catalog and customers endpoints).

L5. Decision: verified on the compose Postgres 19 that `ILIKE ALL (array)` rejects an
`ESCAPE` clause, while `NOT EXISTS (SELECT 1 FROM unnest(...) ...)` accepts it and that
default backslash escaping matches `%` literally. A single helper
`public.search_matches(tokens text[], haystack text)` with callers building the haystack
via `concat_ws(' ', ...)` keeps the token logic in one place; tokens never contain a
space, so concatenation cannot create a cross-field match.

L6. Verification: the requested `cargo test --test customers --test catalog --test purchases --test payments --test account_reads` exited 101 because Cargo declares only the `config` and `integration` test targets (`autotests = false`); every test file is a module in `tests/integration.rs`. Fixed compile/format errors in the new tests (`tests/catalog.rs` extra `list_products` argument, `tests/purchases.rs` `Option<&str>` tuple inference) and formatted `src/search.rs`, `tests/catalog.rs`, `tests/customers.rs`. Focused runs against the compose DB passed: `DATABASE_URL=postgres://organox:organox_dev_password@localhost:5432/organox SQLX_OFFLINE=true cargo test --test integration customers::` 20 passed; `catalog::` 126 passed; `purchases::` 44 passed; `payments::` 35 passed; `account_reads::` 22 passed (0 failures). `make check` exited 0: fmt check clean, clippy clean with `-D warnings`, `SQLX_OFFLINE=true cargo test` integration 775 passed / 0 failed plus doc-tests 0, frontend tests 144 passed, `svelte-check` 0 errors/warnings, frontend build succeeded. `.sqlx/` needed no regeneration (offline compile passed). Docs touched: `docs/catalog.md`, `docs/customers.md`, `docs/suppliers.md`, `docs/purchases.md`, `docs/payments.md`, `docs/customer-accounts.md`, `docs/supplier-accounts.md`. Covers S1, S2 and S4; S3 is the existing branch `feat/accent-insensitive-search`.

L7. Slice boundary: the whole contract change started as one commit, and the native
review start refused it with `lens_context_budget_exceeded` (target
`sha256:cd73e5d13693cff04b78c7da54298a8b94ea4c240643ddedd9b6e198e93e9a9d`, no authority
created, no mutation). The change is therefore split into five chained work-unit commits
on `feat/accent-insensitive-search`, each fitting the reviewer budget and each compiling
offline with `SQLX_OFFLINE=true` and passing its module tests:
- `b148d32` shared helper, migration 0002, customers (also carries the transitional
  single-pattern `contains` used by not-yet-migrated modules);
- `6cf4e9d` suppliers and account reads (receivables/payables);
- `35f79f9` catalog (products, catalog search, groups, categories);
- `e4d3f88` purchases;
- `22fdeeb` payments and removal of the transitional `contains`.
Delivery shape (one PR vs. stacked PRs over these slices) stays a decision for the human
when publishing.

L8. Whole gate green on the complete tree (`make check` exits 0: fmt, clippy, 775
integration tests, 144 frontend tests, svelte-check, frontend build). Per-slice
verification: `b148d32` customers 20, `6cf4e9d` account_reads 22 + suppliers 15,
`35f79f9` catalog 126, `e4d3f88` purchases 44, `22fdeeb` payments 35, all 0 failed, each
after `SQLX_OFFLINE=true cargo check --all-targets` on a worktree at that commit. Branch
not pushed and no PR opened.
