# Purchase Cost Updates & Supplier Cost History

Feature branch: `feat/purchase-cost-updates`
Status: complete

## Specs

- **S1**: Add table `product_supplier_costs` with `PRIMARY KEY (product_id, supplier_id)` and index `(supplier_id, product_id)`, storing `current_cost numeric(12,2) NOT NULL CHECK (current_cost > 0)`, `previous_cost numeric(12,2) NULL CHECK (previous_cost IS NULL OR previous_cost > 0)`, `current_cost_updated_at timestamptz NOT NULL`, `last_purchase_id uuid NOT NULL REFERENCES purchases(id) ON DELETE RESTRICT`, and `updated_at timestamptz NOT NULL DEFAULT now()`. Include a migration backfill from existing `completed` purchases with `unit_cost > 0` ordered by `completed_at ASC, purchase_id ASC`.
- **S2**: Update `product_supplier_costs` atomically inside `complete_purchase` for lines with `unit_cost > 0` (only from completed purchases; no manual supplier-cost write endpoints). Ignore `unit_cost = 0`. For a new `(product_id, supplier_id)`, insert `current_cost = unit_cost`, `previous_cost = NULL`. When `unit_cost != current_cost`, shift `previous_cost = current_cost`, set `current_cost = unit_cost` and `current_cost_updated_at = completed_at`. When `unit_cost == current_cost`, preserve `previous_cost` and `current_cost_updated_at` and refresh `last_purchase_id`.
- **S3**: Expose read-only supplier/product cost history endpoints: `GET /products/{id}/supplier-costs` (per-supplier `previous_cost`, `current_cost`, `change_percent`, `current_cost_updated_at`, `last_purchase_id`, supplier name/status) and `GET /suppliers/{id}/product-costs` (per-product `previous_cost`, `current_cost`, `change_percent`, `current_cost_updated_at`, `last_purchase_id`, product name/sku/status).
- **S4**: `POST /purchases/{id}/complete` detects every completed purchase line with `unit_cost > 0` whose `unit_cost` differs from `products.cost` (`IS DISTINCT FROM`) and returns `cost_changes[]` without blocking purchase completion. Each item contains `product_id`, `product_name`, `sku`, `current_cost`, `new_cost`, `change_percent`, `direction` (`initial` | `increase` | `decrease`), `current_price`, `suggested_price` (computed with `resolve_cost_and_price` preserving exact margin ratio; untouched on initial/zero cost), `supplier_previous_cost`, and optional `group_sync` (`group_id`, `group_name`, `sibling_count`) when the product belongs to a `share_cost` group.
- **S5**: Add `POST /products/bulk-pricing` to apply operator-approved pricing updates (`items: [{ product_id, cost, price?, confirm_group_sync }]`) in a single atomic transaction, reusing `resolve_cost_and_price` and `share_cost` group propagation. Reject `422` when two items in the same request target the same `share_cost` group with conflicting costs, and `409` when a `share_cost` group update does not pass `confirm_group_sync: true`. Reject duplicate `product_id` entries (`422`) and empty item lists (`422`).
- **S6**: In the purchase draft UI, display a subtle inline cost-change indicator per line when `unit_cost > 0` differs from the product's catalog cost without interrupting entry. After completing a purchase with `cost_changes`, open a batch pricing review drawer (also re-openable from the completed banner): increases and initial costs are pre-checked, decreases are unchecked; each row shows catalog old→new cost (`%`), supplier previous cost, editable sale price prefilled with `suggested_price`, option to update cost only without moving sale price, and `share_cost` sibling count notice; include quick rounding-up buttons (`$10`, `$50`, `$100`, `$500`) plus "Reset suggested", and "Apply selected" / "Skip" actions.
- **S7**: Show read-only "Supplier costs" table in the product drawer (`Supplier | Previous | Current | % | Date`) and read-only "Product costs" table in the supplier drawer (`Product | Previous | Current | % | Date`). Localize all UI copy in `en.ts` and `es.ts`, regenerate `openapi.json` and `schema.d.ts`, and update `docs/data-model.md`, `docs/catalog.md`, `docs/purchases.md`, and `docs/suppliers.md`.

## Tasks

- [x] **T1** (`S1, S2, S3`) — Migration `0021_add_product_supplier_costs` with backfill, upsert in `complete_purchase`, read endpoints (`GET /products/{id}/supplier-costs`, `GET /suppliers/{id}/product-costs`), SQLx cache, and backend tests | route: inline | commit: `829ba74`
- [x] **T2** (`S4, S5`) — `cost_changes[]` detection in `POST /purchases/{id}/complete`, `POST /products/bulk-pricing` with `share_cost` propagation and conflict guard, OpenAPI + TS schema regeneration, and backend tests | route: inline | commit: `68d1887`
- [x] **T3** (`S6, S7`) — Purchase draft inline cost-change indicator, post-purchase batch pricing drawer with quick rounding, product & supplier drawer cost tables, i18n (`en.ts`/`es.ts`), frontend tests, and docs | route: inline | commit: `df7c083`

## Log

- **L1** (user): "necesito una utilidad que me ahorre mucho tiempo de actualizacion de precios. Necesito que al cargar una compra revise automaticamente si el precio costo de un producto cambio y en caso de que si, ofrecer el cambio. Además quiero que se guarde el precio costo de cada proveedor, el anterior y actual de cada producto. Un producto puede tener varios proveedores. Como lo resolverías? Estamos en etapa de planificacion, asi que no implementes nada todavía"
- **L2** (user): "cuando difiere del costo general del producto, que es el que se usa para calcular el costo de venta"
- **L3** (user answers):
  1. "¿Cómo querés que se carguen los costos por proveedor (anterior y actual)?" → "Solo desde compras completadas (Recomendado)"
  2. "¿Cómo tratamos las bajas de costo y las líneas compradas a $0?" → "Mostrar bajas destildadas, ignorar $0 (Recomendado)"
  3. "En el panel de actualización en lote, ¿necesitás atajos de redondeo para el precio de venta?" → "Agregar botón de redondeo rápido"
- **L4** (user): "perfecto :) implementá"
