---
title: 0013 — The supplier credit limit is informational, not a purchase ceiling
owner: TBD
sources:
  - src/supplier_accounts/repository/writes.rs
  - tests/purchases.rs
verified: f53bfa9
status: current
---

# 0013. The supplier credit limit is informational, not a purchase ceiling

- **Status:** accepted
- **Date:** 2026-12-09
- **Deciders:** TBD
- **Affects:** on-account purchase completion, `suppliers.credit_limit`, `docs/purchases.md`

## Context

`docs/purchases.md` claimed that completing a purchase verifies
`balance + on_account <= suppliers.credit_limit` and rejects with `409`
naming the remaining credit. The code never did that:
`authorize_credit` (`src/supplier_accounts/repository/writes.rs`), the
function on the completion path when this ADR was accepted, took the
amount as `_amount`, used it nowhere, and returned only the active-supplier
check and the account balances. Its doc comment recorded the omission as
deliberate: `suppliers.credit_limit` is "kept as an informational reference
cap rather than a hard block so recording received inventory and real
payables is never prevented", and the balances were read anyway because the
caller reuses them for automatic credit application. After the unified
sub-ledger refactor (ADR 0015) the completion path splits those steps:
`ensure_active_supplier` (`src/supplier_accounts/repository/writes.rs:85-101`)
verifies activity and reads no amount or balances, while
`apply_available_credit`
(`src/supplier_accounts/repository/writes.rs:105-140`) reads only unapplied
credit sources to auto-apply them. Neither compares against `credit_limit`.

`docs/supplier-accounts.md` and `docs/suppliers.md` already described the
real behaviour, so the documents contradicted each other; the stale claim was
tracked as issue #253. Tests pin the non-enforcement: a purchase completes
with `credit_limit = 0` and above a positive limit
(`tests/purchases.rs:1182`, `on_account_purchase_allows_exceeding_informational_credit_limit`).

The asymmetry with customers is real: the customer side refuses an
on-account amount above the customer's remaining credit (`409`, naming what
is still available). A sale on account extends credit the business may
decline; an on-account purchase records a payable for goods already
received. Blocking completion would strand received inventory behind a
possibly stale or mistyped cap.

## Decision

`suppliers.credit_limit` is recorded and validated, but never enforced as a
ceiling. No writer compares `balance + on_account` against it: exceeding the
limit does not reject, roll back, or name remaining credit. The recorded
`NULL` / `0` / positive values keep their supplier-level meaning
(`docs/suppliers.md`), but none of them gates a purchase. The balances
the completion path reads (now in `apply_available_credit`) exist for the
automatic credit application that runs in the same transaction, not for a
ceiling check.

## Alternatives considered

| Alternative | Why not | Where |
|---|---|---|
| Enforce the ceiling at completion (`409` naming remaining credit) | A stale or low cap would block recording inventory already received and the payable it creates — the exact outcome the non-enforcement rationale rules out — and it would break the tests that pin completion above the limit | Issue #253, option 1 |
| Drop the `credit_limit` column | Loses a recorded reference value operators already set through the API and UI, and breaks the supplier contract, to fix what is only a documentation lie | Issue #253, option 2 scope |

## Consequences

- Good: `docs/purchases.md` now matches `writes.rs` step by step, and the
  three documents agree.
- Good: receiving inventory can never be blocked by a stale cap; no
  behaviour or test changes.
- Bad: the asymmetry with the customer side will keep surprising readers who
  expect mirrored accounts; this ADR is the record that it is intentional.
- Bad: nothing protects an operator who sets `credit_limit` expecting a
  guardrail, and purchase-screen copy that presents a remaining/exceeding
  limit still implies one. Fixing that copy is a separate UI follow-up, not
  part of this decision.
- Bad: enforcing the ceiling later requires superseding this ADR, adding
  the `409` error mapping, and rewriting the pinning tests.
