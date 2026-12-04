-- Reverse of the product groups migration, in dependency order: indexes,
-- constraints, column, table, and the extension last.

DROP INDEX IF EXISTS public.products_group_id_idx;

DROP INDEX IF EXISTS public.products_name_trgm_idx;

DROP INDEX IF EXISTS public.products_sku_trgm_idx;

DROP INDEX IF EXISTS public.product_groups_name_trgm_idx;

ALTER TABLE ONLY public.products
    DROP CONSTRAINT IF EXISTS products_service_has_no_group;

ALTER TABLE ONLY public.products
    DROP CONSTRAINT IF EXISTS products_group_id_fkey;

ALTER TABLE ONLY public.products
    DROP COLUMN IF EXISTS group_id;

-- Drops the primary key and the `updated_at` trigger with the table.
DROP TABLE IF EXISTS public.product_groups;

DROP EXTENSION IF EXISTS pg_trgm;
