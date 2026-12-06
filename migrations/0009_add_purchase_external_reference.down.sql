DROP INDEX IF EXISTS public.purchases_external_reference_trgm_idx;
ALTER TABLE ONLY public.purchases DROP COLUMN IF EXISTS external_reference;
