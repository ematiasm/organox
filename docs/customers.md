---
title: Customers
owner: TBD
sources:
  - src/customers/**
  - src/search.rs
  - migrations/0001_init.sql
verified: f53bfa9
status: current
---

# Customers

The registry of the people the business sells to, and the one place the
sale ↔ customer link is documented from the registry's side. The sale's side
(`docs/sales.md`) covers what the link does to a checkout.

## Deactivated, never deleted

There is no route that deletes a customer, and there never will be one without
a fresh decision. The only mutation that takes a customer out of circulation is
`POST /customers/{id}/deactivate` (or `PATCH {"is_active": false}`), which
first checks the customer's account under the ledger-account advisory lock
(`lock_customer`) and answers `409` while `balance != 0` or
`available_credit != 0` (the ledger's unapplied credit) — even if an
already-inactive customer still carries an open position. Once settled, it sets
`is_active = false` and answers `204`, and repeated deactivation calls are
idempotent (`204`). Reactivation exists only as a field:
`PATCH {"is_active": true}`; there is no dedicated activate route.

Why: `sales.customer_id` points at this row, and
credit notes hang off sales. History points at a customer, and a row that
disappears breaks it — the same reasoning that keeps a product with movements
alive. The foreign key is `ON DELETE RESTRICT`: the last line of defense if a
`DELETE` ever appears, and a no-op while none does.

The accepted cost: a customer registered by mistake can only be edited or
deactivated. Deactivating does not free the document — the unique index below
matches inactive rows too — but `PATCH` can correct it, so a mistyped document
is fixed, never worked around with a second row.

## The document is optional, unique, and case-blind

`tax_id` is optional: a walk-in buyer is worth registering even without a
document, so the column is nullable. When present, it is unique on
`upper(tax_id)` through a **partial** index (`WHERE tax_id IS NOT NULL`):

- **Partial** because any number of customers may have no document; only
  two with the same one are impossible.
- **`upper(tax_id)`** because a document has no meaningful case: a
  case-sensitive index would let the same taxpayer in twice by spelling the
  document differently.

An empty string never reaches the database: the service trims it and turns it
into `NULL` before writing, because `""` and `NULL` must not be two ways of
saying "no document" — the partial index treats them differently. The same
normalization applies to `email` and `phone`.

The index name is part of the contract: the repository maps a violation of
`customers_tax_id_unique` to the `409` "the document is already in use", so
renaming it breaks the error, not just the schema.

## The fields, and why the registry stops there

`name`, `tax_id`, `email`, `phone` — the original four, chosen explicitly
("Nombre + documento + email + teléfono"), and the reason they stop there is
that nothing else is read. An address, a birth date or a free-text note is a
form the operator fills for the database's sake; each one is justified the day
a feature reads it, not before. The registry has since gained `credit_limit`
and `payment_term_days`, both read by the sale flow: the credit limit caps
on-account exposure at checkout, and the payment term sets a draft's `due_date`
when the customer is attached (`docs/sales.md`).

A customer still carries no stored balance: `balance` and `available_credit`
returned by `GET /customers` and `GET /customers/{id}` are derived from the
unified ledger through the `ledger_party_balances` view on read, never written
to `customers` (`docs/customer-accounts.md`). The credit limit and payment term
are stored policies, not derived state.

## The account is linked 1:1

`customers.ledger_account_id` is `NOT NULL UNIQUE` and references
`ledger_accounts(id)` `ON DELETE RESTRICT`. Creating a customer creates its
`customer_ar` ledger account in the same transaction
(`src/customers/repository.rs:create_customer`), and the
`customers_ledger_account_kind_check` trigger refuses any other account kind.
The account's `balance` and `available_credit` both come from
`ledger_party_balances`; every account writer takes that ledger account's
advisory lock. The ledger's own rules are in `docs/customer-accounts.md`.

The optional fields are deliberately loose where the cost of being wrong is a
blocked sale:

- **`email`** requires exactly one `@` with text on both sides and nothing
  else. A stricter grammar rejects addresses that are valid, and only the
  mailbox owner can say whether an address is reachable — the server never
  claims it is.
- **`phone`** has no format at all, only a length bound. Phone formats differ
  per country and per habit, and a rejected valid number blocks a sale.

## The credit limit: NULL unlimited, 0 cash only

`credit_limit` is the ceiling the shop is willing to be owed by one customer:
`numeric(14, 2)`, optional, never negative, at most two decimals and never
above `999999999999.99` — the column's own magnitude, refused at the boundary so
an out-of-range limit answers a sentence instead of a database error. `NULL` —
the
column default, and what every customer created before the field exists has —
means **no limit**: the customer can owe any amount. `0` means **cash only**:
the customer may still buy, but nothing on account. `0` is a limit, not the
absence of one, which is exactly why `NULL` had to be the unlimited sentinel.

It is enforced at checkout, not on the customer row:
`POST /sales/{id}/complete` rejects a completion whose on-account part would
push the customer's balance past the limit — the balance already carried plus
the new amount — with `409` naming the credit that remains (`docs/sales.md`).
Because the check counts the balance, the limit is a ceiling on **total
exposure**, never on the single sale, and a customer who holds money in their
favour can buy on account against it: spending money already in the shop's
hands is not credit.

Lowering a limit below the balance a customer already has is allowed and
blocks only new credit: the existing debt is untouched — it is collected or
cancelled like any other — and the next on-account sale is refused until it
fits.

Unlike the text fields, the limit is **clearable through `PATCH`**: an omitted
`credit_limit` leaves it untouched, an explicit `null` returns the customer to
unlimited. A limit was the field a real case asked to clear — an operator who
raised a limit for a good month must be able to undo it without re-creating the
row; `payment_term_days` follows the same tri-state rule.

## Payment terms: an optional default due date

`payment_term_days` is an optional default net term in days: `NULL` means no
default, `0` same day, and `1..=3650` adds that many days (validation rejects
anything outside `0..=3650`, and the column carries the same `CHECK`).
Attaching a customer to a draft via `PUT /sales/{id}/customer` sets the draft's
`due_date = business_today + payment_term_days`, or clears it when the term is
`NULL` (`docs/sales.md`). Changing the registry term later never rewrites an
existing sale; the term is copied into the draft when the customer is attached.

## `include_inactive`, not an `active` filter

The list shows only active customers unless the caller sends
`include_inactive=true`. An `active=true/false` filter was the alternative, and
it loses twice: the default case is "active only", so an `active` filter forces
every caller to state the default explicitly, and an `active=false` listing is
a shape nobody has asked for. `include_inactive` is also the flag the products
list already uses, so the screens learn one word. Deactivation hides a
customer from the default listing, never from `GET /customers/{id}`, which
returns it either way — detail and history keep working.

## `PATCH` replaces; the text fields cannot be cleared

`PATCH /customers/{id}` updates only the fields it receives: the `UPDATE` is
`COALESCE($n, column)`, so an absent text field — which deserializes to SQL
`NULL` — means "leave it as it is". The consequence is that `tax_id`, `email`
and `phone` can be **replaced but not removed**: there is no body that clears
them, and an empty string is normalized to "nothing was sent", so it is
ignored too. A client must therefore send only the fields it wants to change
and never offer a "clear this field" affordance for them; the screen doesn't.
The alternative — reading `null` as "clear" — makes every partial update from
a form erase the fields the form did not send.

`credit_limit` and `payment_term_days` are the deliberate tri-state exceptions:
each `UPDATE` carries a separate clear flag, so an explicit `null` clears it
(unlimited for the limit, no default for the term) while every other field keeps
the `COALESCE` rule above. The distinction lives in serde — an omitted field
and an explicit `null` arrive as different values — and is pinned by
`a_credit_limit_is_optional_and_can_be_cleared` and
`payment_term_days_create_patch_tri_state_and_validation_via_http`.

## The sale link: optional, and only while it is a draft

`PUT /sales/{id}/customer` attaches or clears the customer, with the body
`{"customer_id": "<uuid>"}` or `{"customer_id": null}`. The field must be
**present**: an omitted `customer_id` is a `422`, because a truncated payload
would otherwise detach the customer silently and the cashier would only see
it on the ticket. Clearing is the explicit `null`.

The link is optional because a walk-in buyer is still a sale: a `NOT NULL`
column would break every anonymous row already charged and push every counter
to invent a fake "consumidor final" customer. And it is **draft-only**: a
completed sale is a fact that takes no new customer (`409`), and a discarded
draft is physically deleted (`404`). The draft guard lives in the `WHERE status = 'draft'` clause of a single
`UPDATE`, not in a read-then-write pair: a sale completed between the two
statements could otherwise land a customer on a closed sale with no snapshot.
The customer must exist (`404`) and be active (`409`) — those checks call the
customers module's own `get_customer`, not a copy of the rule in sales SQL, so
the two cannot drift.

Unlike the item mutations, this route answers `204`, not the recalculated
sale: attaching a customer changes nothing the ticket recalculates.

## The name and tax ID are snapshotted at completion

While the sale is a draft, `SaleResponse.customer_name` and
`SaleResponse.customer_tax_id` are the **live** registry values: the name comes
from a `LEFT JOIN` with `COALESCE(sales.customer_name, customers.name)`, and the
tax ID from `CASE WHEN sales.status = 'draft' THEN customers.tax_id ELSE
sales.customer_tax_id END`, so renaming the customer or editing its document
shows on the open draft. At checkout, the **same `UPDATE`** that flips
`status = 'completed'` and freezes `total` also freezes the name onto
`sales.customer_name` and the tax ID onto `sales.customer_tax_id`. After that
the snapshot wins: renaming the customer or editing its tax ID never rewrites
what a charged sale says. The `CASE` (never `COALESCE`) preserves a `NULL` tax
ID: an anonymous sale, or a customer without a `tax_id` at completion, stays
`null` even if a tax ID is added to the registry later.

The reason is the one that rules the whole sale slice: a completed sale is a
fact, and `sale_items.unit_price` already freezes the price the same way. The
rejected alternative — always joining the live name — is exactly the history
rewrite this feature exists to prevent. The database pins the pairs with
`sales_customer_name_needs_its_customer`, `sales_customer_tax_id_needs_its_customer`
(a snapshot cannot exist without the customer it froze), and
`sales_customer_tax_id_not_blank`.

## A customer deactivated mid-draft does not block a cash checkout

Attaching requires an active customer; completing a cash sale (`on_account = 0`)
does not re-check. If the customer is deactivated after the attach, a cash sale
still charges and still takes the snapshot: the goods already left, and
refusing the checkout would deadlock the counter on a back-office event neither
the cashier nor the buyer caused. An **on-account** checkout (`on_account > 0`)
is different: it takes the customer's ledger-account advisory lock and runs
`authorize_credit`, which refuses an inactive customer or an amount above the
remaining credit (`409`) so new debt is never extended to a deactivated account
(`docs/sales.md`, `docs/customer-accounts.md`). Deactivation takes the same
ledger-account advisory lock first, so the two operations cannot deadlock or
race past each other.

## Collecting money against the account

`POST /api/v1/customers/{id}/receipts` is the collection endpoint: money the
customer hands over against what their account owes. The body is

```json
{
  "idempotency_key": "till-close-1",
  "payment_method_id": "…",
  "amount": "150.00",
  "allocations": [ { "sale_id": "…", "amount": "60.00" } ],
  "note": "first collection"
}
```

All fields except the three money/document ones are optional: `idempotency_key`
and `note` may be omitted, and `allocations` may be an empty list — collecting
money without deciding yet which sale it pays is a normal state, not an error.

One transaction, in one order: the customer's ledger-account advisory lock
first, then the replay lookup, the payment method, one `account_payment` wallet
movement (`docs/payments.md`) carrying the customer, and the ledger's `receipt`
entry linked to that movement. The operator's allocations are applied first, any
remainder is then allocated automatically oldest-first across the customer's
open sales, and every rule the ledger enforces per sale — a completed sale
of this customer, nothing more than it still owes, together no more than
was collected — rejects the whole request before anything is written.

What it does to the numbers:

- the **balance** drops by the full amount collected, the moment the money
  arrives — allocating is saying which sale it pays, not moving the money;
- each allocation lowers that sale's **outstanding**;
- whatever remains after the explicit allocations and the oldest-first pass
  stays as **unapplied credit**: money the shop holds for the customer, and
  never a second entry or a second table. The next sale that goes on account
  spends it automatically at completion —
  oldest receipt first, up to the part charged — so a customer holding money
  is never asked for cash again for the same goods.

The answer is `201` with the receipt id, the movement id, the balance, the
usable credit and each allocated sale's outstanding amount. A repeated
`idempotency_key` matches by key alone and answers `200` with the first receipt
(paired with the account's **current** balance, usable credit and sale
outstandings at replay time) and writes nothing — money that was already
collected cannot be collected twice. A key reused with a different request
payload answers `409` (`IdempotencyConflict`) instead of a replay.
The key is trimmed before validation and storage: blank keys (`""` or
whitespace-only) and keys exceeding 100 trimmed characters are rejected with
`422`, matching `credit_notes` and `purchase_returns` (and enforced by a
database `CHECK` constraint). Unknown or
inactive method, a bad amount or an allocation the ledger refuses answer `422`
with a sentence the operator can act on; an unknown customer or sale answers
`404`; an account busy under another writer's lock answers `409`.

The full debt ledger, invariants, read endpoints (`GET /customers/{id}/account`,
`GET /customers/{id}/receipts`) and receivables aging
(`GET /accounts/receivables`) are documented in `docs/customer-accounts.md`.

## Credit refunds and deactivation

- **`POST /api/v1/customers/{id}/credit-refunds`** hands collected credit back
  to the customer: one `account_payment_refund` wallet movement (`docs/payments.md`)
  carrying the customer and method, plus one `credit_refund` ledger entry
  (`+amount`), in the same transaction under the customer's ledger-account
  advisory lock.
  Refused with `422` unless `amount <= unapplied_credit` and
  `balance + amount <= 0` — money is only handed back against money actually
  held in the customer's favour. Requires a non-blank `note`; accepts an
  optional `idempotency_key` (`201` fresh, `200` replay, `409` if the key
  belongs to another entry kind).
- **`POST /api/v1/customers/{id}/deactivate`** (and `PATCH /api/v1/customers/{id}`
  with `is_active: false`) takes the customer account's ledger-account advisory
  lock first and answers `409` naming the balance while `balance != 0` or
  `available_credit != 0`. The operator settles or refunds first.

## API

All routes require a session (`401` without a cookie). There is no additional
role gate: registering and editing customers is operational work, the same
rule the catalog follows. Errors are `application/problem+json` (RFC 7807)
with the `detail` a client can show as-is.

| Method | Route | Result |
|---|---|---|
| POST | `/api/v1/customers` | `201` with `{id}` (optional `credit_limit`, `payment_term_days`); `409` document already in use; `422` invalid input |
| GET | `/api/v1/customers?search=&include_inactive=&limit=&offset=` | `200` `{items, limit, offset, total}` |
| GET | `/api/v1/customers/{id}` | `200` `CustomerResponse`; `404` unknown id |
| PATCH | `/api/v1/customers/{id}` | `204`; `404` unknown id; `409` document taken, busy account, or deactivating with an open position; `422` invalid input |
| POST | `/api/v1/customers/{id}/deactivate` | `204`, idempotent; `404` unknown id; `409` open balance or unapplied credit, or busy account |
| POST | `/api/v1/customers/{id}/receipts` | `201` fresh, `200` replay of the same idempotency key; `404` unknown customer or sale; `409` busy account; `422` invalid method, amount or allocation |
| POST | `/api/v1/customers/{id}/credit-refunds` | `201` fresh, `200` replay of the same idempotency key; `404` unknown customer; `409` busy account or key collision; `422` invalid method, note, amount or insufficient credit |
| PUT | `/api/v1/sales/{id}/customer` | `204`; `404` unknown sale or customer; `409` closed sale or deactivated customer; `422` `customer_id` omitted |

`PUT /sales/{id}/customer` is served by the sales module; it is documented
here because which customer may be attached is the registry's rule.

The list is ordered by name, not recency: a registry is looked up, not
followed, and a newest-first page would jump every time a customer is added.
`limit` defaults to 50 and is clamped to 1–200; a `limit` of 10 million is a
per-query DoS. `total` is `COUNT(*) OVER ()` computed in the same query as the
page, and when the requested page is past the end the empty result carries no
window value, so the service re-counts: a stale link reports the real registry
size instead of claiming it is empty. `search` is trimmed and matches the name
or the document, case- and accent-insensitively, in one box — the operator types
either and must not have to say which. Whitespace separates the box into words;
every word must match somewhere in the name or document, in any order (`chango
azucar` finds `Azúcar Chango`). `%`, `_` and `\` are escaped before the pattern
reaches SQL, so a document or a name that contains one is searchable as text
rather than as a wildcard. The shared helper also trims the term, drops control
characters (a `%00` cannot be bound as text), collapses whitespace runs and cuts
it at 100 characters, so an over-long box is a shorter pattern rather than an
error; a blank box means no filter: `src/search.rs` holds
that normalization and every list search in
the tree use it, which is the only way the two cannot drift.

`CustomerResponse` fields: `id`, `name`, `tax_id`, `email`, `phone`,
`is_active`, `credit_limit` (`null` = unlimited, `"0.00"` = cash only, money
as a string), `payment_term_days` (`null` = no default, `0` = same day,
`1..=3650` = +N days), `balance` (derived signed balance from
`ledger_party_balances`; positive = owes, negative = credit),
`available_credit` (derived unapplied credit `U`), `created_at`, `updated_at`.

## Validation rules

| Field | Rule | Where |
|---|---|---|
| `name` | required, trimmed, 1–200 chars | service + `customers_name_not_blank` |
| `tax_id` | optional, trimmed, ≤ 32 chars, unique without case when present; empty → `NULL` | service + partial index `customers_tax_id_unique` |
| `email` | optional, trimmed, ≤ 254 chars, one `@` with text on both sides | service |
| `phone` | optional, trimmed, ≤ 40 chars, any format | service |
| `email`, `phone`, `tax_id` blank | stored as `NULL`, never `""` | service + `CHECK`s (`*_not_blank`) |
| `credit_limit` | optional, `>= 0`, at most two decimals; `NULL` = unlimited, `0` = cash only; clearable through `PATCH` with an explicit `null` | service + `customers_credit_limit_not_negative` |
| `payment_term_days` | optional, `0..=3650`; `NULL` = no default, `0` = same day; clearable through `PATCH` with an explicit `null` | service + `customers_payment_term_days_check` |

Validation exists to hand the operator a sentence they can act on; the rules
that cannot be broken without corrupting data (blank name, blank document,
duplicate document) are enforced by the database as well.

## What is missing

- **Mandatory customer**: the link is optional by decision; there is no mode
  that refuses an anonymous sale.
- **Per-customer cash-sale history**: debt, collections, credit notes against
  debt and open sales live on `GET /customers/{id}/account`
  (`docs/customer-accounts.md`), but there is still no per-customer listing of
  cash-only sales and cash-only returns that never touched the account ledger.
- **Merge / deduplicate**: the same person registered twice under two
  spellings cannot be merged; the unique document is the only deduplicator,
  and only when present.
- **Hard delete**: no route, by decision. A customer created by mistake is
  deactivated, and its document stays taken until the row is edited.
