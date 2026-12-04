# Frontend i18n — `en` by default, `es` at `es-AR` formatting

The frontend renders English copy and `en-US` formatting everywhere, because
`odd/tasks/english-default.md` (S4, S5) removed the Spanish UI and the `es-AR`
locale. This feature reintroduces a second locale without a dependency and
without touching the backend: a typed catalog pair, a pure formatting core that
runs under `node --test`, and reactive plumbing in Svelte 5 runes. It partially
supersedes S4 and S5 of `english-default.md`; that document stays as history and
its T5 stays as the record of the English migration.

## Specs

S1. Two locales, `en` and `es`, mapped to the regional tags `en-US` and
`es-AR`. No i18n dependency, no Vite plugin, no backend or API change.

S2. Default locale is `en` when no preference is stored, and it is never
inferred from `navigator.language`: user decision, "Default obligatorio cuando
`localStorage['organox-locale']` no existe: `'en'` (determinista para toda la
suite E2E; no auto-detectar `navigator.language`)".

S3. Repository policy changes with this feature (user decision, "Cambio de
política en `AGENTS.md` (aprobado por el dueño del repo)"): `AGENTS.md` permits
the Spanish UI catalog at `frontend/src/lib/i18n/es.ts`, and date, number and
money formatting follow the active locale. Code, i18n keys, comments, test
names, OpenAPI and commits stay strictly English.

S4. Catalog parity is a compile-time error, not a test: `en.ts` declares the
shape, `es.ts` is `satisfies Messages`, and `t()` rejects an unknown dotted key.
Node's type stripping forbids `enum`, `namespace` and parameter properties in
every module `node --test` imports (S11).

S5. Display money is grouped in both locales and always padded to two decimals,
with a leading minus and never parentheses: `1,500.50` in `en-US`, `1.500,50` in
`es-AR`, `-35.00` / `-35,00`. Exactness is not negotiable: money is never
converted to a float `Number` (user decision, "sin convertir a `Number` float").

S6. Input values are never localized. `formatCents` and `formatPercent` keep
returning the canonical wire form (`"35.00"`, `"1500.50"`) so prefills and
submissions keep working.

S7. Plural copy is chosen by `Intl.PluralRules`, not by `=== 1 ?` ternaries or
by concatenating `'s'`. Catalogs carry `key_one` / `key_other` and call sites
use `tp(key, count, params?)`. A sentence with two independent plural slots is
split into two segments.

S8. Numeric input accepts `.` or `,` as the single decimal separator, up to two
decimals for money and percentages and three for quantities, and rejects
thousands separators; the rejection message states the rule. Everything sent to
the API is normalized to a dot decimal (`normalizeDecimalInput`).

S9. `<html lang>` follows the active locale from the first paint: an inline
script in `app.html` reads the stored preference before hydration, and a
`$effect` in the root layout keeps it in sync on a live change. The toggle is a
visible control on the private shell, `/login` and `/setup`.

S10. Backend `problem.detail` stays English in v1 (user decision, "Errores del
backend (v1 non-goal)"); client-side validation and the generic HTTP fallbacks
(`401`, `403`, `404`, `429` with `retryAfter`, `5xx`, network) are translated.

S11. Unit tests run with zero dependencies: `npm test` is
`node --test 'src/**/*.test.ts'` on Node 26 type stripping, and `make fe-test`
runs it. `allowImportingTsExtensions` is enabled so `svelte-check` accepts the
`.ts` import specifiers Node requires.

S12. `make fe-test`, `make fe-check` and `make fe-build` are green, no
hardcoded `en-US` survives outside `i18n/core.ts`, and the existing E2E suite in
`frontend/e2e/` passes unchanged with the default `en`.

S13. Semantic quality of the Spanish prose is reviewed by a human, not asserted
by a test: user decision, "la calidad semántica de la prosa en español (`es.ts`)
se valida por revisión humana".

## Tasks

| ID | Task | Specs | Route | Commit |
|---|---|---|---|---|
| T1 | `AGENTS.md` policy, `tsconfig`, `npm test`, `make fe-test`, i18n core with plurals, unit tests | S1-S4, S7, S11, S13 | inline | `feat(frontend):` |
| T2 | `money.ts`: comma decimals, `normalizeDecimalInput`, doc comment, unit tests | S5, S6, S8, S11 | inline | `refactor(frontend):` |
| T3 | `app.html` pre-hydration, root layout effect, locale toggle, shell migration | S9, S10 | inline | `feat(frontend):` |
| T4 | Central enum labels, HTTP error fallbacks, `/login` and `/setup` | S5, S10 | inline | `feat(frontend):` |
| T5 | Migrate catalog domains: products, customers, suppliers | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T6 | Migrate admin and payment settings | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T7 | Migrate operations: POS, sales, credit note, purchases, returns, movements | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T8 | Migrate accounts and reports | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T9 | Full verification and the i18n E2E | S5, S9, S12 | inline | `test(e2e):` |

## Log

L1. Original user request:

> "que opinas de este plan de implementacion de idioma?"

followed by the implementation plan for `en`/`es` support with regional
`es-AR` formatting, no i18n library, and a phased migration of 28 `.svelte`
files.

L2. Plan review, three blockers accepted by the author before code:

- `node --test` requires `.ts` import specifiers, so `frontend/tsconfig.json`
  needs `"allowImportingTsExtensions": true`; otherwise `make fe-check` fails
  with TS5097.
- Type stripping only erases syntax: no `enum`, `namespace` or parameter
  properties in the modules the tests import.
- The 17 `inputmode="decimal"` inputs across 7 files are an explicit inventory,
  because `normalizeDecimalInput` applied to "editable forms" without a list
  leaves a `,` reaching Rust as a `422`.

L3. Two corrections applied to the plan before starting: the E2E case for a
comma amount must target an `inputmode="decimal"` input (`fill()` on
`type="number"` cannot write `12,50`), and quantities must go through
`formatNumber` with `maximumFractionDigits: 3`, never `formatMoney`, which pads
to two decimals and would drop a digit of `2.500` kg.

L4. Pluralization added to T1 rather than discovered later. The tree has 20+
`=== 1 ? 'singular' : 'plural'` ternaries across every domain, one of them
`${adapter.openNoun}s` in `account-panel.svelte:1185`, plus a `second`/`seconds`
case in the `429` fallback. `Intl.PluralRules` is in the platform, so this costs
no dependency.

L5. Inventories verified before writing, by command rather than by reading:
`grep -rn 'inputmode="decimal"'` gives exactly 17 in 7 files, `grep -rn 'function
when('` gives exactly 11, `grep -rn 'type="number"'` gives only `credit-note` and
`return`, and 0 decimal literals above 1000 exist in `frontend/e2e/`, so grouping
thousands breaks no existing E2E assertion.

L6. Baseline: branch `main` at `fc6026a`, working tree clean, Node `v26.13.1`,
`svelte-check` clean, no frontend test runner of any kind (no `test` script, no
`vitest`, no `*.test.ts`).

L7. Slice sizes, recorded so publishing can pick a shape: T1 landed as one
commit of 697 authored changed lines, because this document and the `AGENTS.md`
policy belong to it and it is the commit a reviewer must read first to
understand every later slice. It is the only slice over the ~400 line target;
T2 onward stay inside it.
