# Deferred follow-ups from the review cycle (#117–#137)

Objective: Close the four items the review cycle accepted as deferred, in one delivery — the migration note the cursor change owes integrators, the Spanish schema comments, the floating toolchain, and the duplicated `operationId`s.
Branch: `chore/follow-ups-docs-toolchain-openapi` | Base: `70720a8` | Delivery: single PR | Runner: `cargo test` (`make check`)

## Specs

S1. The three ledger docs say that an undeclared query parameter is now rejected (`docs/payments.md`, `docs/customer-accounts.md`, `docs/supplier-accounts.md`).
  - Origin: the #137 review recorded that `before_id` replaced `offset` and the log DTOs reject unknown fields, "without telling integrators that unrecognized parameters now fail". A client still sending `offset` gets `400`, not the first page again.

S2. The two Spanish schema comments are restated in English without editing an applied migration (`migrations/0038_english_schema_comments.sql`).
  - `sessions.token_hash`, `sessions.user_agent` and the `movement_reason` values carried Spanish comments from before the repository standardised on English. `sqlx::migrate!` validates a checksum per applied migration, so the original files stay byte-identical and `COMMENT ON` restates them. PostgreSQL cannot comment an individual enum value, so the per-value meanings live in the type's comment.

S3. The Rust toolchain is pinned to the compiler the image ships (`rust-toolchain.toml`).
  - The Docker build copies that file and it tracked `stable`, so the compiler was re-resolved per build even with the image pinned by digest. Pinned to `1.98.1`, which is the toolchain the image carries; a rustc bump is now a commit that moves this channel and the image digest together.

S4. Every operation carries a unique, truthful `operationId` (`src/*/handlers.rs`, `openapi.json`, `frontend/src/lib/api/schema.d.ts`).
  - Three ids were duplicated across the document (`open_draft`, `add_item`, `remove_item` under both sales and purchases; `list_receipts`/`list_payments` style listings once each), which OpenAPI forbids and client generators can mis-bind. Every id also ended in `_doc`, the name of stub functions deleted in #118. All 69 now follow `<module>_<handler>`.

## Tasks

- [x] T1 | S1 | inline | commit `4b0b515`: one sentence in each of the three docs.
- [x] T2 | S2 | inline | commit `b156f61`: migration `0038` with three `COMMENT ON` statements.
- [x] T3 | S3 | inline | commit `d5f2027`: `channel = "1.98.1"` with the reason and the bump pairing.
- [x] T4 | S4 | inline | commit `fe54ab8`: 69 ids rewritten to `<module>_<handler>`, spec regenerated, duplicates verified gone.

## Log

L1. User request (2026-11-28): "si arma un PR con todo el follow-up y los otros dos", after the four issues were merged and the branches cleaned.
L2. Decision (2026-11-28): the four items ship as one PR because they are all deferred debt rather than one behaviour, but each keeps its own commit so a reviewer can judge them apart. Only S4 changes something an outside integrator can observe (the published ids); the migration adds comments, never touches a column.
L3. Verification (2026-11-28): 609 tests, `fmt`, clippy `-D warnings`, `npm run check` and `make fe-schema` green. The regenerated document has 69 operations, zero duplicate ids and no `_doc` suffix; nothing outside the generated `schema.d.ts` referenced the old keys, so the frontend is unaffected.
