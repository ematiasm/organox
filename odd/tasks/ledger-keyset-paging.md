# Ledger logs: keyset paging (#137)

Objective: Replace `offset` with a cursor on the five ledger logs in GitHub issue #137, so paging to a ledger's oldest row costs a bounded index probe per page instead of a scan proportional to the offset.
Branch: `refactor/137-ledger-keyset-paging` | Base: `9d47465` | Delivery: merged in main (issue closed) | Runner: `cargo test` (`make migrate`, `make prepare`, `make check`)

## Specs

S1. Paging a log to its oldest row costs a bounded index probe per page.
  - Issue quote: "Paging a log to its oldest row costs a bounded index probe per page, not a scan proportional to the offset."
  - Issue quote: "Replace `offset` with keyset paging on the ledger endpoints: the client sends the last row it saw (`before_id`, since the order is `created_at DESC, id DESC` and ids are UUIDv7), and the query becomes `WHERE (created_at, id) < (...) ORDER BY created_at DESC, id DESC LIMIT $n`. That is O(log n) regardless of depth, needs a composite index matching the order, and keeps the bare-array response the logs already return."

S2. A test walks a ledger with more rows than one page and reaches the oldest row through keyset pages.
  - Issue quote: "A test walks a ledger with more rows than one page and reaches the oldest row through keyset pages."

S3. The five endpoints document their cursor.
  - Issue quote: "The docs for `/wallets/{id}/movements`, `/customers/{id}/receipts|adjustments` and `/suppliers/{id}/payments|adjustments` describe the cursor."

Out of scope, quoted: "Account statement and receivables/payables windows: they page a document/report whose full set the built-in screens still load, so they stay offset-based until a screen needs deep paging."

## The shape every log follows

`offset` is gone; `limit` stays (clamped 1..=200, default 50). The cursor is the `id` of the last row the caller received, as `before_id`.

The shape was revised after the first native review (see L8). It is now three statements per log, not one:

1. **Resolve the cursor in Rust**, one primary-key probe carrying both the entity predicate and the log's own `kind` filter:

   ```sql
   SELECT created_at, id FROM <table>
   WHERE id = $1 AND <entity column> = $2 AND <kind predicate>
   ```

   `None` means "first page". `Some((at, id))` means the next page starts below that pair. A cursor that names a row of another entity, another log of the same entity, or no row at all yields **an empty page**, which is the honest answer: the caller is holding a position this log does not contain.
2. **First page** — no cursor in the WHERE at all:

   ```sql
   WHERE <entity column> = $1 [AND <kind predicate>]
   ORDER BY created_at DESC, id DESC
   LIMIT $2
   ```
3. **Cursor page** — a row constructor compared against two **scalar parameters**, not against a subquery and not behind an `IS NULL OR` guard:

   ```sql
   WHERE <entity column> = $1 [AND <kind predicate>]
     AND (created_at, id) < ($2, $3)
   ORDER BY created_at DESC, id DESC
   LIMIT $4
   ```

Why not the single-statement form with a subquery: `$2 IS NULL OR (created_at, id) < (SELECT …)` cannot be constant-folded in a cached generic plan, so PostgreSQL filters from the wallet's newest row and revisits everything above the cursor — the offset-proportional cost S1 exists to remove. A row constructor against scalars is an index range on `(entity, created_at DESC, id DESC)` in either plan mode, and the guard disappears with the subquery.

Cost per page: one extra primary-key probe. It is bounded and indexed, and it buys the guarantee the issue asks for.

## Tasks

- [x] T1 | S1 | inline | Migration `0037_ledger_keyset_indexes.sql`: composite `(entity, created_at DESC, id DESC)` on the three ledger tables, dropping the wallet index that becomes its prefix.
- [x] T2 | S1, S2, S3 | worker | commit `26d7c96`: `payments`: wallet movements — query, handler DTO, service, test that walks to the oldest row, `docs/payments.md`.
- [x] T3 | S1, S2, S3 | worker | commit `8c9565f`: `customer_accounts`: receipts and adjustments — two queries, DTO, service, tests, `docs/customer-accounts.md`.
- [x] T4 | S1, S2, S3 | worker | commit `85a4d9c`: `supplier_accounts`: payments and adjustments — two queries, DTO, service, tests, `docs/supplier-accounts.md`.
- [x] T7 | S2 | inline | Advisory closed: the walk-to-oldest test now covers all five logs, teeth proven by flipping the cursor comparison.
- [x] T5 | S1 | inline | `make fe-schema`, full suite, clippy, and the frontend check.

## Log

L1. User request (2026-11-28): "arranca con 137", after #117, #118 and #119 were merged.
L2. Discovery (2026-11-28): read-only explorer mapped the five endpoints end to end. They are five separate `sqlx::query!` statements with no shared paging helper; none returns a total, so the bare array stays. The frontend sends only `limit` on all five (no component sends `offset`), so the cursor is additive for the UI and the regenerated types are the only frontend change.
L3. Constraint (2026-11-28): `tests/openapi.rs::parameters_are_declared_in_the_location_the_route_uses` requires every non-path parameter to be declared as a query parameter, which `before_id` satisfies; and no index on the three ledger tables had the trailing `id` the row-constructor comparison needs, hence T1.

L4. T2 done (2026-11-28): the wallet movements log became the reference. Its RED is worth recording: with the module untouched the paging test panicked with `left: "adjustment_in", right: "expense"` (the old code ignored `before_id` and repeated the newest row) and the walk test reported "the walk never came back short: ten pages and the ledger did not end". The reference also pinned the two details the shape depends on: an unknown cursor and a cursor from another wallet both answer `200 []`, not a page and not an error. Committed as `26d7c96`.
L5. T3 done (2026-11-28): receipts and adjustments, sharing one DTO, both logs rewritten the same way; the receipts allocations query still reads the page it was handed. RED: three tests failed before the change for the same reason. Committed as `8c9565f`.
L6. T4 done (2026-11-28): supplier payments and adjustments, closing the three domains. RED: the same three-way failure. The payables window and the account statement keep `offset` and their tests stay green, which is the proof that the out-of-scope half really was left alone. Committed as `85a4d9c`.
L7. T5 done (2026-11-28): `make fe-schema` regenerated both artifacts — 46 insertions and 45 deletions across `openapi.json` and `schema.d.ts`, all of them the five operations trading `offset` for `before_id`. Full suite 607 tests (600 before the feature, plus a walk test per domain and the rewritten paging tests), clippy and fmt clean, frontend `svelte-check` 0 errors and 0 warnings.

L8. First native review, and the shape it changed (2026-11-28): the review approved but raised three WARNINGs worth acting on. (a) A stale client sending `offset` was answered `200` with the first page, silently — the DTOs now reject unknown parameters instead of ignoring them. (b) The cursor subquery carried only the entity predicate, so an entry from another log of the same customer could become a cursor and skip rows — the cursor is now resolved with the log's own `kind` filter, which makes that input an empty page. (c) `$2 IS NULL OR (created_at, id) < (SELECT …)` cannot be constant-folded in a generic plan, so the deep page could still scan from the newest row: the milestone the issue exists for. The shape was rewritten to resolve the cursor in Rust and compare a row constructor against scalar parameters, which is the only form that is an index range in both plan modes.

L9. T6 done (2026-11-28): all five logs migrated to the revised shape with real RED — seven new assertions failed against the old statements (three stale `offset` requests answered `200`, four foreign-log cursors returned a page) and pass after the rewrite. The full suite stays at 607 with no count change because the assertions were added to existing walk tests. The cursor probe is a fifth statement per page: bounded, primary-key, and the thing that makes both the foreign-cursor answer and the plan-mode guarantee possible.

L10. Advisory closed (2026-11-28): the two adjustments logs got the same seven-row walk the other three have, so every log now proves chaining past a page boundary on its own implementation. Teeth checked by flipping the cursor comparison in the customer adjustments query: the walk failed with `["70.00", "60.00", "50.00", "70.00", "60.00"]` — a repeat, which is exactly what its failure message names — and passed again once reverted. Suite 609.

## Reconciliation (2026-12-05)

`Delivery: pending user decision` was stale. Every commit this document lists is an
ancestor of `main` (`git merge-base --is-ancestor`), the GitHub issue is closed, and
the work landed through merged pull requests. Nothing in this feature is waiting on a
decision; the note above records the delivery state instead.
