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
L4 — Delivery, first shape (superseded by L5): T1-T3 landed in one commit, `ab24025` (6 files, +404/-152), on `feat/product-drawer-inactive-visibility` created from `main`. Past the ~400-line slice target.

L5 — Delivery, final shape: the operator chose chained PRs, so the single commit was re-sliced into a two-branch stack, double-checked against the original tree. `slice/01-drawer-layout` off `main` (`17ba2cf`, 2 files, 397 changed lines) is PR #160; `slice/02-inactive-lifecycle` off it (`a5e99e9`, 6 files, 160 changed lines) is PR #161, and its tree is byte-identical to `9f19829` (`git diff --stat 9f19829 HEAD` empty), so the 13/13 run recorded above applies to it. Slice 1 was verified alone first: svelte-check 0/0, build green, `e2e/drawer.cjs` 10/10 (D1-D5) — the split is not cosmetic, each slice stands on its own. The superseded single-commit branch was left in place; retarget #161 to `main` once #160 merges.
