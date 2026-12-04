-- Product groups: one row above `products`, so variants of the same retail
-- item or cross-reference equivalents share a name without touching the
-- per-SKU tables (`products` stays the atomic sellable/stockable SKU).
--
-- `pg_trgm` backs the substring search (`ILIKE '%...%'`) on product and group
-- names and on SKUs: a B-tree cannot serve a leading-wildcard match.

CREATE EXTENSION IF NOT EXISTS pg_trgm;

--
-- Name: product_groups; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.product_groups (
    id uuid NOT NULL,
    name text NOT NULL,
    description text,
    share_cost boolean DEFAULT false NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT product_groups_name_not_blank CHECK ((btrim(name) <> ''::text))
);

--
-- Name: product_groups product_groups_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_groups
    ADD CONSTRAINT product_groups_pkey PRIMARY KEY (id);

--
-- Name: product_groups product_groups_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

-- `products` owns its `updated_at` through this trigger, not through the
-- UPDATE statements, so the group table mirrors it instead of diverging.
CREATE TRIGGER product_groups_set_updated_at BEFORE UPDATE ON public.product_groups FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: products group_id; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD COLUMN group_id uuid;

--
-- Name: COLUMN products.group_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.group_id IS 'Group this variant belongs to. NULL for a standalone product and for every service: a group never mixes stockable products with services.';

--
-- Name: products products_group_id_fkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_group_id_fkey FOREIGN KEY (group_id) REFERENCES public.product_groups(id) ON DELETE RESTRICT;

--
-- Name: products products_service_has_no_group; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_service_has_no_group CHECK (((kind <> 'service'::public.product_kind) OR (group_id IS NULL)));

--
-- Name: products_group_id_idx; Type: INDEX; Schema: public; Owner: -
--

-- Partial: only a grouped product is ever looked up by group, and standalone
-- products plus services stay the majority of the table, so they cost nothing.
CREATE INDEX products_group_id_idx ON public.products USING btree (group_id) WHERE (group_id IS NOT NULL);

--
-- Name: products_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

-- Trigram GIN so `ILIKE '%...%'` on the variant name stays an index scan
-- instead of a sequential scan with a per-row regex.
CREATE INDEX products_name_trgm_idx ON public.products USING gin (name gin_trgm_ops);

--
-- Name: products_sku_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

-- Same substring match on the SKU, partial for the same reason the unique SKU
-- key is: a service carries no SKU.
CREATE INDEX products_sku_trgm_idx ON public.products USING gin (sku gin_trgm_ops) WHERE (sku IS NOT NULL);

--
-- Name: product_groups_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

-- Searching a group name must also serve the catalog and POS search.
CREATE INDEX product_groups_name_trgm_idx ON public.product_groups USING gin (name gin_trgm_ops);
