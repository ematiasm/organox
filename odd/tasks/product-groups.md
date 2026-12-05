# Product groups and variants

Group sellable products under one `product_groups` row (1:N) so retail variants and
cross-reference equivalents share a name, an optional shared cost, and a single search hit,
without touching the existing per-SKU tables.

Branch: `feat/product-groups`

## Specs

S1. `products` stays the atomic sellable/stockable SKU (the variant). Do **not** split it into
`products` + `product_variants`, do **not** add an e-commerce attribute matrix, and do **not**
add a generic rules engine. `stock_movements`, `sale_items`, `purchase_items`,
`credit_note_items`, and `purchase_return_items` remain untouched.

S2. Add `product_groups` above `products` with a `1:N` relationship (`products.group_id`
nullable FK). Standalone products and services have `group_id = NULL`. Both shapes must work:
retail variants (`"Gomitas Mogul Ositos"` -> `"Osito"`, `"Osito Extreme"`, `"Ositos Frutal"`)
and cross-reference equivalents (`"Oil Filter VW/Audi ..."` -> `Bosch 0986B00018`,
`Wega WO-370`, `Mann-Filter W 719/5`, `Mahle OC 47`), each keeping its own SKU, sale price,
stock ledger, and `min_stock`.

S3. Single explicit group policy: `share_cost boolean` on `product_groups` (default `false`).
Sale `price` always stays independent per product; there is no `share_price` policy.

S4. Schema work is a new migration created with `make new-migration NAME=add_product_groups`.
Baseline migrations `0001..0004` are never edited. The migration enables `pg_trgm` with
`CREATE EXTENSION IF NOT EXISTS pg_trgm;` and ships a reversible `.down.sql` (drop indexes,
constraints, column, table, then the extension last).

S5. `public.product_groups`:
`id uuid PRIMARY KEY` (NOT NULL), `name text NOT NULL CHECK (btrim(name) <> '')`,
`description text`, `share_cost boolean NOT NULL DEFAULT false`,
`is_active boolean NOT NULL DEFAULT true`, `created_at timestamptz NOT NULL DEFAULT now()`,
`updated_at timestamptz NOT NULL DEFAULT now()`. Follow the baseline naming conventions
(`product_groups_pkey`, `product_groups_name_not_blank`, `<table>_<col>_idx`) and mirror the
repository's existing `updated_at` convention for `products` (the UPDATE statements own the
timestamp; only add a trigger if `products` already relies on one).

S6. Alter `public.products`: add `group_id uuid NULL REFERENCES public.product_groups(id)
ON DELETE RESTRICT`, plus the check constraint preventing services from belonging to a group:
`kind <> 'service' OR group_id IS NULL`. Groups never mix stockable products with services.

S7. Indexes, exact names: partial B-tree `products_group_id_idx` on
`products (group_id) WHERE group_id IS NOT NULL`; `GIN` trigram indexes (`gin_trgm_ops`) on
`products (name)`, `products (sku) WHERE sku IS NOT NULL`, and `product_groups (name)` so
substring `ILIKE '%...%'` search scales.

S8. Group CRUD lives at `/api/v1/product-groups` with the same auth as `/products`
(`owner` / `manager`). `GET /api/v1/product-groups` is a paginated list (`search`,
`include_inactive`, `limit`, `offset`) carrying `member_count` per item and `total`.
Follow the existing limit/offset clamping conventions of the products list.

S9. `POST /api/v1/product-groups` creates a group (`name`, `description`, `share_cost`).
`GET /api/v1/product-groups/{id}` returns the group detail including its member variants with
calculated `stock` and `last_purchase_unit_cost`. `PATCH /api/v1/product-groups/{id}` updates
`name`, `description`, `share_cost`, `is_active`, plus an optional unifying `cost` when enabling
`share_cost`. `POST /api/v1/product-groups/{id}/deactivate` is an idempotent soft-deactivate;
assigning products to an inactive group is disallowed.

S10. `ProductResponse` gains `group_id` and a lightweight `group` summary (`id`, `name`,
`share_cost`), so a client can render membership without a second request.

S11. `POST /api/v1/products` accepts `group_id`. `PATCH /api/v1/products/{id}` sets, moves, and
clears membership with tri-state semantics: omitted = unchanged, `null` = remove from group,
`uuid` = assign/move group. `GET /api/v1/products` accepts an optional `group_id` filter.

S12. `products.cost` stays the read contract. Do not rewrite product reads with `COALESCE`.

S13. Lock ordering (deadlock prevention): whenever a transaction updates a grouped product's
`cost`, assigns a product to a group, or updates a group's `share_cost` flag, it locks the
`product_groups` row FIRST (`SELECT ... FROM product_groups WHERE id = $1 FOR UPDATE`) before
locking or updating `products` rows in the same transaction. Product rows of one group are
locked in ascending id order. At most one group row is locked per transaction.

S14. Propagate to all group members, including inactive ones, so reactivating a variant never
resurrects a stale cost.

S15. Explicit confirmation guard (backend + UI): `PATCH /api/v1/products/{id}` carries
`confirm_group_sync: bool` (default `false`). When the edit changes `cost` on a product in a
group with `share_cost = true` and the group has at least one sibling, a request with
`confirm_group_sync: false` is rejected with `409 Conflict` and the error detail includes the
sibling count. An edit that keeps the stored cost needs no confirmation.

S16. Interaction with the existing `cost` / `price` / `markup_percent` rule
(`src/catalog/service.rs`, `docs/catalog.md`): when `share_cost = false` existing behavior is
unchanged. When `share_cost = true` and `cost` is updated with `confirm_group_sync: true`:
the edited product applies the existing `resolve_cost_and_price` rule normally, and each sibling
receives the new `cost` AND applies
`resolve_cost_and_price(sibling.cost, sibling.price, new_cost, None, None)`, keeping each
sibling's own margin ratio when it already had a `cost` and `price`, and leaving its `price`
untouched when it had no prior `cost`. Editing only `price` or `markup_percent` never propagates
to siblings.

S17. Enabling `share_cost` on an existing group: toggling from `false` to `true` when members
currently have differing costs and no explicit target `cost` is provided returns
`422 Unprocessable Entity`. When `cost` is provided, all members are unified atomically
applying the same cost-change rule per member. Divergence means two or more distinct non-null
member costs; members with `cost = NULL` are unified by a provided target cost and do not
block enabling.

S18. Adding or creating a product in a `share_cost = true` group: when the group already has
members with a shared cost, a request that omits `cost` inherits the group's cost (applying the
cost-change rule to that product); a conflicting explicit `cost` is rejected with `422`
(a create cannot propagate; `confirm_group_sync` is a PATCH-only confirmation). Assignment also
rejects services (S6) and inactive groups (S9) with `422`.

S19. Catalog search matches escaped `crate::search::contains` across `products.name`,
`products.sku`, and `product_groups.name`.

S20. Searching a SKU or variant name surfaces the group and its sibling equivalents
(e.g. searching `"WO-370"` surfaces the group and `Bosch 0986B00018`,
`Mann-Filter W 719/5`, `Mahle OC 47` with stock). Searching a group name surfaces its members.

S21. The equivalents query is a two-stage CTE: filter and paginate matched catalog items
(groups + standalone products) FIRST, and run the `LEFT JOIN LATERAL` stock sum and
`last_purchase_unit_cost` subquery ONLY on the paginated rows so the paginated total
(`COUNT(*) OVER ()` computed before `ORDER BY`/`LIMIT`/`OFFSET`) stays accurate and performance
scales. Accurate totals also hold on an empty page (offset past the end).

S22. Regenerate OpenAPI and the TypeScript types with `make fe-schema`. Never hand-edit
`openapi.json` or `frontend/src/lib/api/schema.d.ts`; translate Rust doc comments instead.

S23. Catalog UI (`frontend/src/routes/(app)/products/+page.svelte` and
`frontend/src/lib/components/product-drawer.svelte`): create, edit, and deactivate product
groups, including the `share_cost` toggle that prompts for a unified cost when enabling on
divergent members; assign, change, or clear a product's group in the product drawer; view and
navigate to sibling variants with their stock and price. When editing `cost` on a product in a
group with `share_cost = true` and at least one sibling, show a clear confirmation warning
stating how many sibling variants will have their cost (and margin-linked price) updated, and
submit with `confirm_group_sync: true` only after the operator confirms.

S24. POS (`frontend/src/routes/(app)/pos/`): searching by group name, product name, or SKU
(e.g. `"WO-370"`) displays the matched item alongside its group equivalents with live stock and
price, so the operator can select an in-stock alternative in one click.

S24a. Resolved screen path: `frontend/src/routes/(app)/pos/` holds only a 307 redirect to
`/operations/pos`, so the POS work targets `frontend/src/routes/(app)/operations/pos/+page.svelte`
(the real screen; the redirect stays untouched). See L3.

S25. Every new string lands in `frontend/src/lib/i18n/en.ts` and
`frontend/src/lib/i18n/es.ts`; use `tp()` for pluralized sibling counts. English is the source
of truth and `es.ts` is checked against it with `satisfies`. Keys, comments, and every other
artifact stay English; `es.ts` is the only Spanish prose (S30).

S26. `docs/catalog.md` documents `product_groups`, `share_cost` semantics, lock ordering, and
search behavior, in the existing doc style.

S27. Backend integration tests in `tests/catalog.rs` cover: group CRUD, deactivation, and
service-in-group rejection; `share_cost = false` vs `true` with unconfirmed propagation (`409`),
confirmed propagation (including inactive siblings and each sibling's margin-preserving price
adjustment), price-only edits staying local, divergent enable (`422`), and member cost
inheritance on add/create; a concurrency test in the style of
`record_movement_waits_for_product_lock` (using `pg_locks`) proving concurrent cost updates to
sibling variants serialize on the `product_groups` `FOR UPDATE` lock; and search by group name,
product name, and SKU returning group equivalents with accurate pagination totals. Each backend
task lands the tests for the behavior it adds.

S28. Frontend tests: unit tests (node `--test`) plus e2e covering group creation, the shared
cost confirmation warning, and POS equivalent lookup.

S29. Verification: `make fe-schema`, `make prepare`, and `make check` (`cargo fmt`,
`cargo clippy --all-targets -- -D warnings`, `cargo test`, `fe-test`, `fe-check`) all pass
cleanly.

S30. Language convention (`AGENTS.md`): every artifact is English; the only Spanish prose is
`frontend/src/lib/i18n/es.ts`. Verbatim user quotes recorded in `odd/tasks/*.md` stay as written.

S31. (Fixes advisory `R1-cross-group-unify-deadlock`.) A transaction that moves a product out of a
`share_cost` group and into another must not deadlock with the symmetric move. Every affected
`product_groups` row this transaction will read or rewrite (the source it is leaving and the
destination it is joining) is locked before any `products` row, in ascending group id order, so
two crossing moves serialize instead of each holding a product row the other needs. At most two
group rows per transaction; a product that is not moving locks only its own group.

S32. (Fixes advisory `R4-d6-guard-rejects-non-cost-edits`.) The concurrent-membership abort
(`409 Conflict`) fires only for edits whose meaning depends on the group the product belonged to
when the request started: a patch that supplies `cost`, or that assigns/moves the product. A
name, SKU, description, `min_stock`, `is_active`, price-only or markup-only edit whose membership
moved while it waited proceeds (it writes exactly one product row and never reads or rewrites a
group), because the repository keeps `group_id` untouched unless the request assigns it.

S33. (Fixes advisory `R4-unbounded-group-serialization`.) The `product_groups` row lock is taken
only by transactions that can read or change the shared cost: a patch that supplies `cost`, a
patch that assigns/moves the product, and the group policy patch. Any other product edit locks
only its own row, so renames, SKU changes, `min_stock`/`is_active` toggles and price/markup edits
of grouped variants no longer queue behind an in-flight shared-cost write. `docs/catalog.md`
states this scope and that by design a shared-cost write serializes that one group for the
duration of its member rewrite (bounded by the group size, not by an invented cap).

S34. (Supersedes the source-group lock of S31.) A move must not hold the group it leaves.
PostgreSQL has no row unlock — a row lock lives until commit or rollback — so the deadlock is
prevented by lock ORDER at product granularity instead of by holding two group rows: a
transaction takes at most ONE `product_groups` row (the destination when the request assigns
one, otherwise the product's current group) and then locks, in a single statement ordered by
`id`, its own product row plus — when that group shares costs and its member set matters — every
member of that group. Two crossing moves therefore request product rows in the same global order
and one waits for the other at the first shared row instead of forming a cycle. The member set is
stable while the destination group row is held (a create, a move in and a group policy write all
take it), and a member that leaves during the wait no longer matches the member predicate and is
skipped by READ COMMITTED re-checking, so the old group's rewrite never resurrects it. `docs/catalog.md`
states that a move no longer freezes the group it leaves.

## Decisions

D1. Tri-state membership is `group_id: Option<Option<Uuid>>` in the PATCH DTO with a
`#[serde(default, deserialize_with = ...)]` double-option helper: `null` clears, omitted leaves
unchanged, a uuid assigns. `confirm_group_sync: bool` uses `#[serde(default)]`.

D2. The existing `/api/v1/products` list keeps its `ProductResponse` contract and gains
group-name matching in its `search` predicate (a product matches when its own name/SKU matches
or when its group's name matches). Group-aware equivalents are a new endpoint:
`GET /api/v1/products/search?search=&limit=&offset=` returning
`{ items: [CatalogItemResponse], total }` where a flat `CatalogItemResponse` carries
`kind` (`"group"` | `"product"`), an optional `group` summary, an optional `product` (the
matched standalone product), `matched_product_id` (the member whose name/SKU matched, when it
did), and `members: [ProductResponse]` (the group equivalents, each with stock and pricing;
empty for a standalone product). Flat fields keep the OpenAPI/TS types simple.

D3. Group detail returns `{ group: ProductGroupResponse, members: [ProductResponse] }`,
reusing the product response so members carry stock, price, cost, and `last_purchase_unit_cost`.

D4. A group's shared cost is derived from its members (no `cost` column on `product_groups`):
the single distinct non-null member cost when all non-null member costs agree, otherwise none.

D5. Sibling propagation writes `cost = $new_cost, price = COALESCE($computed_price, price)` so a
sibling without a prior cost keeps its price (S16), matching the repository's existing
`COALESCE` update style.

D6. The pre-read group of a product can change before its row lock is taken. After locking, the
handler re-reads `group_id`; if it no longer matches the locked group the transaction aborts with
`409 Conflict` ("the product group changed concurrently; retry the request"). No unbounded retry
loop.

D7. Group-level writes (create/assign/cost edit/`share_cost` enable) own their transaction and
take the group lock first (S13); `catalog::service` keeps the pricing rule in
`resolve_cost_and_price`, which is reused unchanged for the edited product and called per sibling
for propagation.

## Tasks

| ID | Specs | Route | Commit |
| --- | --- | --- | --- |
| T1 | S4-S7, S30 | gentle-ai-worker | `feat(catalog): add product_groups schema and trigram indexes` |
| T2 | S8-S11, S22 | gentle-ai-worker | `feat(catalog): expose product groups and membership` |
| T3 | S12-S18, S27 | gentle-ai-worker | `feat(catalog): propagate shared cost across group variants` |
| T4 | S19-S21, S26, S27 | gentle-ai-worker | `feat(catalog): resolve group equivalents in catalog search` |
| T5 | S22-S23, S25 | gentle-ai-worker | `feat(frontend): manage product groups in the catalog` |
| T6 | S24, S25, S28 | gentle-ai-worker | `feat(frontend): offer group equivalents in the point of sale` |
| T7 | S27, S29 | parent | verification only, no commit |
| T8 | S31 | gentle-ai-worker | `fix(catalog): order the group locks a crossing move takes` |
| T9 | S32, S33 | gentle-ai-worker | `fix(catalog): scope the group lock and the membership guard to cost writes` |
| T10 | S34, S31 | gentle-ai-worker | `fix(catalog): order product locks instead of holding the source group` |

Delivery: T1 -> T2 -> T3 -> T4 (backend, each with its `tests/catalog.rs` coverage and
`make prepare` refresh) -> T5 -> T6 (frontend) -> T7 (`make check`).
Pre-existing worktree edits in `frontend/e2e/nav-shell.cjs` and
`frontend/src/lib/components/app-shell.svelte` are NOT part of this feature: never stage them.

## Evidence

T1 — `25a38d8` `feat(catalog): add product_groups schema and trigram indexes`.
`migrations/0005_add_product_groups.up.sql` / `.down.sql`. Verified: `sqlx migrate run` applied,
constraint/index definitions read back from `pg_constraint`/`pg_indexes` (`products_group_id_fkey`
`confdeltype='r'`, `products_service_has_no_group`, all four indexes incl. both partial
predicates), service guard rejected in a rolled-back transaction, `sqlx migrate revert` then
`migrate run` clean, `cargo test --test schema_baseline` green (fresh `#[sqlx::test]` database
creates `pg_trgm`). `product_groups.updated_at` is owned by the `product_groups_set_updated_at`
trigger, mirroring `products`.

T2 — `feat(catalog): expose product groups and membership`.
`tests/catalog.rs` +10 tests (RED observed on the missing routes, then 57 passed).
`cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test --test catalog`,
`make prepare`, `make fe-schema` (`SPEC_IN_SYNC`, additive-only spec diff),
`SQLX_OFFLINE=true cargo check --all-targets` all clean. Tri-state membership reaches SQL as
`group_id = CASE WHEN $9::bool THEN $10::uuid ELSE group_id END`, reusing the existing
`crate::http::present_option` deserializer (`src/http.rs:13`).

T3 — `67453a6` `feat(catalog): propagate shared cost across group variants`.
7 new catalog tests; `cargo fmt`, clippy `-D warnings`, `cargo test --test catalog` (64 green),
`make prepare`, `make fe-schema` clean. RED observed on the base tree for the guard, propagation,
inheritance and divergent-enable tests.

T4 — `568b2ec` `feat(catalog): resolve group equivalents in catalog search`.
7 new catalog tests (71 green), `docs/catalog.md` "Product groups" section; `EXPLAIN` shows
`Limit -> Sort -> WindowAgg -> Append` (total counted before LIMIT).

T5/T6 — `522aafc` `feat(frontend): manage product groups and offer POS equivalents`.
Catalog group panel/dialog, drawer membership + sibling navigation + confirmation warning, POS
equivalents; 40 frontend unit tests green, `svelte-check` 0/0, build ok. S24a/L3 path correction
applied to the real POS screen.

T7 — independent verification (`gentle-ai-verify`, isolated scratch cluster + own Postgres,
dev DB untouched): every spec group pass, 0 blocking findings. Mutation experiment: moving the
group lock after the product lock makes two concurrent sibling edits deadlock (40P01) while the
shipped order serializes them, so S13 is load-bearing. Two test-quality findings fixed in
`test(catalog): pin the shared-cost lock order and concurrent membership conflict`: the shipped
test's `pg_locks` ordering assertion was vacuous, replaced by a two-editor test that is RED under
the flip, plus coverage for the D6 concurrent-membership 409. Final `make check` on the final
tree: `cargo fmt` clean, clippy `-D warnings` clean, every backend suite green (catalog 73),
fe-test 40, fe-check 0 errors/0 warnings; `make fe-schema` byte-identical, `make prepare` no
change.

E2E (real browser against the dev stack, `E2E_BASE=http://localhost:3000`):
`frontend/e2e/product-groups.cjs` 8/8 (group creation incl. share_cost toggle; warning before a
shared-cost rewrite; declining leaves the sibling cost/price untouched; confirming rewrites the
sibling cost and its margin) and `frontend/e2e/pos-equivalents.cjs` 5/5 (group-name search shows
every equivalent; SKU search marks the hit; out-of-stock variant disabled while in-stock ones are
enabled; one click adds the alternative at its price). Two first-run failures were real and fixed:
the POS row class collided with Tailwind's `group` utility and the out-of-stock assertion
contradicted its own fixture (one sibling was seeded with stock).

Slice note: T2 is an oversized work unit (~1.7k changed lines incl. generated spec/TS and
796 test lines; ~950 authored source lines), past the ~400-line slice. The delivery shape for
publishing (chained PRs or slices) is a publishing decision for the human; recorded here so the
boundary is not lost. Branch total: 7 work-unit commits, T2 the largest.

Native review (RDD; the aggregate branch exceeded the reviewer lens context budget with no
authority created, so the two risk-carrying commits were reviewed in their own worktrees):

- `25a38d8` migration — approved, authority burned (lineage `review-5dc1d85dd2ce3475`, lenses
  risk + readability). Non-blocking advisory: applying 0005 requires the `pg_trgm` contrib
  module and a role allowed to `CREATE EXTENSION`; confirm once on the deploy cluster (official
  PostgreSQL images ship contrib).
- `67453a6` share_cost propagation — approved, authority burned (lineage
  `review-b1ccaadfd451565c`, lenses risk + resilience + reliability). The group capture hit the
  relay timeout once; bound STATUS reoffered the slots and each was captured individually.
  Non-blocking advisories (verbatim claims are in the review record):
  1. `R1-cross-group-unify-deadlock` (warning): two PATCHes that each move a product into the
     other's `share_cost` group with a conflicting cost and `confirm_group_sync` can deadlock;
     PostgreSQL aborts one and the client gets the internal-error response instead of the
     documented 204/409/422. No data loss: the failed transaction rolls back.
  2. `R4-d6-guard-rejects-non-cost-edits` (suggestion): the concurrent-membership 409 also
     rejects edits that cannot propagate a cost (name, sku, min_stock, is_active, price-only),
     so such a request needs one client retry under a concurrent membership change.
  3. `R4-unbounded-group-serialization` (warning): a confirmed unification holds the group row
     plus every member row through the whole rewrite loop, and every grouped PATCH takes the
     group row first, so one slow or stalled client serializes all writes of that group with no
     configured bound.
- By explicit user decision, not natively reviewed: T2 CRUD, T4 search, the frontend commits and
  the two follow-up commits. Those rest on the independent verifier (0 blocking findings) and the
  full gate.

Follow-up `94fac9d` `fix(catalog): order product locks instead of holding the source group`
(S34, superseding the source-group lock of S31; the literal "release the source lock" route is
impossible because PostgreSQL has no row unlock): a move now takes only the destination group row
and locks its own row together with the destination's members in one `ORDER BY id ... FOR UPDATE`
statement, so the deadlock is excluded by product lock order instead of by freezing the group being
left. RED observed on the pre-fix tree (`a_move_does_not_block_the_group_it_leaves` timed out at
11.3s), GREEN after, 78 catalog tests, `make check` green. Native review (risk + resilience):
**approved**, authority burned (`review-d2802009db32b5f5`), with two suggestions:

- `R4-member-lock-before-guard`: a cost write that the guard is going to reject now takes the whole
  member set before rejecting. Accepted as-is: the transaction rolls back, the harm is bounded, and
  a pre-check would duplicate the authoritative guard (divergence risk for an error path).
- `R4-move-test-direction-not-enforced`: the regression test only bites when the source group id
  sorts below the destination, and it relied on uuid timing luck. Fixed by deciding the roles from
  the created ids (both groups share costs, lower id = source). Verified by mutation: the test
  fails against the pre-S34 code and passes against this one, `src/catalog` restored clean after
the experiment.

The three advisories were fixed in `ebe685f`
`fix(catalog): scope the group lock to cost writes and serialize crossing moves`
(S31-S33; RED observed for all three new tests, then 76 catalog tests green): group rows are
locked ascending before any product row and a move takes the group it leaves plus its
destination, so crossing moves serialize instead of deadlocking; the concurrent-membership 409
is scoped to requests that supply `cost` or assign a membership; and a patch that does neither
takes no group lock at all, so renames, SKU, `min_stock`/`is_active` and price/markup edits of
grouped variants no longer queue behind a shared-cost write. That commit was natively reviewed
(risk + resilience) and **approved**, authority burned (`review-981c5a5b05ec9c63`), with two
non-blocking suggestions:

- `R4-move-holds-source-group-across-destination-rewrite`: a move now holds the group it leaves
  for the whole transaction, so cost edits on members of that group wait behind the move's
  destination rewrite — required for S31, and understated by "its one group" in the docs.
  Addressed by the documentation correction (a move serializes both groups it touches).
- `R4-vanished-source-group-reports-group-not-found`: a source group destroyed between the
  preview read and its lock would answer 422 `GroupNotFound` where the baseline answered the
  retryable 409. Accepted as-is: unreachable with `ON DELETE RESTRICT` keeping referenced groups
  alive, and the abort is safe and retryable in principle.

Filled in as later tasks land: commit per work unit, checks observed, and the tests that pin each
spec.

## Log

L3 (spec path correction, with evidence): the request points POS work at
`frontend/src/routes/(app)/pos/`, but that path contains only a 307 redirect
(`+page.ts:1-8`, redirect to `/operations/pos`). The point-of-sale screen is
`frontend/src/routes/(app)/operations/pos/+page.svelte` (~1125 lines, product search/wiring at
`:44-62`, cart add at `:149`, scanner Enter at `:222`). T6 therefore edits
`frontend/src/routes/(app)/operations/pos/`; the redirect is left alone. Everything else in S24
stands as written.

L2 (slice boundary, recorded at the T2 commit): T2 landed as one oversized work unit (~950
authored source lines plus 796 test lines); remaining tasks keep to their own work-unit commits,
and the publishing shape splits the feature into reviewable slices.

L1 (verbatim request):

    Implement product groups and variants in Organox following the repository's KISS philosophy and `AGENTS.md` rules (English for all code, migrations, OpenAPI, docs, tests, and i18n keys; Spanish only in
    `frontend/src/lib/i18n/es.ts`; never edit baseline migrations `0001..0004`; never hand-edit `openapi.json` or `frontend/src/lib/api/schema.d.ts`).

    ## Core Architecture (Do Not Over-Engineer)

    Do **not** split `products` into `products` + `product_variants` or introduce an e-commerce attribute matrix or generic rules engine.

    - **`products` stays the atomic sellable/stockable SKU (the variant).** `stock_movements`, `sale_items`, `purchase_items`, `credit_note_items`, and `purchase_return_items` remain untouched.
    - **Add `product_groups` above `products` with a `1:N` relationship (`products.group_id` nullable FK).**
      - Standalone products and services have `group_id = NULL`.
      - Supports both retail variants (e.g., group `"Gomitas Mogul Ositos"` -> `"Osito"`, `"Osito Extreme"`, `"Ositos Frutal"`) and cross-reference equivalents (e.g., group `"Oil Filter VW/Audi ..."` -> `Bosch 0986B00018`,
      `Wega WO-370`, `Mann-Filter W 719/5`, `Mahle OC 47`), each keeping its own SKU, sale price, stock ledger, and `min_stock`.
    - **Single explicit group policy for now:** `share_cost` boolean on `product_groups` (default `false`). Sale `price` always stays independent per product (no `share_price` policy).

    ## Slice 1 — Database Migration & Schema

    Create a new migration (`make new-migration NAME=add_product_groups`):

    1. Enable `pg_trgm` (`CREATE EXTENSION IF NOT EXISTS pg_trgm;`).
    2. Create `public.product_groups`:
       - `id uuid PRIMARY KEY`
       - `name text NOT NULL CHECK (btrim(name) <> '')`
       - `description text`
       - `share_cost boolean NOT NULL DEFAULT false`
       - `is_active boolean NOT NULL DEFAULT true`
       - `created_at timestamptz NOT NULL DEFAULT now()`
       - `updated_at timestamptz NOT NULL DEFAULT now()`
    3. Alter `public.products`:
       - Add `group_id uuid NULL REFERENCES public.product_groups(id) ON DELETE RESTRICT`.
       - Add check constraint preventing services from belonging to a group (`kind <> 'service' OR group_id IS NULL`) so groups never mix stockable products with services.
    4. Indexes:
       - Partial B-tree index `products_group_id_idx` on `products (group_id) WHERE group_id IS NOT NULL`.
       - `GIN` trigram indexes (`gin_trgm_ops`) on `products (name)`, `products (sku) WHERE sku IS NOT NULL`, and `product_groups (name)` so substring `ILIKE '%...%'` search scales cleanly.

    ## Slice 2 — Backend Domain, `share_cost` Propagation & Search (`src/catalog/`)

    ### Group CRUD (`/api/v1/product-groups`, same auth as `/products`: `owner` / `manager`)
    - `GET /api/v1/product-groups` — paginated list (`search`, `include_inactive`, `limit`, `offset`) with `member_count` and `total`.
    - `POST /api/v1/product-groups` — create group (`name`, `description`, `share_cost`).
    - `GET /api/v1/product-groups/{id}` — group detail including its member variants (with calculated `stock` and `last_purchase_unit_cost`).
    - `PATCH /api/v1/product-groups/{id}` — update `name`, `description`, `share_cost`, `is_active`, plus optional unifying `cost` when enabling `share_cost`.
    - `POST /api/v1/product-groups/{id}/deactivate` — idempotent soft-deactivate; disallow assigning products to an inactive group.

    ### Product API Extensions (`/api/v1/products`)
    - Include `group_id` and lightweight `group` summary (`id`, `name`, `share_cost`) on `ProductResponse`.
    - Support `group_id` on `POST /api/v1/products` and explicit set/clear on `PATCH /api/v1/products/{id}` (use tri-state PATCH semantics so omitted = unchanged, `null` = remove from group, `uuid` = assign/move group).
    - Support optional `group_id` filter on `GET /api/v1/products`.

    ### `share_cost` Propagation Invariants
    Keep `products.cost` as the read contract (do not rewrite reads with `COALESCE`). Propagate atomically in a single DB transaction:

    1. **Lock ordering (deadlock prevention):** Whenever updating a grouped product's `cost`, assigning a product to a group, or updating a group's `share_cost` flag, lock the `product_groups` row FIRST (`SELECT ... FROM
    product_groups WHERE id = $1 FOR UPDATE`) before locking/updating `products` rows in the same transaction.
    2. **Propagate to all group members (including inactive)** so reactivating a variant never resurrects a stale cost.
    3. **Explicit confirmation guard (backend + UI):**
       - Add an explicit boolean flag on `PATCH /api/v1/products/{id}` (e.g., `confirm_group_sync: bool`, default `false`).
       - If the edit changes `cost` on a product in a group with `share_cost = true` and the group has at least one sibling, reject with `409 Conflict` when `confirm_group_sync` is `false` (include sibling count in the
       error detail) so callers cannot accidentally overwrite siblings without explicit confirmation.
    4. **Interaction with Organox's existing `cost` / `price` / `markup_percent` rule (`src/catalog/service.rs`, `docs/catalog.md`):**
       - When `share_cost = false`: existing behavior unchanged.
       - When `share_cost = true` and `cost` is updated (with `confirm_group_sync: true`):
         - The edited product applies Organox's existing `resolve_cost_and_price` rule normally.
         - Each sibling receives the new `cost` AND applies the same `resolve_cost_and_price(sibling.cost, sibling.price, new_cost, None, None)` rule (keeping each sibling's own margin ratio if it already had a `cost` and
         `price`, or leaving its `price` untouched if it had no prior `cost`).
         - Editing only `price` or `markup_percent` on a product never propagates to siblings.
    5. **Enabling `share_cost` on an existing group (`PATCH /api/v1/product-groups/{id}`):**
       - If toggling `share_cost` from `false` to `true` when members currently have differing costs and no explicit target `cost` is provided, return `422 Unprocessable Entity`. When provided, unify all members atomically
       (applying the same cost-change rule per member).
    6. **Adding/creating a product in a `share_cost = true` group:**
       - If the target group already has members with a shared cost, inherit the group's cost when `cost` is omitted; if a conflicting `cost` is explicitly provided, reject with `422` (or require explicit
       `confirm_group_sync: true` to update the whole group).

    ### Search & Equivalents Resolution
    - Upgrade catalog search (`src/catalog/repository.rs`) to match escaped `crate::search::contains` across `products.name`, `products.sku`, and `product_groups.name`.
    - Support resolving sibling equivalents when a search matches a SKU or variant name (e.g., searching `"WO-370"` surfaces the group and its sibling equivalents like `Bosch 0986B00018`, `Mann-Filter W 719/5`, `Mahle OC
    47` with stock):
      - Structure the paginated query with a two-stage CTE: filter and paginate matched catalog items (groups + standalone products) FIRST, and run the `LEFT JOIN LATERAL` stock sum and `last_purchase_unit_cost` subquery
      ONLY on the paginated rows so `COUNT(*) OVER ()` stays accurate and performance scales.

    ## Slice 3 — Frontend UI & i18n (`frontend/src/`)

    1. Regenerate OpenAPI & TypeScript types via `make fe-schema`.
    2. **Catalog (`frontend/src/routes/(app)/products/+page.svelte` & `frontend/src/lib/components/product-drawer.svelte`):**
       - Allow creating, editing, and deactivating product groups (including the `share_cost` toggle, prompting for a unified cost when enabling on divergent members).
       - Allow assigning, changing, or clearing a product's group in the product drawer, and viewing/navigating to sibling variants with their stock and price.
       - When editing `cost` on a product in a group with `share_cost = true` (and ≥1 sibling), show a clear confirmation warning stating how many sibling variants will have their cost (and margin-linked price) updated
       before submitting with `confirm_group_sync: true`.
    3. **POS (`frontend/src/routes/(app)/pos/`):**
       - Searching by group name, product name, or SKU (e.g., `"WO-370"`) displays the matched item alongside its group equivalents with live stock and price so the operator can select an in-stock alternative in one click.
    4. **i18n:** Add all new strings to `frontend/src/lib/i18n/en.ts` and `frontend/src/lib/i18n/es.ts` (using `tp()` for pluralized sibling counts).

    ## Documentation, Tests & Verification

    - Update `docs/catalog.md` documenting `product_groups`, `share_cost` semantics, lock ordering, and search behavior.
    - Add backend integration tests in `tests/catalog.rs` covering:
      - Group CRUD, deactivation, and service-in-group rejection.
      - `share_cost = false` vs `share_cost = true`: unconfirmed propagation (`409`), confirmed propagation (including inactive siblings and each sibling's margin-preserving price adjustment), price-only edits staying
      local, divergent enable (`422`), and member cost inheritance on add/create.
      - Concurrency test (matching `record_movement_waits_for_product_lock` style using `pg_locks`) proving concurrent cost updates to sibling variants serialize on the `product_groups` `FOR UPDATE` lock.
      - Search by group name, product name, and SKU returning group equivalents with accurate pagination totals.
    - Add frontend tests (unit + e2e covering group creation, shared cost confirmation warning, and POS equivalent lookup).
    - Run `make fe-schema`, `make prepare`, and `make check` (`cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `fe-test`, `fe-check`) and verify everything passes cleanly.

L4 (verbatim correction):

    continua con losarreglos los advisory primero

Resolved as: fix the three non-blocking native-review advisories first (S31-S33, T8-T9), then
resume the remaining verifications.

L5 (verbatim correction):

    segui con Advisory con sustancia: que un move retenga el grupo que deja durante toda la transacción. Se arregla soltando el lock del origen antes de propagar al destino, o con un
    lock advisory sobre el par ordenado. Es follow-up, no bloquea nada.

Resolved as: the literal first option is not implementable (PostgreSQL has no row unlock; a row
lock lives until commit or rollback), and the advisory-lock variant adds machinery while still
serializing two groups. Implemented instead as S34: a move never takes the source group row and
both crossing transactions request product rows in one ascending-by-id statement, which removes
the deadlock by lock order rather than by holding the leaving group.
