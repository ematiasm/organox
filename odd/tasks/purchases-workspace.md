# Purchases Workspace — Ledger Master-Detail

Branch: `feat/purchases-workspace`
Pull request: #235 (base `main`)
Source artboard: `design/purchases-workspace/03-ledger-master-detail.html` (tokens from `design/system.md`)

## Specs

- **S1**: Add `purchase_date` (`DATE NOT NULL DEFAULT CURRENT_DATE`) to `purchases` via migration `0008_add_purchase_date_and_search_indexes.{up,down}.sql`, atomically backfilling existing rows to `COALESCE(completed_at, created_at)::date` without violating closed-purchase immutability or altering `updated_at`; closed purchases remain immutable for `purchase_date`.
- **S2**: Expose `purchase_date` (`YYYY-MM-DD`) on `PurchaseResponse`, support updating it on a `draft` via `PUT /api/v1/purchases/{id}/date` (rejecting non-draft purchases with `409 Conflict`), and accept optional `purchase_date` on `POST /api/v1/purchases/{id}/complete` (preserving the draft's `purchase_date` when omitted).
- **S3**: Extend `GET /api/v1/purchases` with server-side `supplier_search` (case-insensitive substring match against `COALESCE(p.supplier_name, s.name)` and `s.tax_id`) and `product_search` (case-insensitive substring match against `products.name` and `products.sku`) across all pages, keeping `total` (`count_purchases`) consistent and adding supporting trigram GIN indexes.
- **S4**: Expose `product_sku` (`Option<String>`) on `PurchaseItemResponse`, regenerate `.sqlx/` offline cache (`make prepare`), `openapi.json`, and `frontend/src/lib/api/schema.d.ts` (`make fe-schema`), and update `docs/purchases.md`.
- **S5**: Implement the two-pane Ledger Master-Detail layout from `design/purchases-workspace/03-ledger-master-detail.html` inside `AppShell` (no duplicated rail or theme toggle; full-height workspace using the POS `.main:has(...)` escape hatch, responsive breakpoints at `1020px`, `860px`, `680px`) using `design/system.md` tokens and shadcn-svelte components.
- **S6**: Left master queue: `Purchases` title, supplier search input and product/SKU search input (wired to backend `supplier_search` / `product_search` with URL sync and clear button when any filter is active), `All` / `Completed` / `Cancelled` status pills, pinned `Active workspace` draft card showing live supplier, total, short ID, purchase date, item count, and `Draft` badge, `Purchase ledger` list showing supplier, total, timestamp + item count, status badge, chevron, optional `Matches:` product line when `product_search` is active, empty state with `Clear filters`, and pinned pagination footer.
- **S7**: Right composer pane: `Open draft` header with short mono ID, item count badge, helper text, and destructive-ghost `Cancel draft`; Card 1 `Supplier & invoice reference` with live supplier account helper (`Payable · Credit · Limit`), `PartyPicker` (`#draft-supplier`), `Purchase date` input (`type="date"` persisted via `PUT /purchases/{id}/date` and synced with the pinned draft card), and optional note; Card 2 `Items` with total, add-item row (`#add-product`, `#add-qty`, `#add-cost`, `Add item`), and 5-column editable items table; Card 3 `Settlement` with `On account` (`Use credit`, `Full on account`) and `Cash payment` (`Fill remaining cash`, `+ Split payment`, method/amount rows) plus footer consequence summary and primary `Complete purchase (total)` CTA.
- **S8**: Slide-over purchase detail `Sheet` opens when clicking a past purchase (keeping the open draft visible behind it, setting active selection styling on the queue item), displaying existing purchase fields only: title `Purchase #id`, status badge, subtitle, 3-metric summary strip (`Total`, `Items`, `Purchase date`), `Supplier` & `Reference` (note) details, items table with mono SKU under product name when present, and footer `Return goods` link (`a[href="/operations/purchases/{id}/return"]`, hidden for cancelled) + `Done`.
- **S9**: Preserve all existing E2E contracts (`#draft-supplier`, `#add-product`, `#add-qty`, `#add-cost`, `Add item`, `Payment amount`, `Payment method`, `+ Split payment`, `/^Complete purchase/`, `[role=alert]`, `a[href="/operations/purchases/{id}/return"]`), full `en` + `es` i18n parity with `Intl` formatting and `tp()` plurals, and unit tests for pure purchase-ledger helpers.
- **S10**: Verify high-risk backend slice with independent `gentle-ai-verify`, run `make check` and `make fe-build`, and report `gentle_design` handoff `implemented` (with loopback `previewUrl` if a server is running).

## Tasks

- [x] **T1** (`S1-S4`, route: inline, Risk: item 1 — DB migration): Add `0008` migration (`purchase_date` + trigram search indexes), Rust backend support (`purchase_date`, `PUT /purchases/{id}/date`, `supplier_search`, `product_search`, `product_sku`), `.sqlx/` + OpenAPI/TS schema regen, `docs/purchases.md`, and integration tests. Commit: `e1a15cc`
- [x] **T2** (`S5-S9`, route: inline, Risk: none): Redesign `/operations/purchases` to the Ledger Master-Detail workspace with backend search, working purchase date picker, slide-over detail drawer, `en`/`es` i18n catalogs, and pure helper unit tests. Commit: `8a9dd02`
- [x] **T3** (`S1-S10`, route: delegated verify + close): Independent `gentle-ai-verify` + scoped recheck passed all S1–S9 (S9 composer-cell fix + S1/S3 regression probes committed in `3be7c82`); `make check`, `SQLX_OFFLINE=true cargo check --all-targets`, `make fe-build` green; `gentle_design` `handoff` reported `implemented`; the 16 browser probes in `frontend/e2e/` passed against `make dev` (`purchase-payments` needs no concurrent operator draft open). Note: native RDD `gentle_review_run` on accumulated `main..HEAD` (31 files, ~3.5k changed lines) stopped with `lens_context_budget_exceeded` (`not_started`) — split into chained PR slices if a native RDD receipt is requested before merge. Commit: `3be7c82`

## Log

- **L1** (user handoff):
  > Implement the design artboard design/purchases-workspace/03-ledger-master-detail.html
  >
  > Artboard: design/purchases-workspace/03-ledger-master-detail.html
  > Title: Ledger master-detail (Pinned Draft + History Queue)
  > Tradeoff: Keeps open draft and past purchases simultaneously visible for fast switching and returns without modals; gives the draft composer slightly less horizontal space than full-width layouts.
  >
  > Implement it in the project's real stack. Use the artboard as the visual spec: map its parts to the project's existing components and styles, and do not copy the artboard HTML verbatim.
  > Take colors, typography, spacing, radius and shadows from design/system.md, the project's token source.
  >
  > Report progress with the gentle_design tool: action "handoff", target "purchases-workspace/03-ledger-master-detail.html", status "in_progress" when you start; status "implemented" when it is done, with previewUrl set to the running app's loopback URL (localhost, 127.0.0.1 or [::1]) when one is running, so the canvas can compare it with the artboard.
  > This design is not linked to an ODD feature document: size it under the project's ODD rules as usual.
  > This handoff itself commits nothing.
- **L2** (user design comments in `design/purchases-workspace/comments.json`):
  > "me gusta este diseño para cargar compras. Pero falta selector de fecha."
  > "el ledger de compras tiene que estar si o si, pero necesito buscadores por proveedor y/o productos. Ademas respeta que siga apareciendo el drawler con la info al seleccionar una compra"
- **L3** (user scope decisions):
  > 1. Purchase date — Full-stack: add purchase_date to DB, API & UI
  > 2. Ledger search — Backend search across full ledger (+ SKU)
  > 3. Drawer details — Use existing purchase fields only (Recommended)
