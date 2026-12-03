# Accounts clean credit/debt invariant (Issue #162)

Objective: Implement GitHub Issue #162 — remove manual account adjustments and enforce FIFO allocation fallback on receipts, payments, and `purchase_return_credit`, unifying `available_credit`.
Branch: `feat/accounts-clean-invariant` · Delivery strategy: `ask-on-risk` · Test runner: `make check` (`cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `fe-check`) + `make fe-build`

## Specs

S1. Remove manual account adjustments (`adjustment_in`, `adjustment_out`) from `customer_accounts` and `supplier_accounts`:
- Migration `0040_remove_account_adjustments.sql` removes `adjustment_in` and `adjustment_out` from `customer_account_entry_kind` and `supplier_account_entry_kind` and drops the adjustment note constraints, updating `sign_matches_kind`. Stock adjustments and wallet adjustments remain untouched.
- Remove `GET/POST /api/v1/customers/{id}/adjustments` and `GET/POST /api/v1/suppliers/{id}/adjustments`, along with their services, repositories, DTOs, and OpenAPI entries.
- Remove `adjustments` and `total_adjustments` fields from account position and receivables/payables responses.
- Remove *Manual adjustment* buttons and forms from the customer and supplier account UI panels and `client.ts`.

S2. Automatic FIFO allocation fallback on collections and payments:
- `POST /api/v1/customers/{id}/receipts` and `POST /api/v1/suppliers/{id}/payments` accept optional `allocations` (`#[serde(default)]` defaulting to `[]`).
- Explicit `allocations` are validated and applied first; any remaining payment amount is automatically allocated oldest-first (`completed_at ASC, id ASC`) against open sales/purchases inside the same locked transaction (including remaining open debt on explicitly partially-allocated documents, merged without duplicate allocation rows).
- Only the surplus remaining after settling all open documents becomes `available_credit`.
- `ReceiptResponse.allocations` / `SupplierPaymentResponse.allocations` include all allocated documents (explicit and auto-allocated) with their resulting outstandings.

S3. Frontend auto-prefill oldest-first allocations:
- In *Collect payment* and *Record payment* forms, typing an amount automatically prefills allocations oldest-first by default while keeping per-document inputs editable.
- Clearing or manually editing allocations marks manual mode (`manualAllocations = true`); clicking *Oldest first* returns to automatic FIFO prefill.
- Footer preview accurately displays manual allocated amount, any remaining auto oldest-first amount (when below total open debt), and projected `available_credit` (only when total exceeds open debt).

S4. Automatic FIFO allocation on `purchase_return_credit`:
- When `record_purchase_return_credit` inserts a `purchase_return_credit` entry under `lock_supplier`, it automatically allocates against open supplier purchases oldest-first (`completed_at ASC, id ASC`) inside the same transaction before leaving any surplus as `available_credit`.

S5. Enforce and unify the clean credit/debt invariant:
- `AccountPosition::is_consistent()` enforces `balance == outstanding_total - available_credit`, `available_credit >= 0`, and `(outstanding_total == 0 || available_credit == 0)` at all times.
- Standardize credit naming across Rust models, HTTP/OpenAPI DTOs, frontend, and docs to `available_credit` and `total_available_credit`.

S6. Tests, generated schemas, and docs:
- Update unit, integration, DB invariant, OpenAPI, and E2E tests (including RED→GREEN tests for FIFO fallback, partial explicit + FIFO remainder, `purchase_return_credit` FIFO, and DB rejection of `adjustment_in`/`adjustment_out`).
- Regenerate `.sqlx/` (`make prepare`) and TS schema (`make fe-schema`), and update `docs/customer-accounts.md`, `docs/supplier-accounts.md`, and `docs/purchase-returns.md` as needed.

## Tasks

| ID | Task | Specs | Route | Status | Commit |
|---|---|---|---|---|---|
| T1 | Migration `0040_remove_account_adjustments.sql` removing manual adjustment enum variants and constraints | S1 | inline | done | `0c48e4c` |
| T2 | Remove manual adjustments and unify `available_credit` across `customer_accounts`, `supplier_accounts`, callers, OpenAPI, and tests | S1, S5, S6 | inline | done | `0c48e4c` |
| T3 | FIFO allocation fallback on receipts, payments, and `purchase_return_credit` + `AccountPosition::is_consistent()` + RED/GREEN tests + `.sqlx/` + `fe-schema` | S2, S4, S5, S6 | inline | done | `dc3c2dd` |
| T4 | Frontend auto-FIFO prefill, manual adjustment removal, E2E (`account-actions.cjs`), and docs update | S1, S3, S5, S6 | inline | done | `2b25f8a` |
| T5 | Full `make check`, `make fe-build`, `SQLX_OFFLINE=true cargo check --all-targets`, and independent read-only verification | S1–S6 | inline + verify | done | verified (`S1`–`S6` PASS) |

## Log

L1. Original user request (verbatim):

> "enconre un bug en collect payments; al no seleccionar ninguna venta a la que aplique queda como credito a favor y no deberia ser así, el crédito a favor solo tendria que existir cuando se termina de saldar todas las deudas. Por diseño seria mejor dar la opcion de elegir a que venta/compra aplica el pago, pero sino que se aplique a las mas antiguas. O seria mejor agregar una pestaña en settings que permita configurar segun politicas del negocio?"

L2. User decision on removing manual adjustments (verbatim):

> "antes evaluemos lo de adjustment manuales, es posible sacarlo directamente? ya que rompe toda la contabilidad"

L3. User confirmation and pre-production reset constraint (verbatim):

> "si confirmo todo y no hay datos para preservar porque todavia no salio a produccion, solo desarrollo. Ahora hago un down -v para partir de cero. Antes de arrancar con la ejecucion del plan y ya que estamos viendo lo de las cuentas, quiero que hagas un review de la arquitectura de cuentas y saldos, pasame tu devolucion con arreglos, cambios y mejoras. Todavia estamos en desarrollo asi que no te limites a tener que cambiar toda la arquitectura."

L4. User authorization to create issues and execute #162 (verbatim):

> "crea los 4 issues por ahora."
> "arranca con el 162"

L5. Unrelated working-tree files on `main` preserved untouched: `frontend/src/lib/components/ui/sheet/sheet-content.svelte`, `frontend/src/lib/components/ui/sheet/sheet-overlay.svelte`, and existing `reverse()` hunks in `customer-account-panel.svelte` and `supplier-account-panel.svelte`. Forecast: >400 authored changed lines across backend, tests, frontend, and docs; delivery strategy `ask-on-risk`.
