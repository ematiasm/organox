# Product cost and markup pricing

Add a manual cost to every product (and service) and make the sale price and the
markup percent two views of the same `cost + %` relationship, so editing any one
of the three keeps the other two honest.

Branch: `feat/product-cost-markup`

## Specs

S1. `products` carries a manual cost, editable by the operator, for products
    and services alike. Request: "quiero agregarle el precio costo de los
    productos". Choice: "Productos y servicios".

S2. The markup percent lives on each product, not in a global setting.
    Choice: "Por producto (cada uno su %)", preview
    "Harina 000: costo 100,00 + 35% = 135,00".

S3. Editing the cost recalculates the sale price. Verbatim:
    "El precio costo actua como verdad, solo se cambia a mano. Tambien al
    cambiar el precio de costo se actualice el precio de venta. Es decir; si se
    cambia el precio costo -> se actualiza el precio de venta."

S4. Editing the sale price updates the markup percent. Verbatim:
    "si se cambia el precio de venta -> se actualiza el %."

S5. Editing the markup percent recalculates the sale price. Verbatim:
    "si se cambia el %-> se actualiza el precio de venta."

S6. The cost is never taken from a purchase automatically; the UI shows a
    warning when the manual cost differs from the last purchase unit cost.
    Choice: "Manual, con alerta", "si difiere del último unit_cost comprado."

S7. Existing behaviour survives: `price` stays a nullable string in JSON, keeps
    its non-negative/precision/ceiling validation, a sale still freezes the
    price it charged, and a PATCH that names no price field still changes only
    the fields it names.

S8. The drawer keeps all three fields in view while typing: changing the cost
    rewrites the sale price, changing the sale price rewrites the markup, and
    changing the markup rewrites the sale price. Verbatim request: "podemos hacer
    que a medida que cambie el precio costo actualice automaticamente en el
    front el precio de venta? Como la leyenda que aparece abajo. Lo mismo para
    el %. Como para tener una vision en vivo de los precios. Solo hacer el
    cambio en el backend al guardar el producto".

## Tasks

| ID | Specs | Route | Commit |
|---|---|---|---|
| T1 | S1, S2, S3, S4, S5 | inline: migration + domain rule + PATCH contract | `57b462b` |
| T2 | S1, S2, S6 | inline: HTTP contract, OpenAPI, .sqlx, docs | `57b462b` |
| T3 | S2, S3, S4, S5, S6 | delegated to `gentle-ai-worker` | `b27cd1f` |
| T4 | S8 | inline: live-linked fields in the drawer | `b0c6dcd` |
| T5 | review | correction of the three CRITICAL findings | `dcfe333` |

T1 and T2 share one commit: the `.sqlx` cache, `openapi.json` and
`schema.d.ts` are content-addressed artifacts of the queries and DTOs, and CI
fails on a stale one, so a commit that changes the contract without them does
not build.

## Evidence

- `make migrate`: `39/migrate product cost` applied.
- `make prepare`: green; the cache changed exactly four queries (create,
  update, list, find) and nothing else.
- `make test`: whole suite green, including 8 new catalog tests and 19 new unit
  tests for the rule and its validation.
- `make lint` (`clippy -D warnings`) and `make fmt`: clean.
- `cd frontend && npm run check`: 0 errors, 0 warnings.
- `openapi.json`: `cost`, `markup_percent` and `last_purchase_unit_cost` are
  `string|null` in the three product schemas.
- T4: `frontend/src/lib/money.ts` compiled with esbuild and exercised with 12
  assertions (parse/format both directions, `3 + 33.33% -> 4.00`, `10/3 ->
  233.33%`, round-trip back to `10.00`, selling below cost), all green;
  `svelte-check` 0 errors, 0 warnings. The wiring itself has no automated test:
  the frontend has no component test runner, and the Playwright e2e needs a live
  server plus credentials, so the drawer is verified by hand.

## Log

L1. "quiero agregarle el precio costo de los productos y que el precio de
    venta sea el calculo de el precio costo + un porcentaje %"

L2. "cual de las tres opciones me permite poder cambiar el precio de venta y
    que se actualice solo el porcentaje? El precio costo actua como verdad,
    solo se cambia a mano. Tambien al cambiar el precio de costo se actualice
    el precio de venta. Es decir; si se cambia el precio costo -> se actualiza
    el precio de venta. si se cambia el precio de venta -> se actualiza el %.
    si se cambia el %-> se actualiza el precio de venta."

L3. Q1 "Por producto (cada uno su %)". Q3 "Manual, con alerta" — "si difiere
    del último unit_cost comprado". Q4 "Productos y servicios".

L4. "podemos hacer que a medida que cambie el precio costo actualice
    automaticamente en el front el precio de venta? Como la leyenda que aparece
    abajo. Lo mismo para el %. Como para tener una vision en vivo de los
    precios. Solo hacer el cambio en el backend al guardar el producto"

D1. Decision: store `cost` and `price`; derive the percent from them on read.
    Storing a third number would let the three drift apart, and the existing
    PATCH cannot clear a nullable numeric, so a stored percent could never be
    reset honestly. Cost and price are the two values a human edits; the
    percent is their ratio.

D2. Decision: recalculating on a cost edit preserves the exact previous ratio
    (`price_new = round(cost_new * price_old / cost_old)`) instead of reusing a
    rounded percent, so a cost change never silently moves the margin by a
    cent because of two roundings.

D3. Decision: one PATCH names at most one of `cost`, `price`,
    `markup_percent`; naming two is 422. A percent without a positive stored
    cost is 422, because a percentage of nothing is not a price.

D4. Note: `purchase_items_product_id_idx` already exists, so the last-purchase
    cost subquery for the S6 warning is indexed.

D5. Decision: T1 and T2 are one commit, not two. The `.sqlx` cache and the
    generated spec are content-addressed artifacts of the queries and DTOs, and
    CI fails when they are stale, so the schema change, the rule and the
    contract have to land together. This slice is larger than 400 authored
    lines once the generated files are counted; the boundary is "one buildable
    backend behaviour", and the delivery shape is decided when publishing.

D6. Evidence from the test suite: `purchase_items` of a closed purchase is
    immutable by trigger, so the S6 test creates the line while the purchase is
    a draft and completes it afterwards. Inserting the line into an already
    completed purchase is rejected by the schema, which is the invariant
    working as intended.

D7. Interpretation of L4: the fields update live in the browser, and the only
    authoritative write still happens in the backend on save. No new endpoint
    and no API change; the drawer sends `cost` plus the one side of the price
    that matches what is on screen, so the saved row is the price the operator
    saw. The cents math moves to `money.ts` (integer cents and hundredths of a
    percent, half away from zero) so the preview is the same calculation the
    server runs, not an `f64` approximation.

D8. Native review of the branch (lineage `review-ff434a0c2b09533a`, medium,
    lenses risk + reliability) found three CRITICAL findings in `b0c6dcd` and
    they were real: the drawer resent the two-decimal markup on saves that never
    edited a price, so the server recomputed the price from a rounded percent
    and could move it by cents (a 700/1000 row stored 1000.02 on a rename; a
    legacy 1000.00 row stored 999.99 when its first cost was typed; any untouched
    save repriced a costed row). Corrected in `dcfe333`: the request names a
    pricing field only when its input fired, and a cost-only edit previews the
    exact ratio the server keeps. The targeted validator approved the correction.

D9. Advisory findings from the approved review, all non-blocking and left as
    later work: (a) the candidate carries the unrelated 192-line
    `skills/system/run-workflow/SKILL.md` that local `main` has and `origin/main`
    does not; (b) a PATCH that names only `cost` also writes the derived price
    from a pair read outside a transaction, so a concurrent explicit price PATCH
    can be overwritten (lost-update window the baseline did not have); (c) the
    `last_purchase_unit_cost` recency ordering has one completed purchase in its
    test, so the `completed_at` and `id` tie-break are unproven.
