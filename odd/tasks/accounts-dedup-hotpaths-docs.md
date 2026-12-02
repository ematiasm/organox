# accounts: deduplicate shared logic, optimize ledger hot paths/indexes, and sync docs

GitHub issue #165 (refs #162, #163, #164). Feature branch
`refactor/165-accounts-dedup-hotpaths-docs`. One commit per slice; each slice is
independently green and reviewable so slices can become chained PRs.

## Specs

S1. Code, comments, docs, tests, `odd/tasks/*.md` and commit messages are English
only (`AGENTS.md`). No `Co-Authored-By` and no AI attribution in commits.

S2. Keep `customer_accounts` and `supplier_accounts` SQL tables and static
`sqlx::query!` repositories separate. Only extract pure domain logic and helpers
into `src/accounts/`.

S3. Keep `frontend/src/lib/components/customer-drawer.svelte` and
`frontend/src/lib/components/supplier-drawer.svelte` independent. Do not merge
drawers; only their mount lines change.

S4. Keep OpenAPI `ToSchema` response schema names `AgingBucketsResponse`
(`src/openapi.rs:169`) and `PayablesAgingBucketsResponse` (`src/openapi.rs:217`)
intact so `openapi.json` and `frontend/src/lib/api/schema.d.ts` stay
byte-identical in Slice 1.

S5. `.sqlx/` offline cache is committed (`SQLX_OFFLINE=true` in CI). After ANY
`sqlx::query!` / `query_scalar!` change run `make prepare` and commit `.sqlx/`
with that slice. `openapi.json` and `frontend/src/lib/api/schema.d.ts` are
generated: never hand-edit them, run `make fe-schema`.

S6. Slice 1 creates `src/accounts/` (exported as `pub mod accounts;` in
`src/lib.rs`) with: `AccountPosition` (`balance`, `available_credit`,
`outstanding_total`, `is_consistent()`); `AgingBuckets`, `PortfolioTotals` /
`AccountReportTotals` backing `ReceivablesTotals` and `PayablesTotals`; one
amount validator (`> 0`, `round_dp(2) == amount`, `<= money::MAX_AMOUNT`)
replacing the 4 duplicate copies; `MAX_IDEMPOTENCY_KEY_LEN` (100) and
`normalize_idempotency_key`; `refundable_credit`; `ensure_distinct_ids`;
`begin_read_snapshot`; shared query DTOs or pagination clamp/recount helpers
preserving exact OpenAPI/`IntoParams` wire shapes; pure `plan_credit_application`
and `plan_refund_attribution`; shared error-mapping helpers. Entity-specific
messages and the customer-only `CreditLimitExceeded` are preserved.

S7. Slice 1 removes the dead inner replay branches. Customer:
`src/customer_accounts/repository/writes.rs:467-479` plus now-dead
`receipt_replay_entry` (`:337-354`), `allocated_sales_of` (`:506-516`) and
`RecordedReceipt.replayed` (`mod.rs:169`), unreachable because
`customer_accounts::service::collect` (`service.rs:234-267`) already locks and
checks `receipt_by_key_in` before inserting `wallet_movements`. Supplier:
`src/supplier_accounts/repository/writes.rs:383-395` plus now-dead
`payment_replay_entry` (`:260-277`), `allocated_purchases_of` (`:436-446`) and
`RecordedSupplierPayment.replayed` (`mod.rs:151`), unreachable because
`supplier_accounts::service::record_payment` (`service.rs:207-226`) already
checks `payment_by_key_in` first. Update the repo-direct integration tests in
`tests/customer_accounts.rs` and `tests/supplier_accounts_ledger.rs` (e.g.
`:144`) that invoked repo-level replay. Service/HTTP idempotency replay tests
stay green.

S8. Slice 2 keeps `migrations/0033_credit_refund_allocations.sql`. The plan's
original rationale is FALSE and was corrected in log L2: the two cited joins
(`src/credit_notes/repository.rs:166-172`,
`src/purchase_returns/repository.rs:229-236`) read the pre-0033
`customer_account_allocations` / `supplier_account_allocations` tables with an
INNER JOIN and no fallback, so they prove nothing about 0033. The verified
rationale: 0033 owns the two attribution tables the code actually writes and
reads (`customer_accounts/repository/writes.rs:547,672,1040,1077`;
`supplier_accounts/repository/writes.rs:480,604,726,763`), four deferred
per-source ceilings no later migration redefines (`0033:65/:85`, `:91/:114`,
`:291/:311`, `:317/:340`), and the refund-aware replacements of
`customer_account_allocations_fit_receipt` (`0033:122`) and
`supplier_account_allocations_fit_payment` (`0033:348`).
`migrations/0034_document_immutability_and_ledger_ceilings.sql:16-21` creates no
`unapplied_credit >= 0` constraint of its own and explicitly relies on 0033's
per-receipt ceiling for that guarantee. `0040:14` and `0040:134` drop 0033's
triggers without `IF EXISTS`, and `0040:98`, `0040:229` and `0042:81` redefine
its functions, so 0033 cannot be removed without rewriting those migrations and
losing the ceiling. Optimize 0033's write path with the `UNNEST` batching of S11
instead of dropping it.

S9. Slice 2 makes lock evidence non-constructible: `CustomerLock` (private
`customer_id: Uuid`, accessor `customer_id()`) returned by `lock_customer`, and
`SupplierLock` returned by `lock_supplier`, preserving advisory lock seeds `0`
(customer) and `1` (supplier). `SET LOCAL lock_timeout = 0` becomes
`RESET lock_timeout` in `src/customer_accounts/repository/writes.rs:77` and
`src/supplier_accounts/repository/writes.rs:62`, with accurate doc comments.
Write functions take `&CustomerLock` / `&SupplierLock` instead of re-calling the
lock, so each multi-step transaction acquires the lock exactly once:
`sales/repository.rs:855,995`; `purchases/repository.rs:879,1022`;
`customer_accounts/service.rs:234,301` and `:375,421`;
`supplier_accounts/service.rs:205,254` and `:325,371`;
`credit_notes/repository.rs:916,1004,1049`;
`purchase_returns/repository.rs:830,1007,1021`. Lock ordering in
`authorize_credit` stays: advisory lock FIRST, then `SELECT ... FOR UPDATE` on
the `customers`/`suppliers` row.

S10. Slice 2 adds `AccountBalances { pub balance: Decimal, pub available_credit:
Decimal }` in `src/accounts/` and lightweight `account_balances_in` in
`customer_accounts/repository/reads.rs` and `supplier_accounts/repository/reads.rs`
computing ONLY `balance` and `available_credit` (no per-sale/per-purchase
`GROUP BY` or `LEFT JOIN` CTEs for `outstanding_total`). Every write-guard and
non-statement caller switches to it (16 at the time, 15 after the review
correction below). `account_statement`
(`customer_accounts/service.rs`, `supplier_accounts/service.rs`) keeps reading
the full position in one query. The slice first derived `outstanding_total` by
summing the `outstanding_sales`/`outstanding_purchases` it already lists, which
is consistent only because that page runs in a `REPEATABLE READ` snapshot; the
review flagged the coupling and the correction put all three fields back in one
statement, so the ledger identity no longer depends on the isolation level. A
checkout reads balances at
most once: `sales::repository::complete` passes the `authorize_credit` reading
into `record_charge`/`apply_available_credit` under the same `&CustomerLock`.
`record_credit_refund*` returns the updated post-refund `AccountBalances` instead
of a second scan in `customer_accounts::service::refund_credit` (`writes.rs:1239`
+ `service.rs:435`) and `supplier_accounts::service::refund_credit`
(`writes.rs:887` + `service.rs:385`).

S11. Slice 2 makes `attribute_refund_to_receipts`
(`customer_accounts/writes.rs:1182-1215`) and `attribute_refund_to_sources`
(`supplier_accounts/writes.rs:832-865`) call `accounts::plan_refund_attribution`
and execute a single `INSERT INTO ... SELECT ... FROM UNNEST($1::uuid[],
$2::uuid[], $3::numeric[])`, mirroring `apply_available_credit`
(`customer_accounts/writes.rs:804-817`, `supplier_accounts/writes.rs:683-696`).

S12. Slice 3 creates `migrations/0043_account_and_sales_indexes.sql` dropping
`sale_items_sale_id_idx`, `purchase_items_purchase_id_idx`,
`purchase_return_items_return_idx`, `customer_account_entries_customer_idx` and
`supplier_account_entries_supplier_idx`, and creating
`sales_completed_at_id_idx` (`ON sales (completed_at DESC, id DESC) WHERE status
= 'completed'`), `customer_account_entries_customer_kind_created_id_idx` and
`supplier_account_entries_supplier_kind_created_id_idx` (`(entity_id, kind,
created_at DESC, id DESC)`). A `tests/db_invariants.rs` test asserts on
`pg_indexes` that the 5 are absent and the 3 exist. The migration comment must
state the real reason per index, corrected in log L2: the three item-line
indexes are strict leading-prefix subsets of their `*_unique_product` UNIQUE
constraints, but the two ledger indexes are NOT —
`customer_account_entries_customer_idx` and
`supplier_account_entries_supplier_idx` are `(entity_id, created_at)` ascending
while `0037`'s `*_created_id_idx` are `(entity_id, created_at DESC, id DESC)`.
They are still redundant (equality on `entity_id` pins the leading column, a
backward scan of the covering index yields `created_at ASC, id ASC`, and the
covering index additionally orders by `id`, which they cannot), and the
migration must supersede the `0037:8-10` note that deliberately kept them. No
query loses an ordering it had.

S13. Slice 4a creates `frontend/src/lib/components/account-aging-report.svelte`
and keeps `receivables/+page.svelte` and `payables/+page.svelte` as thin
wrappers passing party-specific config (`kind: 'receivables' | 'payables'`).
Preserve 100% of existing copy, routes and behavior (pinned by
`frontend/e2e/report-search.cjs` and `nav-shell.cjs`): `<h1>` `'Receivables'`
vs `'Payables'`, exact subtitles, search placeholders `'Search by customer or
document…'` vs `'Search by supplier or document…'`, empty/out-of-range strings,
`'No open accounts match “...”'`; 250ms debounced URL sync (`?search=...`) with
timer cleanup on unmount AND on pager clicks; row links to
`/customers?id=${row.customer_id}` vs `/suppliers?id=${row.supplier_id}`; 3 KPI
totals; 4 aging bucket cards `0–30`, `31–60`, `61–90`, `90+`; `PAGE_SIZE = 50`.

S14. Slice 4b creates `frontend/src/lib/components/account-panel.svelte` with a
discriminated `party: 'customer' | 'supplier'` prop (`entityId`, `balance`,
`availableCredit`, `onMutated`) matching `account-document-dialog.svelte`, covers
every verified difference through a typed party adapter (API calls
`getCustomerAccount`/`collectCustomerReceipt`/`refundCustomerCredit` vs
`getSupplierAccount`/`recordSupplierPayment`/`refundSupplierCredit`; field
normalization `outstanding_sales`/`sale_id`/`credit_note_id` vs
`outstanding_purchases`/`purchase_id`/`purchase_return_id`; money helper
`allocateOldestFirst` vs `allocatePurchasesOldestFirst`), updates ONLY the mount
lines in `customer-drawer.svelte:338-343` and `supplier-drawer.svelte:336-341`,
and deletes `customer-account-panel.svelte` /
`supplier-account-panel.svelte`. Preserve exactly: inverted wallet direction
arrows — customer primary select `→ {wallet_name}` and refund select
`← {wallet_name}`; supplier primary select `← {wallet_name}` and refund select
`→ {wallet_name}`. Preserve exact DOM IDs, `data-slot`, ARIA roles and
accessible names (pinned by `frontend/e2e/account-actions.cjs` and
`customers.cjs`): `[data-slot="account-actions"]`,
`[data-slot="balance-ledger"]`, `[data-slot="account-document-dialog"]`,
`[role="alert"]`, `[role="status"]`, zero `[role="tablist"]`, zero
`'Manual adjustment'` button; customer IDs `#receipt-method`,
`#receipt-amount`, `#receipt-note`, `#customer-refund-method`,
`#customer-refund-amount`, `#customer-refund-note`, aria-label
`Allocation for sale ${id}`; supplier IDs `#supplier-payment-method`,
`#supplier-payment-amount`, `#supplier-payment-note`,
`#supplier-refund-method`, `#supplier-refund-amount`, `#supplier-refund-note`,
aria-label `Allocation for purchase ${id}`. Preserve exact copy:
`'Collect payment'`/`'Record receipt'` vs `'Pay supplier'`/`'Record payment'`;
`'Refund credit'`, `'Record credit refund'`, `'Use full credit'`; `'In customer
favor'`/`'Customer owes'` vs `'Credit with supplier'`/`'We owe supplier'`;
`'Sale #...'`/`'Credited'`/`'Credit note'` vs `'Purchase #...'`/`'Returned'`/
`'Purchase return'`; `'Receipt'`/`'Payment'`/`'Credit refund'`/`'Return
credit'`.

S15. Slice 5 removes every remaining contradiction. `docs/customer-accounts.md`:
`:16` drop `"manual debt adjustment"` (removed in `0040`); `:21` add
`idempotency_hash`; `:31-33,37-39` stop claiming `customer_account_entries`
forbids `note` on `sale_charge`/`receipt`/`credit_refund` and document that
writes store `note` on both tables while reads display `wm.note` where linked;
`:85` `"only a receipt entry may own allocations"` -> `receipt` or
`credit_note_credit`; `:90-95` fix `"the server never invents allocations"` to
manual-first then oldest-first FIFO of any remainder; `:140-156` reflect
`surplus_mode = customer_credit` (`credit_note_credit`) and proportional refunds
over remaining tender capacity; `:241-242` document `409 IdempotencyConflict`;
`:267-268` drop shipped `"Store credit from cash returns"` from "What is
missing". `docs/supplier-accounts.md`: `:21` add `purchase_return_id` and
`idempotency_hash`; `:93,103` `"only a payment entry may own allocations"` ->
`payment` or `purchase_return_credit`; `:106` ceiling
`charge(purchase)` -> `charge(purchase) - cancelled(purchase)`; `:109-114` fix
`"the server never invents allocations"`; `:131` `suppliers.credit_limit` is
informational only; `:201-202` add `cancelled` to `outstanding_purchases`;
`:247-248` document `409 IdempotencyConflict`. `docs/credit-notes.md:50` mention
optional `surplus_mode` and `idempotency_key`. OpenAPI/internal comments:
`src/payments/handlers.rs` `:88`, `:90-92`, `:154-158`, `:309-312`;
`src/customer_accounts/handlers.rs` `:57-59`, `:315-317`, `:208-209`,
`:222-224`, `:443`, `:336`, `:408`; `src/supplier_accounts/handlers.rs`
`:56-57`, `:318-319`, `:209-210`, `:224-226`, `:442`, `:338`, `:407`;
`src/credit_notes/handlers.rs` `:136-138`, `:157-160`;
`customer_accounts/service.rs:134-136`, `customer_accounts/repository/mod.rs:151-153`,
`customer_accounts/model.rs:204-205`, `supplier_accounts/service.rs:129-131`.
Then `make fe-schema`; the regenerated `openapi.json`/`schema.d.ts` diff is
doc/description only, no breaking type or path change.

S16. Every slice ends with `make check` green (`cargo fmt`, `cargo clippy
--all-targets -- -D warnings`, `cargo test`, `make fe-check`). Slice 1 also
asserts `git diff --exit-code openapi.json frontend/src/lib/api/schema.d.ts` is
empty, and runs `make prepare` when a removed query changes `.sqlx/`. Slice 3
also runs `cargo test --test db_invariants` and verifies the migration on a fresh
database. Slice 4a/4b also run `make fe-build` and the named Playwright probes
against a running local server.

S17. Do not push and do not open PRs without user approval.

## Tasks

| ID | Task | Specs | Commit |
| --- | --- | --- | --- |
| T1 | Shared backend domain module in `src/accounts/` + dead inner replay removal | S1,S2,S4,S5,S6,S7,S16 | `90263d5` |
| T2 | Single advisory lock proof, lightweight balances, `UNNEST` refund attribution | S1,S8,S9,S10,S11,S16 | `4637398` (2a), `54b5695` (2b), `d99c22f` (2c) |
| T3 | Index cleanup and missing-index migration `0043` + `db_invariants` assertions | S1,S12,S16 | `a6dd1f6` |
| T4 | Shared `AccountAgingReport` component for receivables/payables | S1,S3,S13,S16 | `2eb84f2` |
| T5 | Shared `AccountPanel` component, drawers stay independent | S1,S3,S14,S16 | `e209a0a` |
| T6 | Docs and OpenAPI annotation sync | S1,S15,S16 | `0994181` |

## Delivery

Work-unit commits on `refactor/165-accounts-dedup-hotpaths-docs`, one per
reviewable unit, each independently green. Slice 2 is delivered as three
green commits — 2a lock proofs, 2b lightweight balances, 2c `UNNEST`
attribution — because the single slice the plan describes is far past the ~400
authored-line review slice on its own; each sub-commit is green on its own and
all three map to T2. Slices 1 and 4b are cohesive deletions that exceed the
same bound as single mechanical units (a shared module extraction and a
component merge); they stay one commit each so every caller moves with its
definition, and the size is recorded here and in the handoff report instead of
being split into commits that would not compile on their own.

## Log

L1 (verbatim user request). "vamos a empezar a trabajar en el issue #165." followed
by the full plan: implement GitHub issue #165 (`accounts: deduplicate shared logic,
optimize ledger hot paths/indexes, and sync docs`) in `/home/ematiasm/organox`
slice by slice, with mandatory repository rules (English only, KISS, keep
`customer_accounts`/`supplier_accounts` tables and repositories separate, keep the
drawers independent, committed `.sqlx/`, generated `openapi.json`/`schema.d.ts`,
`make check` at the end of every slice, feature branch
`refactor/165-accounts-dedup-hotpaths-docs`, one independently green Conventional
Commit per slice, no push and no PR without user approval), the six slices
(1: shared backend domain + dead inner replay removal; 2: lock proof tokens,
lightweight balances, `UNNEST` refund attribution, keep migration `0033`; 3: index
cleanup and missing indexes migration `0043`; 4a: shared aging report; 4b: shared
`AccountPanel` with independent drawers; 5: docs and OpenAPI sync), and a final
handoff report with the commit list and line counts, the exact verification
results, and confirmation that all issue #165 acceptance criteria are met
including the documented rationale for keeping migration `0033`.

L2 (evidence correction, no requirement change). Two premises the plan cited are
factually wrong and were replaced by verified evidence before T2/T3 implemented
them. (a) S8's claim that `credit_notes/repository.rs:170-173` and
`purchase_returns/repository.rs:234-237` derive `wallet_id` through 0033's tables
is false: those queries join the pre-0033 `customer_account_allocations` /
`supplier_account_allocations` with an INNER JOIN and no fallback. Keeping 0033
stands on different, verified evidence: the two attribution tables and four
deferred ceilings that 0033 owns and the code depends on, `0034:16-21` relying on
its per-receipt ceiling for `unapplied_credit >= 0`, and `0040`/`0042` depending
on its schema. (b) S12's claim that the two ledger entry indexes are "strictly
covered" is imprecise: they are `(entity_id, created_at)` ascending, not a single
column, and the covering `0037` index reverses the second column. Dropping them
stays correct (no query loses an ordering), but the migration must state the real
reason and supersede the `0037:8-10` note that kept them. (c) Removed during
review of T1: an unused `aging_bucket` Rust mirror of the SQL bucket CASE, because
that boundary is already pinned against the real SQL by
`tests/account_reads.rs:1100-1250` and a second source of truth can only drift.

L3 (review disposition, decided by the user). Native review is due for this
branch (`nativeRisk: high`, `reviewDue: true`, candidate `main..HEAD`, 10351
changed lines across 67 files). The user deferred it to PR time: each slice is
its own review candidate when the chained PRs are opened, so no native review
runs on the accumulated branch. Delivery, push and PR creation remain the
user's decisions (S17).

L4 (delivered state). All six tasks are committed and each slice ended with
`make check` green: `90263d5` T1 (1923 authored lines), `4637398` + `54b5695` +
`d99c22f` T2 (2a 2027, 2b 1212, 2c 475), `a6dd1f6` T3 (106), `2eb84f2` T4 (926),
`e209a0a` T5 (1766), `0994181` T6 (512). `openapi.json` and `schema.d.ts` stayed
byte-identical through T1-T5 and the T6 regeneration changed description text
only. The four named Playwright probes ran against a locally served build:
`report-search` 11/11, `nav-shell` 19/19, `account-actions` 10/10, `customers`
14/14.

L5 (native review of T2/2b, lineage `review-87a8b193d2890d0d`). Approved, and
the authority was consumed. The candidate was the 2b commit alone, reviewed as
`4637398..54b5695` in a detached worktree, because a committed-range candidate
always ends at the checked-out HEAD rather than at a mid-branch commit.

The review raised one CRITICAL correction finding,
`R3-statement-position-snapshot`. Its stated mechanism was wrong: it described
READ COMMITTED, while `account_statement` opens `begin_read_snapshot`, which sets
`REPEATABLE READ, READ ONLY`, and both reads run on that same transaction, so the
interleaving window it described did not exist. The concern behind it was still
real — the derivation was consistent only by virtue of a `SET TRANSACTION` line
thirty lines away — so the correction restored the single-query read this slice's
own spec allowed for that page (`8d779f6`). The targeted validator approved the
correction before the acknowledgement burned the authority.

Two advisory findings were left as follow-ups, never corrections: the balances
oracle tests do not seed `credit_note_credit` / `purchase_return_credit`, which
are exactly the entry kinds each light query counts specially, so the
light-versus-full agreement is unpinned for those kinds; and
`apply_available_credit`'s cap is now caller-supplied, bounded only by the
deferred per-source ceilings.

L6 (native review of T2/2a could not run). `gentle_review` start on the 2a
commit returned `lens_context_budget_exceeded` at preflight with no authority
created, with three lenses: the provider refuses to build reviewer evidence for a
2027-line candidate. 2b at 1212 lines fits with two lenses. Reviewing 2a needs
smaller commits in history, which this branch cannot offer, because the
lock-proof signature change has to land together with every caller to keep the
commit green.

L7 (user review correction, before PRs). The user reviewed the branch and handed
over sixteen findings; fifteen were true and are fixed in `bf04fd3` (code, tests,
migration, frontend) and `95a5082` (docs). One was partly wrong: it said the
`reads.rs` comments still described the reverted `outstanding_total` derivation,
but those were already correct after `8d779f6`; only the two `account_statement`
test comments were stale, and only those changed.

Two of the fixes are behavioural and deliberate. `plan_refund_attribution` now
validates each share like `plan_credit_application` does, so a sub-cent share is
refused instead of being silently rounded by `numeric(14,2)`.
`charge_customer_account` now demands the proof whenever the decided amount is
positive, matching the purchases side, so a decided charge can no longer be
skipped in silence. The other findings were the advisory the 2b review had
already raised (the oracle tests missing the two special entry kinds), a dead
`RepoError::IdempotencyConflict`, the `purchase_returns` idempotency cap, an
`IF NOT EXISTS` gap that made `0043`'s own comment false, a self-comparing
assertion, an unused panel parameter, and a set of stale doc claims.

Editing `0043` after it had been applied changed its checksum, so the
development database's `_sqlx_migrations` row for version 43 was deleted and the
migration re-applied: it succeeded, which is itself the proof that the
`IF EXISTS` / `IF NOT EXISTS` pair makes it idempotent. Nothing was reset and no
data was touched.

L8 (closing disposition, decided by the user). T2/2a closes without a native
review. The provider will not build reviewer evidence for a 2027-line candidate
(`lens_context_budget_exceeded`, measured twice), and the alternatives were a
single-lens review that drops `risk` and `reliability`, or a history rewrite
that would invalidate the already-consumed 2b receipt. The user chose to close it
on the independent verification that confirmed 8/8 concurrency claims plus the
`CustomerBusy` / `SupplierBusy` / `one_advisory_lock_acquisition` /
`allocate_*_busy` tests.

Delivery: `chain_strategy=stacked-to-main`, eight stacked PRs, one per work unit,
each based on the previous slice's branch and opening against `main` once its
predecessor merges.
