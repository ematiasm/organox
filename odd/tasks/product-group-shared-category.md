# Product group shared category

A second group policy next to `share_cost`: a group can own one category for all of its
members, enforced by propagation instead of a stored value on the group row.

This amends `odd/tasks/product-groups.md` S3 ("Single explicit group policy") at the user's
request: the group policy set is now cost **and** category.

Branch: `feat/product-group-shared-category`

## Specs

S1. "a los grupos ademas de la regla de precio costo, tambien agregale la regla de categoria compartida"

S2. The shared category mirrors the shared cost (decision taken in L2): "La categoría vive en
el grupo." / "Al activar con variantes en categorías distintas hay que elegirla (422 si no)." /
"Editar la categoría de una variante la cambia para todo el grupo, con la misma confirmación que
el costo."

S3. Schema: `product_groups.share_category boolean NOT NULL DEFAULT false` in a new `0014_*`
migration with its reversible `.down.sql`; baseline migrations are never edited. The group
stores **no** category value: the shared category is derived from the members exactly like the
shared cost (`src/catalog/model.rs:157-159`, `src/catalog/service.rs:619`), so the members stay
the single source of truth and no backfill is needed.

S4. Divergence and unification, identical to `share_cost` (`odd/tasks/product-groups.md` S17):
- enabling `share_category` on a group whose members carry different non-null categories
  answers `422` unless the request carries `category_id`; the given category is written to
  every member, inactive ones included;
- `category_id` on a group whose resulting `share_category` is `false` answers `422`, mirroring
  `a unifying cost requires share_cost`;
- the unifying category must be active; an inactive one answers `422`. This is the one place
  the mirror cannot be literal: a cost has no active state, a category does
  (`src/catalog/service.rs:609-622`).

S5. Product writes under the rule: `PATCH /api/v1/products/{id}` that changes `category_id` on
a member of a `share_category` group answers `409` naming the sibling count until it carries
`confirm_group_sync`, then propagates the category to every member, inactive included, and
writes nothing on rejection (mirror of `odd/tasks/product-groups.md` S15).

S6. Membership writes: a product created in, or moved into, a `share_category` group inherits
the group's category; one whose own category diverges answers `422`, mirroring the shared-cost
membership rules (S18).

S7. UI: the group dialog offers `share_category` with the same reveal and disable rules as
`share_cost`, plus the unifying category selector; the product drawer warns before a category
edit that reaches the group, with the same cancel/confirm shape as the shared-cost warning.

S8. Docs and probes describe the new policy next to `share_cost`: `docs/catalog.md`,
`README.md`, `frontend/e2e/product-groups.cjs`.

## Tasks

| ID | Specs | Route | Commit |
| --- | --- | --- | --- |
| T1 | S3, S4, S5, S6 | gentle-ai-worker (backend: migration, model/DTO/repository, service rule, validation, sqlx cache, openapi regen, integration tests) | `926de7a` `feat: share one category inside a product group` (2024/304, 27 files) |
| T2 | S7, S8 | gentle-ai-worker (frontend: group dialog, product drawer, `product-groups.ts` predicate + unit tests, i18n, badges, e2e probe, docs) | `1b65fc3` `feat(catalog-ui): edit the shared group category from the product panels` (478/55, 9 files) |
| T3 | S1-S8 | gentle-ai-verify + gentle-ai-worker (independent read-only verification, then the four regression tests it asked for; `Risk: item 1` and `item 4`) | tests land inside `926de7a`; verification report in L4 |

## Log

L1: a los grupos ademas de la regla de precio costo, tambien agregale la regla de categoria compartida

L2 (decision, offered as three options and answered by selection): "Igual que el costo
(espejo)" — "La categoría vive en el grupo. Al activar con variantes en categorías distintas
hay que elegirla (422 si no). Editar la categoría de una variante la cambia para todo el grupo,
con la misma confirmación que el costo."

L3 (evidence, explorer map `mxelfwz0-1-q5jr`): the shared cost is derived and never stored; the
mirror therefore adds a boolean only. Confirmation rides `confirm_group_sync` (409 without it,
`src/catalog/handlers.rs:1197-1200`); propagation locks `WHERE group_id = $1 ... FOR UPDATE`
with no `is_active` filter (`src/catalog/repository.rs:1426-1431`); latest migration is 0013, so
this feature adds 0014.

L4 (verification, `mxenqfdx-4-g2tf`): no blocking finding. The wire detail for the category
conflict is `this edit changes the shared category of {siblings} other group variant(s): resend
with confirm_group_sync to update them all` (`src/catalog/handlers.rs:1219-1224`, asserted at
`tests/catalog.rs:3628-3635`); the shorter string at `src/catalog/service.rs:57` is the log
`Display`, never the HTTP body. One save that changes both values names the cost first, and one
`confirm_group_sync` covers both guards, matching the server order.

L5 (amendment, T3 should-fix 1): `odd/tasks/product-groups.md` S33 ("any other product edit
locks only its own row") no longer holds for category edits. A product PATCH carrying
`category_id` now locks the `product_groups` row even when the group has neither policy, and the
concurrent-membership 409 (former D6) extends to it. It is the only race-free way to read the
policy while an `share_category` enable is in flight, it keeps the single ascending lock order,
and `docs/catalog.md` states the case; the serialization cost is accepted deliberately.

L6 (T3 evidence): `tests/catalog.rs` gained four regression tests, each failing only under the
mutation it pins (confirmed in a throwaway copy):
`a_both_policies_save_reports_the_cost_conflict_first_and_one_consent_covers_both` (also the
only test pinning the guard order), `a_category_edit_queues_on_the_group_row_even_without_policies`,
`enabling_share_category_on_uncategorized_members_needs_no_target` and
`a_grandfathered_member_moves_in_with_the_inactive_shared_category`. `cargo test --test catalog`
96 passed; full `cargo test` green; frontend 80 unit tests, `svelte-check` 0 errors, build ok, and
the e2e suites 17/17 (`product-groups`), 2/2 (`products-tabs`) and 17/17 (`drawer`).

L7 (slice boundary): the backend unit is one commit although it passes ~400 authored lines,
because its risk is item 1 — a rule that rewrites stored member rows — and the rule must be
reviewed together with the tests that enforce it. The UI is the second commit and the probe
travels with it; this tracking document rides with the backend unit.

L8 (delivered): `926de7a` backend (2024 insertions / 304 deletions across 27 files, Rust tests
and docs included) and `1b65fc3` UI (478/55 across 9 files). Both slices pass the ~400-line
review slice, so publishing needs a chained shape whose reviewable split is backend rule+tests
versus UI, and a native review candidate is one commit, never the accumulated branch. Final gate
before the commits: `make check` exit 0 (fmt, clippy `-D warnings`, `cargo test`, frontend
test/check/build) plus the three e2e suites quoted in L6.

L9 (native review stop): `gentle_review` assess read the committed range as high risk
(`reviewDue: true`, 44 paths, 5336 changed lines) and `review.start` stopped twice with
`lens_context_budget_exceeded`: preflight judged the reviewer evidence larger than the native
context budget and created **no** authority (`mutation_outcome: not_started`). The first attempt
carried four lenses plus this document as request context; the second carried two lenses and no
request context and hit the same stop, so the candidate size, not the request, is what does not
fit. The only continuation the provider offers is smaller candidates, one commit at a time
(`--base-ref HEAD~1 --committed-only`). The feature therefore stays unreviewed by a native
transaction; the pre-delivery guard will ask for the due review when a push or a PR is
attempted, and the branch has to be published as a chained series whose slices each fit the
budget. The outside view that did happen is the independent verifier in L4.
