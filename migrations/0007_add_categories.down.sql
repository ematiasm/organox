DROP INDEX IF EXISTS public.products_category_id_idx;
ALTER TABLE ONLY public.products DROP CONSTRAINT IF EXISTS products_category_id_fkey;
ALTER TABLE ONLY public.products DROP COLUMN IF EXISTS category_id;
DROP INDEX IF EXISTS public.categories_name_trgm_idx;
DROP INDEX IF EXISTS public.categories_name_unique;
DROP TRIGGER IF EXISTS categories_set_updated_at ON public.categories;
DROP TABLE IF EXISTS public.categories;
