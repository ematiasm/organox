# Architecture docs in the repository

Bring `/skill:architecture-docs init` to `organox`: a `docs/` tree whose every claim points at the code it describes, with front matter so staleness is computable, and Mermaid diagrams that render on GitHub. Runs on branch `docs/architecture-docs`.

## Specs

- **S1** — The user asked for the `architecture-docs` command `update`, then chose to target this repository: "organox".
- **S2** — Because neither `organox` nor `tempox` carries the skill's front matter, the user chose "Full init first": "I map the repo and create docs/README.md, glossary, architecture/, adr/, security/, operations/, api/, features/ from the templates, then update them. This is a large restructure, not an update."
- **S3** — Scope confirmed as "Proceed as planned": "**Touches:** the 13 existing docs (front matter only, plus one appended `## Lifecycle` section in 6 of them) and ~24 new files under `docs/`. Nothing existing is rewritten or moved; `README.md` keeps its 13 links."
  - Corrected by L7 after reading the schema: the `## Lifecycle` section goes only to the documents whose entity owns a real status field — **3, not 6**. Nothing else in S3 changed.
- **S4** — Landing: "Commit in slices" — "I stage exactly the `docs/` paths I write (and `README.md` if a link changes). Your dirty `design/system.html`, `design/system.md` and `design/purchases-workspace/` are never staged."
- **S5** — Skill rules that bind the work: every statement names the file, symbol or command it comes from; never invent numbers or policy (SLOs, retention, scale, roles) — leave `TBD (owner: …)` plus an Open questions section; mark deduced intent `> Inferred: …`; generated contracts carry the generated marker and a regeneration command; one fact one place (link, don't copy); never delete a human-written section.
- **S6** — Diagrams are Mermaid only (`flowchart`, `sequenceDiagram`, `stateDiagram-v2`, `erDiagram`, `classDiagram`); C4 levels are drawn with `flowchart` + subgraphs, not `C4Context`; one idea per diagram, under ~25 nodes, no emoji.
- **S7** — Front matter on every hand-written document: `title`, `owner`, `sources`, `verified`, `status`. `verified` is the short HEAD of the commit checked against. `docs/README.md` is written last and is the map.

## Tasks

| ID | Spec | What | Route | Commit |
| --- | --- | --- | --- | --- |
| T1 | S1-S3, S5-S7 | Front matter on the 13 existing docs; `## Lifecycle` state diagrams appended to the 3 that own a real status field (auth, sales, purchases — S3's "6" was an estimate the schema refuted, see L7) | worker, surfaces `docs/*.md` (explicit list) | `docs(arch): front matter and lifecycles on the feature docs` |
| T2 | S5-S7 | `architecture/` (c4-context, c4-containers, deployment, nfr) + `data-model.md` + `api/README.md` | worker, surfaces `docs/architecture/**`, `docs/data-model.md`, `docs/api/**` | `docs(arch): system context, containers, deployment and the data model` |
| T3 | S5-S7 | `adr/0001…0012` from decisions the repo already states | worker, surfaces `docs/adr/**` | `docs(adr): record the decisions the code already makes` |
| T4 | S5-S7 | `security/` (data-classification, threat-model) + `operations/` (config, errors, local-setup, deploy-and-rollback, runbooks) | worker, surfaces `docs/security/**`, `docs/operations/**` | `docs(ops): config, errors, deploy and the security posture` |
| T5 | S5-S7 | `glossary.md`, then `docs/README.md` last; `docs-check.mjs` clean | parent | `docs(arch): index the documentation` |

## Commits

Branch `docs/architecture-docs`, off `main` (`a8d4b33`) — the work started on `feat/product-group-shared-category`, whose PR #250 merged mid-run, so T1's slice was recovered by cherry-pick onto the new branch.

| Task | Commit | Slice |
| --- | --- | --- |
| T1 | `b60b781` | front matter ×13 + 3 Lifecycle sections |
| T1 | `68d987c` | the `verified` stamp moved to the audited commit |
| T2 | `6759fcd` | architecture: c4-context, c4-containers, deployment, nfr |
| T2 | `02e5830` | data-model: 4 erDiagrams, dictionary, money rules |
| T2 | `74f6a16` | api: the generated contract and how to regenerate it |
| T3 | `e470329` | ADR 0001-0006: origin, sessions, argon2id, cookie, stock, ledgers |
| T3 | `4f96f15` | ADR 0007-0012: migrations, roles, tenancy, errors, money, deactivation |
| T4 | `077e7ef` | security: data classification, threat model |
| T4 | `19bdd37` | operations: config, errors, local setup |
| T4 | `0dff4d9` | operations: deploy-and-rollback + 2 runbooks |
| T5 | `46de133` | docs/README.md index + glossary |
| T5 | `e4d84b1` | this record |

The set is one branch of 3,612 authored lines, deliberately sliced into per-unit commits because a single 3,600-line documentation commit cannot be reviewed. Delivery shape (one PR, or several) is the maintainer's decision, not this task's.

## Log

- **L1** (user) `<skill name="architecture-docs" …>update` — the skill's `update` command, no other instruction.
- **L2** (parent) The session cwd is `/home/ematiasm`, a git repository with no commits, so `update` had no target. Asked which repository and how to treat the missing front matter.
- **L3** (user) Target: **organox**. Missing front matter: **Full init first**.
- **L4** (parent) Repository facts that shaped the plan: 13 hand-written feature docs at `docs/*.md` (3.4k lines, all linked from `README.md`), zero Mermaid, zero front matter; `odd/tasks/` already holds 38 feature specs and their decisions (corrected from "18", see L16).
- **L5** (user) Scope stands as planned; commits in slices on the current branch.
- **L6** (parent) Convention decision, declared in `docs/README.md`: feature docs stay at `docs/<feature>.md` (the project's own convention, already linked from `README.md`) instead of moving the 13 files to `docs/features/<name>/`; the skill's typed folders hold the system-wide layer around them.
- **L7** (parent) T1 landed as `971ceeb` with 13 front-matter blocks and **3** Lifecycle sections: `users.is_active` + sessions (auth), `sale_status` (sales), `purchase_status` (purchases). `credit_notes`, `customer_account_entries` and `supplier_account_entries` have no status column — only a `kind` enum and an append-only ledger — so S3's "6 of them" was an estimate that the schema refuted. Deactivation lifecycles (`customers.is_active`, `suppliers.is_active`, `products.is_active`) exist but were **not** added: a two-state boolean is already documented in prose (`docs/customers.md:7-15`), and S3 freezes the existing bodies apart from the Lifecycle append.
- **L8** (parent) HEAD moved during this session: a parallel session committed `6acaa1d` (catalog group-category work) which also edited `docs/catalog.md`. T1 edited the post-commit tree, so the combination is intact (`git diff` on `docs/catalog.md` is prepend-only). `verified` was restamped from `22c5c94` to `6acaa1d` for accuracy.
- **L9** (parent) Findings raised by T1 that stay **open** because S3 freezes the existing bodies — recorded, not fixed:
  - `docs/purchases.md` states that `suppliers.credit_limit` is enforced at completion with a `409` naming remaining credit. It is not: `authorize_credit` (`src/supplier_accounts/repository/writes.rs:134-154`) takes `_amount` unused and checks only `is_active`.
  - Six documents cite migrations that no longer exist after the pre-production schema squash (`0024_purchases.sql`, `0026_supplier_credit_limit.sql`, `0027`-`0031`, `0040`-`0042`): customers, customer-accounts, supplier-accounts, suppliers, payments, purchase-returns.
  - `close_sale` (`src/sales/repository.rs:1032-1045`) omits `AND status = 'draft'` from its `UPDATE`, unlike `cancel` (`:481`): the guard is the earlier `FOR UPDATE` read, so a bypass surfaces the trigger's exception as `500` instead of `409`.
- **L10** (parent) Delivery: pushed `docs/architecture-docs` and opened PR #252 (16 commits, 43 files, +3,635, `type:docs`, issue #251). CI green twice. Merge left to the maintainer.
- **L11** (user) Handed back an outside review of the branch with **ten blocking factual errors**. All ten confirmed against the code and fixed in `9e5af1e`; stamps moved in `dc5a37c`. They share one root cause worth naming: **a code comment was read as an enforced rule**, or a mechanism was credited with more than it does. Instances: the request id never reaches the log (`DefaultMakeSpan` records no headers); `db-reset` and `dev-user` were swapped for lockout clearing; the backup dump excludes no table, so sessions do come back; a blocked retry does not extend the lock; auth's session transitions lumped four endpoints under one guard; aging reads `completed_at`, not `due_date`; `docs/api/README.md` is hand-written and its "generated" marker had also hidden its front matter from `docs-check` (the checker skips documents whose first 400 bytes contain the generated marker — a real gap in the gate); CI builds no image and there is no registry; `MAX_CONCURRENT_HASHES = 4` is a real bulkhead; `sessions.user_agent` is written and never compared.
- **L12** (parent) Because the review covered only the severe ones, a read-only verifier audits the remaining agent-written pages for the same defect class; its findings are applied as a further correction slice.
- **L13** (parent) Lesson for the gate: "citation in range" is not "claim true". A cited `path:line` proves a page points at code, not that the code says what the page says. The review caught ten; `docs-check` caught none.
- **L14** (parent) The read-only audit swept ~300 normative claims and found the corrections held, plus **4 more false numbers** and a systemic citation defect: the front matter T1 prepended moved every line below it, so all **127 citations** into the 13 feature documents pointed at the wrong paragraph (including, per its own warning, every ADR written while the tree had no front matter). Re-pointed by offset in `e27b863`, with six placed by content because the arithmetic landed on `create-user` instead of the setup assumption. Three wrong-file cites too (`backup.sh:22`→`:28`, `restore-check.sh:86`→`:66`/`:115`, two config flags cited to doc-comments instead of the parses at `config.rs:91-92`). Stamps in `ac5ba53`. Validator: 126 citations, 0 out of range.
- **L15** (parent) What the audit found **clean** is worth recording, because it bounds the damage: `data-model.md` (27 tables, every writer, trigger, enum and money rule exact), `nfr.md` (every constant), the substance of `api/README.md`, both security pages, all four operations pages and both runbooks, `glossary.md`, and all three Lifecycle sections — it also confirmed the customer-side credit limit is **real** (`exposure = balance + amount > limit`, `writes.rs:150-198`), which is why the supplier side stands out.
- **L16** (parent) A second outside review of the branch raised ~20 items (moderate). Both factual corrections it made about this record are accepted: the header named the old branch, and the repo held **38** task documents before this one, not 18. Its two other errors are worth naming because the first review round had the same shape: it counted six documents with dead migration citations (`docs/purchase-returns.md` cites only `0001_init_tables.sql`) and it reported the branch-squash `verified` risk as a defect of the pages rather than of the delivery, which is a note for the maintainer, not a page fix. Issue #254 was corrected on GitHub (five, not six) rather than left wrong.
- **L17** (parent) Round 3 of review: ~20 moderate items, **17 confirmed and fixed** in `fca520e` (stamps `7cdc252`). The heavy ones were `docs/adr/0009` naming `unapplied_credit` (an identifier that exists nowhere; the field is `available_credit`), `docs/adr/0006` counting five append-only trigger functions when there are six over twelve tables, the data model's account tables missing their cross-module writers and both erDiagram blocks leaving those ledgers unconnected, and 400/404 attributed to a middleware that converts only 413/504.
- **L18** (parent) Four review sub-claims were **refuted** against the code and left unchanged — recorded because accepting them would have introduced new falsehoods: the allocation cells named functions that do exist; `threat-model.md` has no table inventory for `payment_methods` to be missing from; `docs/sales.md` cites no `0011` migration; and the branch-squash `verified` risk belongs to delivery, not to the pages. Issues #254 (five, not six) and #255 (`close_purchase` has the same asymmetry as `close_sale`) were corrected on GitHub.
- **L19** (parent) One inconsistency is now recorded rather than fixed: `docs/auth.md:115` summarises `manager` as "everything except managing users", omitting that store settings are owner-only too (`src/auth/model.rs:70-72`), which contradicts `docs/adr/0008`. It sits in a frozen body, so it joined the *Known stale statements* list instead of being edited.
- **L20** (parent) The durable gap this whole exchange exposed: `docs-check` validates that a citation exists and is in range, never that the code says what the page says. Three review rounds found ~35 false claims; the checker found none of them. A future `init` should either teach the checker content-level verification or treat every page as needing an independent read against its sources.
