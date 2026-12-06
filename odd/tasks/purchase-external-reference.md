# Purchase External Document Reference

Branch: `feat/purchase-external-reference`
Base: `main` (`049bcf2`)
Delivery strategy: `ask-on-risk` (authored changed lines: T1 ~732 incl. 460 tests/docs, T2 186, T3 probes/copy 307)

## Specs

- **S1**: Add nullable `external_reference` (`text`) column to `public.purchases` via forward/down migration `migrations/0009_add_purchase_external_reference.{up,down}.sql` with column comment and partial trigram GIN index `purchases_external_reference_trgm_idx` (`WHERE external_reference IS NOT NULL`); allow duplicates per supplier (no `UNIQUE` constraint); closed purchases remain immutable for `external_reference` under `purchases_prevent_closed_mutation`.
- **S2**: Add `MAX_EXTERNAL_REFERENCE_LEN` (120) and `truncate_external_reference(Option<&str>) -> Option<String>` in `src/text.rs` (trims whitespace, turns blank into `None`, truncates on char boundary without rejecting), matching `truncate_note` semantics.
- **S3**: Expose `external_reference: Option<String>` on `PurchaseResponse` (both `GET /api/v1/purchases` and `GET /api/v1/purchases/{id}`); add `PUT /api/v1/purchases/{id}/external-reference` accepting `{"external_reference": "<text>" | null}` on a `draft` (normalizing via `truncate_external_reference` and rejecting non-draft purchases with `409 Conflict`, matching `PUT /api/v1/purchases/{id}/date`); accept optional `external_reference: Option<String>` on `POST /api/v1/purchases/{id}/complete` (omitted/`null` preserves the draft's `external_reference`; provided string normalizes and overrides/clears it). Register the new route and schema in `src/openapi.rs`.
- **S4**: Extend `GET /api/v1/purchases?supplier_search=...` in both `list_purchases` and `count_purchases` so the search predicate matches `COALESCE(p.supplier_name, s.name)`, `s.tax_id`, OR `p.external_reference` (case-insensitive escaped `ILIKE`), keeping `total` consistent across pages. Regenerate `.sqlx/` (`make prepare`), `openapi.json`, and `frontend/src/lib/api/schema.d.ts` (`make fe-schema`), and update `docs/purchases.md`.
- **S5**: Extend `frontend/src/lib/api/client.ts` with `setPurchaseExternalReference(id, externalReference)` and optional `externalReference` parameter on `completePurchase`.
- **S6**: Update `/operations/purchases` (`frontend/src/routes/(app)/operations/purchases/+page.svelte`):
  - Add an optional `External reference` input (`#purchase-external-reference`, e.g. placeholder `e.g. Invoice A 001-000456` / `Ej. Factura A 001-000456`) in the draft header card, synced with `draft.external_reference`, persisted via `PUT /purchases/{id}/external-reference` on blur/Enter when changed, and passed to `completePurchase` if unsaved edits exist when clicking Complete.
  - Update the `note` input placeholder so it describes internal notes rather than invoice/delivery references.
  - Display `external_reference` when present on the pinned active draft card, on purchase ledger rows, and as its own field in the purchase detail `Sheet` drawer (distinct from `Note`).
  - Update the top ledger search placeholder to reflect searching by supplier or external reference (`supplier_search`), preserving all existing E2E selectors and contracts.
- **S7**: Keep full `en` / `es` i18n catalog parity in `frontend/src/lib/i18n/en.ts` and `frontend/src/lib/i18n/es.ts` (all other repository artifacts stay English).
- **S8**: Verify high-risk backend/migration slice with independent `gentle-ai-verify`, run `make check`, and run native RDD `gentle_review` assessment on each work-unit commit.

## Tasks

- [x] **T1** (`S1-S4`, route: delegated `gentle-ai-worker`, Risk: item 1 — DB migration): Add migration `0009`, `src/text.rs` helper, backend `external_reference` draft/complete/search support, OpenAPI + `.sqlx/` + `schema.d.ts` regen, `docs/purchases.md`, and Rust integration + DB invariant tests. Commit: `9f3e271` (RDD assess: `high`, `reviewDue: true`, `reviewDueReason: high_risk`; `gentle_review_run` lineage `review-e265c3361de2e09f` closed approved & burned; 2 non-blocking advisories `R1-external-reference-session-gate`, `R3-001`)
- [x] **T2** (`S5-S7`, route: delegated `gentle-ai-worker`, Risk: none): Wire `external_reference` into frontend API client, `/operations/purchases` draft/list/drawer/search UI, `en`/`es` i18n catalogs, and frontend unit tests. Commit: `572059b` (RDD assess `9f3e271..572059b`: `medium`, `reviewDue: false`, `reviewDueReason: under_budget`)
- [x] **T3** (`S8`, route: delegated `gentle-ai-verify` + scoped recheck + parent `make check` + native RDD assess): Independent `gentle-ai-verify` passed `S1–S6` and flagged 1 `S7` blocker (`Factura` in 4 English artifacts) plus 2 regression probes; single correction batch committed in `1fb4f18` and dev DB migration 9 checksum re-synced (`revert` + `run`); scoped recheck confirmed `S7` MET and both probes PASS (0 blockers); full `make check` exited `0`; RDD assess `9f3e271..1fb4f18`: `medium`, `reviewDue: false`, `reviewDueReason: under_budget`. Commit: `1fb4f18`

## Log

- **L1** (user request):
  > agrega un nuevo campo a compras para referenciar al documento externo. Por ejemplo: un proveedor manda la factura A 001-000456 y poder saber que la compra corresponde a esa factura del proveedor
- **L2** (user product decisions):
  > 1. ¿La referencia al documento externo debe ser opcional o obligatoria al completar una compra? — Opcional (Recomendado)
  > 2. ¿Puede repetirse la misma referencia de comprobante para un mismo proveedor? — Permitir duplicados (Recomendado)
  > 3. ¿Cómo querés encontrar compras por este comprobante en la pantalla de Compras? — En el buscador de proveedor (Recomendado)
