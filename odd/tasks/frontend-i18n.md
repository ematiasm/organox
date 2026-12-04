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
| T4 | Enum label map, HTTP error fallbacks, `/login` and `/setup` | S5, S10 | inline | `feat(frontend):` |
| T5 | Migrate catalog domains: products, customers, suppliers | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T6 | Migrate admin and payment settings | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T7 | Migrate operations in two commits: POS/sales/credit note, then purchases/returns/movements | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T8 | Migrate accounts and reports in two commits: account panel, then receivables/payables | S3, S5, S7, S8 | inline | `refactor(frontend):` |
| T9 | Full verification and the i18n E2E | S5, S9, S12 | inline | `test(e2e):`

Every task landed inline or through one bounded worker per slice; no slice ran
in parallel with another, because their catalogs are the same two files.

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

L8. Two decisions taken inside T4 and recorded here rather than improvised per
slice:

- The enum label map is a mechanism plus a registry, not one big table built in
  advance. T4 ships `enums.ts` with `ROLE_LABEL` and `labelKey()`, because the
  shell was already rendering `owner` and `manager` raw; each domain registers
  its own map the first time a screen needs it (`PRODUCT_KIND_LABEL`,
  `MOVEMENT_REASON_LABEL`, `CUSTOMER_ENTRY_LABEL`, `SUPPLIER_ENTRY_LABEL`,
  `ACTIVE_LABEL`). Defining all of them up front would have shipped dead keys
  that no test forces into agreement with a screen.
- The generic HTTP fallbacks live in `src/lib/api/errors.ts`, not in `client.ts`.
  `describeError` is the one place a failed request becomes text, and keeping the
  fetch layer free of the reactive facade is worth one small extra module: an
  error the client also logs must not depend on the active language to exist.
  `ApiError`'s own `message` stays developer-facing and English.

L9. T7 and T8 were each split in two commits. The plan grouped them by domain,
but the point-of-sale slice alone rewrote three screens of 400+ lines each, and a
reviewer reading one commit should be able to hold it. The splits fall where the
screens stop sharing state: POS/sales/credit note, purchases/returns/movements;
account panel with its document dialog, receivables/payables with the aging
report.

L10. What the i18n E2E found that no static check could:

- `app.html` declared `lang="en"` while `LOCALE_TAG` maps to `en-US`, so the
  pre-hydration value disagreed with the one the layout effect enforces. It now
  declares `en-US`; `lang="en"` was not wrong as a language, but two sources for
  one attribute is how the third locale drifts.
- The language switch lives in the account menu next to the theme toggle, so it
  is not reachable without opening that menu. That is a discoverability decision,
  not a defect, but the E2E has to open the menu and the first draft assumed a
  visible button.
- The product drawer opens from the row, not from a URL parameter; the first
  draft navigated to `?id=` and waited for a sheet that never opened.

L11. Verification actually observed, per task and at the end:

| Commit | Task | Evidence |
|---|---|---|
| `0c5d51b` | T1 | 10 unit tests green; `svelte-check` 0/0 |
| `2b7adc1` | T2 | 6 unit tests green; differential over 79 call results against the previous module: 78 identical, 1 intended, 0 regressions |
| `90d493c` | T3 | `svelte-check` 0/0; `fe-build` writes the site |
| `1587f6d` | T4 | `svelte-check` 0/0; 16 unit tests green |
| `33460cb` | T5 | same, plus no `toLocaleString`/`Intl.NumberFormat`/`when()` left in the six files |
| `da41f4d` | T6 | same, four screens clean of the same three patterns |
| `64b330c` | T7a | same, three screens clean |
| `8f91eb7` | T7b | same, three screens clean |
| `2ab4e43` | T8a | same, two files clean |
| `948e44e` | T8b | same; `account-aging-report.ts` keeps importing types only, so it stays runnable under `node --test` |

Residual scan at the end: `function when(` 0, `toLocaleString(` 0,
`Intl.NumberFormat('` 0, and `en-US` appears only in `i18n/core.ts` and in
`i18n/core.test.ts`, where pinning the literal tag is the point of the test.

L12. The i18n E2E (`frontend/e2e/i18n.cjs`) passes 13/13 against the real server,
the dev database and the built site: default `en-US` in a fresh browser, English
copy, `1,500.50` grouping, live switch to `es-AR` with Spanish copy, `1.500,50`
grouping from the same stored value, persistence across a reload, the `es-AR`
date in the drawer, `12,50` stored as `12.50`, `1.500` refused with the rule and
never sent, and the switch back to English.

L13. Known limit, not fixed: the account panel translates ledger entry labels
when it builds the ledger, so a language switch relabels them on the next load
rather than instantly. Every other surface, including the sidebar and the
tables, follows a live switch. The cost of the fix is reworking how the ledger
rows are derived, which is unrelated to i18n and would enlarge this feature.

L14. Delivery shape: twelve commits on `feat/frontend-i18n`, ~6,200 authored
changed lines including this document and `AGENTS.md`. Publishing decisions
(one PR or chained slices) belong to the owner; the commits already split where
a reviewer would stop reading.

L15. Native review, and its real limit. The branch as one candidate exceeds the
provider's reviewer context budget: `review.start` stopped with
`lens_context_budget_exceeded` before creating any authority, which is the
provider saying "split it", not a defect in the change. Following that stop's own
guidance, the worktree was moved to the risk-carrying commit and the review ran
as a bounded candidate: `2b7adc1` (the shared money/percentage parser plus
`normalizeDecimalInput`), lenses `risk` and `reliability`, medium tier, two
reviewers, both admitted, `approved`, acknowledgement consumed.

The other nine slices were not reviewed individually. Each one needs its own
candidate because a range review projects the whole worktree, and the branch-wide
candidate cannot fit. They are copy migrations plus formatting call swaps: no
parser, no storage, no contract change. Whether that is enough coverage is the
owner's call, and it is the reason the delivery shape matters here: chained
slices, each a reviewable candidate, would make the remaining nine reviewable
under the same budget that refused the branch.

L16. E2E evidence, against the built site, the dev database and the real API:

| Script | Result |
|---|---|
| `nav-shell.cjs` | 19/19 |
| `drawer.cjs` | 16/16 |
| `customers.cjs` | 14/14 |
| `users.cjs` | 16/16 |
| `payments.cjs` | 14/14 |
| `sales.cjs` | 30/30 |
| `purchase-returns.cjs` | 7/7 |
| `pos-customer.cjs` | 23/23 |
| `i18n.cjs` | 13/13 |
| `account-actions.cjs`, `accounts-164.cjs`, `report-search.cjs` | green |

One caveat worth recording instead of hiding: running the twelve back to back
makes the later ones fail at *login*, not at any assertion. `users.cjs`
deliberately submits wrong credentials, the backend counts them, and the next
script gets `429` with `Retry-After: 139`. Each script passes when the account is
not locked. That is suite ordering against a rate limiter, and this change
touches no auth path: the failures reproduce as a login timeout on a page whose
only change is copy.

L17. The core slice's review returned five non-blocking findings. All five were
actable, and all five are fixed. They land as their own commit on top of the
chain instead of inside the slice that owns the code: rewriting ten published
branches would force a rebase of every child and invalidate the commit each PR
was reviewed at. Every PR keeps the diff it was reviewed with; this one carries
the corrections, and the file each fix touches is the one named below.

| Finding | What it said | Fix |
|---|---|---|
| R2-001 | The sync comment obliged a file outside the candidate to stay in sync | `core.ts` states the invariant (a pre-hydration reader duplicates the map) and points at S9; the file-specific note stays in `app.html`, where the duplicate actually lives |
| R2-002 | A caller's `params.count` silently overrode the count that selects the plural variant | `interpolate(..., { ...params, count })`: `count` is last and authoritative, pinned by a test |
| R2-003 | `PluralKey` stripped only `_one`, so a pair missing `_other` still compiled | `PluralKey` requires both variants; a `@ts-expect-error` case pins it through `svelte-check` |
| R3-001 | Locale default and persistence had no assertions, because the facade needs the Svelte compiler | The preference moved to a pure `storage.ts` (parse, read, write over a `Storage` slice) with its own test file; the facade only reads and writes through it |
| R3-002 | A key with segments after a leaf returned the leaf message instead of throwing | `resolve` consumes every segment and throws on a leaf with parts left, pinned by a test |

Unit tests went from 16 to 21, `svelte-check` stayed at 0 errors / 0 warnings,
`make fe-build` still writes the site, and the i18n E2E stays at 13/13 against
the real API, including the reload that exercises the moved storage code.
