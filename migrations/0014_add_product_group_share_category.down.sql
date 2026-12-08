-- Reverse of the shared category policy: drop the column. Nothing else refers
-- to it, and no member row was rewritten by the migration.

ALTER TABLE public.product_groups
    DROP COLUMN share_category;
