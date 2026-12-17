# Product group shared price

Adds a third product-group policy next to `share_cost` and `share_category`: a group can own
one sale price for all of its members, enforced by propagation instead of a stored value on the
group row. This supersedes the earlier "no `share_price`" note in `odd/tasks/product-groups.md`
S3 at the user's request.

Branch: `feat/product-group-shared-price`

## Specs

S1. User request (verbatim): "claro hiciste lo que te pedi y funciona bien, pero yo me olvide de
comentarte de que la regla de precio costo tambien viva en el precio de venta para los grupos de
productos. Se puede implementar sin generar conflicto o bugs?"

S2. Decision (offered as options and selected by the user): "Nuevo interruptor por grupo
(share_price)" — "Como share_cost: cada grupo decide si comparte precio. Al activarlo con precios
distintos se exige un precio único (422); desde ahí todo cambio de precio se propaga con
confirmación." Existing groups default to `share_price = false` and behave unchanged until the
policy is enabled.

S3. Schema: a new migration adds
`product_groups.share_price boolean NOT NULL DEFAULT false` with a column comment, plus its
reversible down migration, following the repository's current baseline-plus-new-migration
convention. Never edit `migrations/0001_init.sql`. The shared price is derived from the members
(single distinct non-null member price when they agree), never stored on the group row, exactly
like the shared cost. Regenerate the SQLx cache when new query macros are added.

S4. Group policy writes mirror `share_cost` and `share_category` (`docs/catalog.md`,
`src/catalog/service.rs`, `src/catalog/repository.rs`, `src/catalog/handlers.rs`,
`src/catalog/model.rs`, `src/catalog/validation.rs`):
- group create/edit accepts `share_price`; product group response/summary and `ProductResponse.group`
  carry `share_price`;
- group PATCH accepts an optional unifying `price` only when the resulting `share_price` is
  `true` (`422` otherwise, mirroring `a unifying cost requires share_cost`);
- enabling `share_price` on members carrying different non-null prices without `price` answers
  `422`; with `price` every member, inactive ones included, receives it; members with no prior
  price do not block enabling and adopt the unifying price;
- disabling `share_price` rewrites nothing: members keep the price they already share.

S5. Product writes under `share_price`:
- on a member of a `share_price = true` group with at least one sibling, a request whose
  resolved `price` changes (whether supplied by `price`, derived by `markup_percent`, or moved by
  the cost-to-price ratio of a cost edit) is a group write: without `confirm_group_sync` it
  answers `409` naming the sibling count and writes nothing; with it, the resolved sale price is
  written to every member, inactive ones included;
- when `share_cost` is also enabled on the same group, a cost propagation carries the group's
  shared sale price instead of recomputing each sibling's old margin ratio, so the shared-price
  invariant holds;
- creating a product in, or moving a product into, a `share_price` group inherits the group's
  shared price when the request omits `price`; a conflicting explicit price answers `422`
  (a create or unconfirmed move cannot propagate), and a confirmed PATCH move unifies the target
  group to the explicit price; leaving a group never rewrites the group left behind;
- an edit that keeps the stored price needs no confirmation; lock ordering stays
  `product_groups` ASC → `products` ASC, and every policy lock/read gate includes `share_price`;
- when several policies change in one save, one `confirm_group_sync` covers all of them and the
  server guard order is cost, then price, then category (matching the UI warning order).

S6. Bulk pricing and purchase cost-change integration:
- `POST /api/v1/products/bulk-pricing` expands, locks and updates every member of an involved
  `share_price` group (inactive ones included). Two requested items in the same `share_price`
  group naming different sale prices answer `422`; one named price is written to every member
  even when only the price changes relative to cost. If no price is named, the group's current
  shared price is preserved (falling back to the existing ratio rule only when the group has no
  shared price yet). Sibling price rewrites require `confirm_group_sync: true` (`409` otherwise).
  The existing `share_cost` behavior at the baseline remains intact for groups without
  `share_price`: a single named price spreads with a confirmed cost change, conflicting prices
  or no named price keep each sibling's margin ratio.
- `POST /api/v1/purchases/{id}/complete` reports `group_sync` for products in a group with
  `share_cost` or `share_price` (and at least one sibling); `group_sync` reports `share_cost` and
  `share_price` booleans so the drawer knows the policy. In the batch pricing drawer, selected
  rows in the same `share_price` group with differing prices are a blocking conflict; applying
  one row propagates its price to every member of the group.

S7. UI and copy:
- group dialog offers a `share_price` toggle with the same reveal/disable rules as `share_cost`
  and `share_category`, plus a localized unifying price input shown only when editing an existing
  group;
- group panel and product drawer surface a localized shared-price badge;
- product drawer's confirmation predicate (`frontend/src/lib/product-groups.ts`) includes the
  price policy, compares the resolved next price (including markup-derived prices), and its
  warning names every changing policy in cost → price → category order; one consent covers all;
- purchase review drawer blocks conflicting price inputs in a `share_price` group, blocks
  sending differing prices for one group, and its notices describe the shared-price update;
- all copy is localized in `frontend/src/lib/i18n/en.ts` and `es.ts`, replacing the statement
  that variant sale prices are always independent; the e2e probe
  `frontend/e2e/product-groups.cjs` covers the new policy.

S8. Docs and gates: `docs/catalog.md`, `docs/data-model.md`, `docs/glossary.md`,
`docs/purchases.md`, and `README.md` describe `share_price` next to the other policies; regenerate
`openapi.json` and `frontend/src/lib/api/schema.d.ts` with `make fe-schema` (never hand-edit
them); tests assert observable effects (status, detail, unchanged stored rows on rejection,
inactive-member propagation) and cover the cases each rule names; run `make check` and the
product-groups e2e probe.

Risk: item 1 (a schema migration and a group rule that rewrites stored member prices).

## Tasks

| ID | Specs | Route | Commit |
| --- | --- | --- | --- |
| T1a | S3, S4 | gentle-ai-worker (backend core implementation + migration + OpenAPI/TS schema) | `ea3ec4f` |
| T1b | S3, S4 | gentle-ai-worker (SQLx offline query cache refresh) | `f31f511` |
| T1c | S8 | gentle-ai-worker (core docs, README, data model, glossary, task log) | `ac19a3e` |
| T1d | S5, S8 | gentle-ai-worker (catalog integration tests for the full share_price rule) | `888f0c3` |
| T2 | S6, S8 | gentle-ai-worker (backend bulk pricing + purchase cost-change integration, tests, docs, schema regen) | `ccfed69` |
| T3 | S7, S8 | gentle-ai-worker (frontend dialog, panels, product drawer predicate, purchase review drawer, client types, i18n, unit tests, e2e probe) | `53088a5` |
| T4 | S1-S8 | gentle-ai-verify (independent read-only verification over the whole rule; Risk: item 1) | no blocking findings (probe suite 12 backend + 13 frontend probes, all S1-S8 PASS) |

## Log

L1 (user): "claro hiciste lo que te pedi y funciona bien, pero yo me olvide de comentarte de que la regla de precio costo tambien viva en el precio de venta para los grupos de productos. Se puede implementar sin generar conflicto o bugs?"

L2 (decision, selected from options): "Nuevo interruptor por grupo (share_price)" — the group owns one sale price when the flag is on; enabling on divergent members needs a unifying price (`422` without one); price edits propagate with the same confirmation as cost.

L3 (explorer map `mxqzlruo-1-uaea`): `migrations/` holds only the squashed `0001_init.sql` baseline with `share_cost` and `share_category` on `product_groups`; the mirror adds a new migration plus applies the policy across `src/catalog/{model,repository,service,validation,handlers}.rs`. Policy lock/read gates are `group.share_cost || group.share_category` (`src/catalog/service.rs:194,599,676`, `repository.rs:1480-1486`); group CRUD and product create/update propagation follow the existing cost/category paths. Bulk pricing (`src/catalog/service.rs:1223-1465`) currently only expands `share_cost` groups and propagates a chosen price only with a confirmed cost change; purchase `group_sync` only reports `share_cost` (`src/purchases/repository.rs:1143,1173-1187`). Frontend surfaces are `product-groups.ts` (two-policy predicate), group dialog/panel, product drawer warnings/badges, purchase cost review drawer, i18n en/es, and `frontend/e2e/product-groups.cjs`. Pitfalls: cost propagation recomputes sibling margins (must preserve shared price), markup edits resolve a price, and existing two-policy UI/warnings/tests assume exactly two policies.

L4 (T1 delivered, `f2b6744`): backend core landed: reversible `0002_add_product_group_share_price.{up,down}.sql`, `share_price` through model/repository/service/validation/handlers, group PATCH unifying `price`, product create/edit/move propagation with cost→price→category guard order, shared-price preservation when `share_cost` propagates, six new catalog integration tests, regenerated `.sqlx` cache + OpenAPI/schema, and core docs. Worker evidence: `cargo test --test integration catalog` 124 passed, full `cargo test` 637 integration tests passed, fmt/clippy clean. Bulk pricing and purchase integration intentionally remain for T2.

L5 (T2 delivered, `31c5aaf`): bulk pricing now expands/locks `share_price` groups (inactive included), rejects conflicting named prices with `422` (`BulkPricingGroupPriceConflict`), applies one named price to every member even when cost is unchanged, requires `confirm_group_sync` for sibling price rewrites (`409`), preserves the shared price when no price is named and carries it through `share_cost` cost propagation. Purchase `PurchaseCostChangeGroupSync` gained `share_cost`/`share_price` booleans and detects either policy; OpenAPI/TS schema, SQLx cache and docs regenerated. Worker evidence: new shared-price tests failed RED before the fix, then `purchase_cost_updates` 13 passed, `catalog` 124 passed, full `cargo test` 641 integration + 181 lib tests passed, fmt/clippy clean.

L6 (T3 delivered, `1148d80` after review correction): frontend adds the group-dialog `share_price` toggle and edit-only unifying price, shared-price badges in panel/product drawer, product-drawer warning generalized to cost→price→category with one consent and resolved next price (including markup/cost-ratio), purchase review drawer blocks differing effective prices in a `share_price` group with localized notices, client types and en/es copy updated, and the product-groups e2e probe covers SP1/SP2. Worker evidence: RED on new predicate tests before implementation, then 131 frontend unit tests passed, svelte-check 0 errors/0 warnings, production build ok, `scripts/e2e.sh product-groups` 36/36 checks passed.

L7 (T4 delivery, verifier `mxr20m5y-5-84k0`): independent verification passed every S1-S8 with no blockers and no spec gaps. Evidence included reversible 0002 up/down on a live DB, exact 422/409 details and unchanged rows on rejection, guard order cost→price→category, shared-price preservation on share_cost propagation, bulk price-only propagation/conflict/preservation and share_cost-only baseline equivalence, purchase group_sync booleans, frontend 13 predicate/drawer probes, OpenAPI/schema byte-identical regeneration, and e2e 36/36. Only note: price/markup edits now lock the group row, which S5 mandates. Focused verifier probes: 12 backend + 13 frontend pass. Parent final gate after all commits: `cargo fmt --check`, `SQLX_OFFLINE cargo clippy -D warnings`, full `cargo test`, frontend tests, `svelte-check` and build all exit 0; `scripts/e2e.sh product-groups` 36/36 in T3.

L8 (native review per commit, initial history): T3 candidate `31c5aaf..1148d80` (lineage `review-af5cf4398db5cb53`) was reviewed and approved after one bounded correction: the reliability finding `R3-001` proved blank sale-price inputs skipped shared-price conflict detection; corrected `effectiveSalePrice` to resolve blank inputs from the row's new-cost `suggested_price` (current price fallback) and added conflict tests (49 authored diff lines, within the 60-line correction plan), retried targeted validation approved, acknowledged and burned. Advisory findings (non-blocking, separate later work): `R2-001` product-drawer warning copy reads from `form.price` while the confirmation predicate uses `resolvedNextPrice`; `R2-002` `pendingSyncCopy` policy-subset dispatch is a boolean ladder easy to mis-wire. T2 candidate `f2b6744..31c5aaf` (lineage `review-38c3d6f9d2441c2e`) was reviewed and approved after one transient reviewer transport failure (fresh STATUS reoffered the same group, retry succeeded), refuter required and completed, acknowledged and burned. Advisory findings: `R2-001` `src/purchases/handlers.rs` doc comment for `group_sync` should match the new either-policy meaning (non-blocking readability); `R3-001` SQLx `.sqlx` cache claim refuted (query entry regenerated in `31c5aaf`). T1 candidate `0fb69f5..f2b6744` (lineage `review-b4aceaede3730cd8`) could not start: provider preflight stopped with `lens_context_budget_exceeded` (28 files, 1873 insertions / 317 deletions); `mutation_outcome: none`, no review authority created. It must be split into smaller chained commits before native review. `0fb69f5` keeps its earlier stopped escalation lineage and was not re-submitted.

L9 (T1 split and re-review, final history): T1 was split into four reviewable commits: T1a `ea3ec4f` core implementation + generated API schema, T1b `f31f511` SQLx cache, T1c `ac19a3e` docs/task log, T1d `888f0c3` catalog tests; T2/T3/docs were replayed onto the new base preserving relative trees (T2 `ccfed69`, T3 `53088a5`). Native reviews on the split chain: T1a review `review-08f61f9ebc5b2d28` found critical `R3-001` (moving a product into a group sharing cost+price with only `markup_percent` could judge the price against the old cost, rejecting a valid move or propagating the old-cost price with confirm). Corrected `update_product` to resolve a stated price/markup from the final inherited cost before the shared-price guard and added a regression integration test (89 diff lines <=90 plan); targeted validation approved, acknowledged and burned. T1a advisories: `R2-001` duplicate shared-price rewrite path in the same confirmed cost+price update; `R2-002` `price_write` naming narrower than all price movement; `R2-003` `GroupSharedPrice` message suggests `confirm_group_sync` in create flow where no flag exists; `R3-002` test-side changes in T1a add no share_price behavior assertions until T1d. T1b `review-5ce8bca90980404a` approved directly (no blockers). T1c docs-only committed in low-risk review (`review-e4675ab99ba95d73`, auto-approved closed, no lens). T1d `review-67870602f5e26d8d` approved with advisories: `R3-001` confirmed move does not read back moved group_id; `R3-002` leave does not assert group_id null; `R3-003` agreed-price enable does not assert group share_price true; `R3-004` rejected conflict updates do not assert category unchanged. T2 re-review after rewrite `review-c3050a105c23e02d` approved (advisory `R2-001` task ledger lagged T2 evidence, addressed here). T3 re-review after rewrite `review-a55857cc50db9a1e` approved (advisory `R2-001` consent copy still reads form.price while guard uses resolved nextPrice). All approvals acknowledged and burned; T4 independent verifier pass remains valid for behavior, and final gate rerun covers the corrected tree.
