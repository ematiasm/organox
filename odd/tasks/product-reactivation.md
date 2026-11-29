# Product reactivation and inactive visibility

Fix the reported bug: deactivating a product makes it vanish from the list with no way to find it again.

## Specs

S1 — User report, verbatim: «hay un bug, al desactivar un producto desaparece del listado»

S2 — The products list offers an "Include deactivated" checkbox that sets `?include_inactive=1` and reaches `GET /products?include_inactive=true` through `api.listProducts`. The flag must survive a search, a page change and opening/closing the drawer, exactly like `frontend/src/routes/(app)/customers/+page.ts:22` and `+page.svelte:110-131`. Default stays off: the list keeps showing only active products until the operator asks otherwise.

S3 — The products table gains a `Status` column rendering the Active/Inactive `Badge`, same markup as `frontend/src/routes/(app)/customers/+page.svelte:175-179`, placed after `Stock`.

S4 — The drawer offers an `Activate` action for an inactive product. It sends `PATCH /api/v1/products/{id}` with `{ is_active: true }` (already accepted by `src/catalog/handlers.rs:148`), follows the same `failure()`/`formError` handling as `deactivate()`, and leaves the drawer open afterwards: the badge flips to `Active` and `Deactivate` comes back. No new server route.

S5 — `frontend/e2e/drawer.cjs` gains one check per rule: a check that the list with `include_inactive=1` shows the deactivated product with an Inactive badge, and a check that `Activate` in the drawer reactivates it. Both must be observed failing before the code exists and passing after; D1–D6 stay green (11 checks become 13).

## Tasks

| ID | Specs | Route | Status |
|---|---|---|---|
| T1 | S5 | writer: two checks in `frontend/e2e/drawer.cjs`, observed RED | done |
| T2 | S2, S3 | writer: `products/+page.ts`, `products/+page.svelte` | done |
| T3 | S4 | writer: `client.ts` (`updateProduct` body gains `is_active?: boolean`), `product-drawer.svelte` | done |

## Log

L1 — Verbatim: «hay un bug, al desactivar un producto desaparece del listado»
L2 — Decision: scope chosen by the operator — toggle + Status column + Activate in the drawer. Minimum-only (toggle without reactivation) and always-visible were offered and rejected.
L3 — Evidence: `npm run check` 0/0; `npm run build` green; `e2e/drawer.cjs` RED 11/13 (D7 `isChecked` timeout, D8 `Activate` click timeout) then GREEN 13/13, run twice (writer and parent). Dev-DB probes: throwaway owners `e2e-react-*` and `e2e-drawer-restyle@example.com`, plus deactivated `E2E drawer *` / `Layout probe *` products; no production data touched.
L4 — Delivery: T1-T3 land in one commit, `ab24025` (6 files, +404/-152 = 556 authored changed lines), on branch `feat/product-drawer-inactive-visibility` created from `main` because the change was made on the default branch. That is past the ~400-line slice target: the drawer's visual parity, the grouped details/form, the activation path and their checks share `product-drawer.svelte` and `drawer.cjs`, so a clean hunk-level split was not worth the risk of an intermediate commit that neither builds nor passes the suite. Delivery shape (single PR with a size exception, or chained PRs) is the operator's call at publish time; nothing is pushed.
