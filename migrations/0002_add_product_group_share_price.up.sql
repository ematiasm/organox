ALTER TABLE public.product_groups
    ADD COLUMN share_price boolean NOT NULL DEFAULT false;

COMMENT ON COLUMN public.product_groups.share_price IS 'When true every member of the group carries one sale price. Enforced by propagation to all members, inactive ones included; the shared price itself is never stored on the group.';
