# Movement document link

Objective: let an operator click a stock movement and open the document that caused it.

## Specs

- **S1** — The user asks, verbatim: "Necesito poder hacer click en el movimiento de stock y que me abra el documento el cual origino el movimiento." A stock movement that carries a document source opens that originating document (sale, purchase, credit note, or purchase return) when clicked. Manual movements (`adjustment`, `loss`) have no originating document and stay non-clickable.

## Tasks

- [x] T1 | S1 | inline | commit `4a9102e`: expose the movement's source document in the catalog movements API.
- [x] T2 | S1 | inline | commit `2fd0efd`: make movements clickable and open the originating document (product drawer, movements screen, document deep links, i18n).
- [x] T3 | S1 | inline | commit `pending docs commit`: update docs and run the full check.

## Log

- **L1** (user, verbatim): "Necesito poder hacer click en el movimiento de stock y que me abra el documento el cual origino el movimiento."
- **L2** (parent) T1 landed as `4a9102e` (API `MovementResponse.source`, sqlx cache, generated OpenAPI/TS, RED tests in `tests/catalog.rs`, `tests/credit_notes.rs`, `tests/purchase_returns.rs`). T2 landed as `2fd0efd` (movement link helper + unit test, product drawer and movements screen links, sales/purchases/credit-note deep links, en/es copy). Slice boundary: 663 authored changed lines in 2 commits, two reviewable work units; delivery shape is the maintainer's decision.
- **L3** (parent) `make check` green on the branch after T1 and T2: cargo fmt check, clippy `-D warnings`, full `cargo test`, `npm test` (146 passed), `npm run check` (0 errors, 0 warnings), `npm run build`. Docs `docs/catalog.md` verified stamp moved to `2fd0efd`.
