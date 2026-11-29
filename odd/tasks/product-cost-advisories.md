# Product cost advisories after review

Two non-blocking findings from the approved review of `feat/product-cost-markup`
(lineage `review-ff434a0c2b09533a`). The third advisory — the unrelated
`skills/system/run-workflow/SKILL.md` the candidate carried — is resolved by the
merge itself: that commit is now part of `main`.

Branch: `fix/product-cost-advisories`

## Specs

S1. Prove the recency ordering behind `last_purchase_unit_cost`. Review claim,
    verbatim: "The recency selection behind last_purchase_unit_cost is unproved:
    the added correlated subquery orders completed purchases by completed_at
    descending then id descending, but the only test creates one completed
    purchase plus one newer draft, so any completed row satisfies the assertion
    and neither which completed purchase wins nor the id tie-break is exercised.
    A second completed purchase at a different unit cost would prove the
    ordering that the drift warning depends on."

S2. Close the lost-update window a cost-only PATCH introduced. Review claim,
    verbatim: "A PATCH that names only cost now also writes price, derived from
    the stored pair read earlier in the same request with no transaction
    spanning the read and the update, so a concurrent PATCH that explicitly sets
    the price between the read and the write is silently overwritten by the cost
    edit's derived price. Baseline requests wrote only the columns they named,
    so independent concurrent edits commuted; the candidate introduces a
    lost-update window in which an operator's explicit price is replaced by a
    value computed from a stale pair."

## Tasks

| ID | Specs | Route | Commit |
|---|---|---|---|
| T1 | S2 | `gentle-ai-worker`: lock the priced row, derive, write, commit | `d8d619a` |
| T2 | S1 | `gentle-ai-worker`: order and tie-break assertions | `d8d619a` |
| T3 | S1, S2 | probes from the independent verifier | `0fead11` |
| T4 | S1, S2 | native review: approved, no correction | reviewed, not committed |

The behaviour and its tests belong to the same work unit: S2 must not change the
derivation, only when it observes the row.

## Log

L1. "hace el merge + limpieza y después segui con los advisory"

L2. Advisory claims quoted verbatim in S1 and S2 (they are the reviewers' own
    text; the review statement classified all three as non-blocking).

D1. T1 and T2 share one commit: the ordering assertions and the concurrency test
    live in the same integration test file, and the behaviour plus its tests are
    one unit a reviewer can judge alone.

D2. Independent verifier (required by the escalated item 4): S1 and S2
    satisfied, no change-caused blocking finding. It confirmed the derivation is
    byte-identical to `main`, that the PATCH holds exactly one row lock (no
    AB-BA pair against the stock, sale or purchase paths), that every early
    error returns before the commit and therefore rolls back, and that the
    concurrency test cannot pass vacuously.

D3. Probes from that verification, added as T3: the update path's
    `ServiceHasNoStock`, `SkuTaken` and 404 answers had no committed test, and
    `list_products` carries its own copy of the last-purchase subquery that no
    test pinned. All four pass against the candidate.

D4. Not done, deliberately: moving input-only validation ahead of the row lock
    would shrink the lock window, but it would also change which error a PATCH
    on a missing product reports and it departs from the minimal shape the
    finding asked for. The lock is per product and an SMB catalog is not a
    contention surface.

D5. Native review (lineage `review-d37e2bac92f4f36e`, lenses resilience and
    reliability, tier medium): approved on the last admitted event, no refuter
    and no correction. Three SUGGESTION findings, all non-blocking and left as
    later work by the review's own statement:

    - `R3-doomed-update-holds-row-lock`: a PATCH that will fail validation now
      takes the row lock before validating and holds it until the dropped
      transaction rolls back. Deliberate, documented in the notes: validating
      before the lock would change which error a PATCH on a missing product
      reports. Bounded cost on one product's row.
    - `R4-lock-before-validate`: the same tradeoff seen from the resilience
      lens.
    - `R3-list-tiebreak-unpinned`: the list-view probe pins `completed_at`
      ordering and draft exclusion but not the greater-id tie-break, which only
      the detail-view test proves. Closing it means seeding two completed
      purchases with an equal `completed_at` in the list test; it is base
      behaviour that predates this batch, and the review states that an
      advisory is never a reason to re-run it on this candidate.

D6. `R3-list-tiebreak-unpinned` closed: `list_exposes_the_last_completed_purchase_cost`
    now seeds a third completed purchase that shares `completed_at` with the
    newer one and carries the greater id, so the list's own copy of the subquery
    is exercised on the same tie the detail view proves. Dropping the status
    filter or `completed_at DESC` fails it; dropping only `id DESC` stays
    plan-dependent, which is why the assertion pins the row the list chooses
    instead of claiming a guaranteed red for every possible rewrite.
