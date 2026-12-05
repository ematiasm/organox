# Searcher follow-ups: the six tickets the review opened

The review of the shared searchers opened six non-blocking findings as issues. This
feature closes them, one work unit at a time, and keeps each unit's tests with it.

## Specs

S1. "sigamos con los tickets en issues que abrimos" — close #215, #216, #217, #218,
#219 and #220.

S2. #218, decided by the human: the trigger states the state, the panel states the
action. An empty purchase draft shows "No supplier" and an empty point of sale shows
"No customer"; the panel's clearing option reads "Remove supplier" / "Remove
customer".

S3. #219, decided by the human: one line of hint. With no term and nothing picked,
the purchase product field says what it does — search by name or SKU — and does not
request the catalogue's first page.

S4. #220, decided by the human: fix it at the endpoint. `GET /products/search`
accepts the catalogue's own filters (`kind`, `include_inactive`), the purchase field
asks for active physical products only, and `openapi.json` plus `schema.d.ts` are
regenerated.

S5. #215 and #216 are already recorded: `productPickerRows` is production-dead and
the debounce plus sequence guard exist twice. One of the two must stop being true,
and the shared module header must match what the code does.

S6. #217: a purchase draft whose supplier was deactivated after being attached marks
it as inactive where the supplier is shown, the way the replaced select did.

S7. Scope. In: the picker modules, their components, the purchases and point-of-sale
routes, both i18n catalogs, the three probes, the catalogue search endpoint and its
generated artifacts. Out: any other catalogue query, the purchases charge flow, and
the manual-probe gap already recorded in `shared-searchers.md` L5/L7.

## Tasks

T1 | S1, S5 | #215 + #216 in one unit: the product picker renders through the shared
row mapper (or the mapper goes), and the party panel uses the shared searcher instead
of its own debounce and sequence guard.
T2 | S1, S2 | #218: the trigger states the state, the panel states the action, in both
catalogs and both probes.
T3 | S1, S3 | #219: one hint line in the purchase product field.
T4 | S1, S4 | #220: `kind` and `include_inactive` on `GET /products/search`, the
purchase field asking for active physical products, generated artifacts refreshed.
T5 | S1, S6 | #217: the inactive supplier marker on the purchase draft.
T6 | S7 | Checks: Rust tests, `make check`, the three probes against a running app.
T7 | S7 | Delivery: chained PRs, one per intent cluster, each closing its issues.

## Log

L1. "sigamos con los tickets en issues que abrimos"

L2. Decision (#218): "Estado en el trigger, acción en el panel" — trigger "Sin
cliente"/"Sin proveedor", panel "Elegir un cliente" + limpiar con un verbo propio.

L3. Decision (#219): "Sólo un hint de una línea".

L4. Decision (#220): "Extender el endpoint (backend + schema)".
