-- Reverse of the product barcode migration, in dependency order: indexes,
-- constraint, and column.

DROP INDEX IF EXISTS public.products_barcode_trgm_idx;

DROP INDEX IF EXISTS public.products_barcode_unique;

ALTER TABLE ONLY public.products
    DROP CONSTRAINT IF EXISTS products_barcode_not_blank;

ALTER TABLE ONLY public.products
    DROP COLUMN IF EXISTS barcode;
