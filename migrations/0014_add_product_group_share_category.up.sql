-- Shared category policy for product groups.
--
-- The group policy set is now cost AND category: `share_category` says every
-- member of one group carries one category, exactly like `share_cost` says they
-- carry one cost. The category itself is never stored on the group row: it is
-- derived from the members, which stay the single source of truth, so this is a
-- flag and needs no backfill. Every existing group starts with the policy off,
-- which is the behaviour it already had.

--
-- Name: product_groups.share_category; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE public.product_groups
    ADD COLUMN share_category boolean NOT NULL DEFAULT false;

--
-- Name: COLUMN product_groups.share_category; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.product_groups.share_category IS 'When true every member of the group carries one category. Enforced by propagation to all members, inactive ones included; the shared category itself is never stored on the group.';
