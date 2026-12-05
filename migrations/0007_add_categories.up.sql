-- Product categories: flat 1:N taxonomy above `products` so both stockable
-- products and services can be organized and filtered without affecting
-- per-SKU tables or `product_groups`.

--
-- Name: categories; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.categories (
    id uuid NOT NULL,
    name text NOT NULL,
    description text,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT categories_name_not_blank CHECK ((btrim(name) <> ''::text))
);

--
-- Name: categories categories_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.categories
    ADD CONSTRAINT categories_pkey PRIMARY KEY (id);

--
-- Name: categories categories_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER categories_set_updated_at BEFORE UPDATE ON public.categories FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: categories_name_unique; Type: INDEX; Schema: public; Owner: -
--

-- Case-insensitive unique name across active and inactive categories so
-- reactivating an inactive category can never collide with a newer one.
CREATE UNIQUE INDEX categories_name_unique ON public.categories USING btree (lower(btrim(name)));

--
-- Name: categories_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

-- Trigram GIN so substring search (`ILIKE '%...%'`) on category names stays
-- an index scan (`pg_trgm` is already enabled in migration 0005).
CREATE INDEX categories_name_trgm_idx ON public.categories USING gin (name gin_trgm_ops);

--
-- Name: products category_id; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD COLUMN category_id uuid;

--
-- Name: COLUMN products.category_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.category_id IS 'Optional category organizing this product or service. NULL when uncategorized.';

--
-- Name: products products_category_id_fkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_category_id_fkey FOREIGN KEY (category_id) REFERENCES public.categories(id) ON DELETE RESTRICT;

--
-- Name: products_category_id_idx; Type: INDEX; Schema: public; Owner: -
--

-- Partial: only categorized products are looked up by category.
CREATE INDEX products_category_id_idx ON public.products USING btree (category_id) WHERE (category_id IS NOT NULL);
