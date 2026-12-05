# Shared searchers: purchases and sales

Purchases picks its supplier and its product from two native `<select>` elements fed by
a 200-row prefetch, so there is no way to search and a product outside that page cannot
be purchased at all. This feature extracts the sales searchers into shared components
and mounts both flows on them.

## Specs

S1. "La siguiente mejora es los buscadores en compras, ya que no existen, hoy solo
abren una lista."

S2. "Necesito buscadores para Clientes/proveedores que se reutilice tambien en ventas y
el mismo buscador de productos de ventas en compras."

S3. "Es decir, tanto ventas como compras compartan buscadores"

S4. "sigamos trabajando en esta rama" — commits land on `fix/nav-rail-viewport-bound`.

S5. Derived from S2 (a searcher that cannot find a record is not a searcher): both
pickers search on the server, through the parameters that already exist —
`GET /customers` `search` on name or document (`src/customers/handlers.rs:119`),
`GET /suppliers` `search` (`src/suppliers/handlers.rs:108`), and the group-aware
`GET /products/search` POS already calls (`src/catalog/handlers.rs:175`). A party or
product outside any prefetched page must be findable and selectable.

S6. Scope. In: one party picker (customer or supplier) and one product picker, both in
`frontend/src/lib/components/`, mounted in purchases and in POS; the picker's own pure
logic; i18n in both catalogs; e2e probes. Out: any backend change, purchase drafting
extra fields, and POS layout redesign beyond swapping the ad-hoc pickers for the shared
ones.

## Tasks

T1 | S5 | inline | `lib/picker.ts` + `lib/picker.test.ts`: debounced, sequence-guarded
search state machine shared by both pickers (term, results, stale-drop, empty/error
states) and the option rows for parties and products. Commit b3d229b.
T2 | S2, S5 | inline | `lib/components/party-picker.svelte`: trigger plus searchable
panel over `listCustomers`/`listSuppliers`, one component for customer and supplier.
Commit b3d229b.
T3 | S2, S5 | inline | `lib/components/product-picker.svelte`: searchable product
choice over `searchCatalog`, showing name, SKU and stock, filtered by term.
Commit b3d229b.
T4 | S1, S5 | writer | Purchases drafts: the supplier `<select>` and the product
`<select>` both become the shared pickers; the loader's 200-row product prefetch stops
being the only source. Commit b3d229b.
T5 | S2, S3 | writer | POS swaps its ad-hoc customer dialog and product box for the
same two components, preserving Enter-to-add, F2 focus, group rows and the cart's
server-echoed state. Commit d3ad07a.
T6 | S6 | inline | i18n keys for both catalogs (`en.ts` shape, `es.ts` satisfies) and
e2e: purchases searcher probe, POS probes updated to the shared components.
Commit b3d229b (purchases probe, catalogs) and d3ad07a (POS probe).
T7 | S4 | inline | Two work-unit commits on `fix/nav-rail-viewport-bound`: b3d229b and
d3ad07a.

## Log

L1. "sigamos trabajando en esta rama. La siguiente mejora es los buscadores en compras,
ya que no existen, hoy solo abren una lista. Necesito buscadores para Clientes/
proveedores que se reutilice tambien en ventas y el mismo buscador de productos de
ventas en compras. Es decir, tanto ventas como compras compartan buscadores"

L2. Evidence (map): purchases supplier is a native `<select>` over `data.suppliers`
(`frontend/src/routes/(app)/operations/purchases/+page.svelte:429-452`, loader
`+page.ts:32`), product the same over `data.products`. POS already has both searchers
inline: catalog search with 250 ms debounce and stale-drop
(`frontend/src/routes/(app)/operations/pos/+page.svelte:51-103`) and a customer dialog
(`:545-596`).

L3. Decision: the party question ("unify POS now or stage it") was offered and
cancelled, so it is decided here on the user's own words — S3 asks both flows to share
the searchers — delivered in two commits: the shared components plus purchases first,
then POS adopting them, so each commit is reviewable on its own (S4).

L4. Slice boundary: b3d229b is the shared searchers plus the purchases mounting
(~1100 lines with its probe); d3ad07a is the POS mounting (103 added, 250 removed, a
refactor that shrinks the file). The branch is past the ~400-line slice, so delivery
shape is a decision for the human when publishing.

L5. Verification gap, recorded rather than assumed: `make fe-check` is clean and
`make fe-test` runs 48 tests (8 new in `picker.test.ts`), but the three browser probes
(`purchase-searchers.cjs`, `pos-customer.cjs`, `pos-equivalents.cjs`) were never
executed — this session cannot read `.env` for `E2E_EMAIL`/`E2E_PASSWORD`. Their
selectors are derived from the components' rendered markup, so a first real run may
need an adjustment.

L6. Native review of the feature slice (`9bccf14f..HEAD`, medium tier, lenses
resilience/readability/reliability) approved after one bounded correction. The
refuter raised one candidate-caused CRITICAL finding: `product-picker.svelte`
reused the till's stock gate, so a zero-stock product rendered as a disabled row
and a purchase could no longer buy the product that fills the empty shelf. Fixed
in 4f76c18 (stock is information, never a gate) and validated. Six advisory
findings stayed non-blocking: dead `productPickerRows`, the duplicated debounce
between the party picker and the catalog module, the lost inactive-supplier
marker on the trigger, the new "Choose a customer" trigger copy, the silent empty
product box, and the missing `kind`/`include_inactive` constraints on the
purchase candidate query.

L7. Browser verification, run against a live app on :3000 with a built bundle:
`purchase-searchers.cjs` 8/8 (the last check pins L6's correction: a product with
no stock movement renders pickable, says it is out of stock, and writes the draft
line), `pos-customer.cjs` all checks, `pos-equivalents.cjs` all checks,
`nav-shell.cjs` 26/26, `make check` green. Running the purchase probe for the first
time found two defects: the party panel threw `props_invalid_value` on open
(binding a `$state` initialised to `undefined` to a `$ref` with a fallback) and the
probe's own narrowing term was not a substring of the names it created. Both fixed
in 32ecc63. Delivery: four stacked PRs (#221 rail, #222 searchers + purchases,
#223 the till, #224 review fixes), all CI green.
