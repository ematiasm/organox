-- Reverse of product units and the quantity rules: drop every trigger and
-- function this migration added, then the `products.unit_id` column (and
-- its foreign key), then the `product_units` table itself.
--
-- This is a destructive rollback, not a repair tool: it drops the unit
-- assigned to every product and every unit the operator created. Once the shop
-- has recorded fractional quantities under a measured unit, applying 0016
-- again aborts on its own preflight and the assignments are gone, so a
-- down/up cycle after go-live is not a remediation path. It is only safe
-- before the first product carries a measured unit.

DROP TRIGGER IF EXISTS product_units_keep_their_identity ON public.product_units;
DROP FUNCTION IF EXISTS public.product_units_keep_their_identity();

DROP TRIGGER IF EXISTS products_keep_their_quantity_history_valid ON public.products;
DROP FUNCTION IF EXISTS public.products_keep_their_quantity_history_valid();

DROP TRIGGER IF EXISTS products_are_consistent_with_their_unit ON public.products;
DROP FUNCTION IF EXISTS public.products_are_consistent_with_their_unit();

DROP TRIGGER IF EXISTS purchase_return_items_check_quantities_are_valid ON public.purchase_return_items;
DROP TRIGGER IF EXISTS credit_note_items_check_quantities_are_valid ON public.credit_note_items;
DROP TRIGGER IF EXISTS purchase_items_check_quantities_are_valid ON public.purchase_items;
DROP TRIGGER IF EXISTS sale_items_check_quantities_are_valid ON public.sale_items;
DROP TRIGGER IF EXISTS stock_movements_check_quantities_are_valid ON public.stock_movements;
DROP FUNCTION IF EXISTS public.product_quantities_are_valid();

ALTER TABLE ONLY public.products
    DROP CONSTRAINT IF EXISTS products_unit_id_fkey;
ALTER TABLE ONLY public.products
    DROP COLUMN IF EXISTS unit_id;

DROP TRIGGER IF EXISTS product_units_set_updated_at ON public.product_units;
DROP INDEX IF EXISTS public.product_units_name_unique;
DROP INDEX IF EXISTS public.product_units_code_unique;
DROP TABLE IF EXISTS public.product_units;
