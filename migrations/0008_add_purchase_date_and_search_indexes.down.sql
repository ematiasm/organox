DROP INDEX IF EXISTS public.suppliers_tax_id_trgm_idx;
DROP INDEX IF EXISTS public.suppliers_name_trgm_idx;
DROP INDEX IF EXISTS public.purchases_supplier_name_trgm_idx;
ALTER TABLE ONLY public.purchases DROP COLUMN IF EXISTS purchase_date;
