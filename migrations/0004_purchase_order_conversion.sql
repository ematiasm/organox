-- Scope the manual open-purchase-draft uniqueness rule to unlinked
-- purchases, so a purchase-order conversion can create its own linked
-- purchase draft even while the acting user has an ordinary manual draft.

DROP INDEX IF EXISTS public.purchases_one_open_draft_per_user_idx;

CREATE UNIQUE INDEX purchases_one_open_draft_per_user_idx
    ON public.purchases USING btree (created_by)
    WHERE (status = 'draft'::text AND purchase_order_id IS NULL);
