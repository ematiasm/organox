-- Purchase invoice date and trigram indexes for full-ledger supplier search.
--
-- `purchase_date` records the business/invoice date of a purchase separately
-- from `created_at`/`completed_at` timestamps so operators can backdate or
-- record invoice dates while drafting. Existing rows are backfilled atomically
-- to `COALESCE(completed_at, created_at)::date` without perturbing `updated_at`
-- or leaving closed purchases mutable.

--
-- Name: purchases purchase_date; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchases
    ADD COLUMN purchase_date date DEFAULT CURRENT_DATE NOT NULL;

ALTER TABLE public.purchases DISABLE TRIGGER purchases_prevent_closed_mutation;
ALTER TABLE public.purchases DISABLE TRIGGER purchases_set_updated_at;

UPDATE public.purchases
SET purchase_date = COALESCE(completed_at, created_at)::date;

ALTER TABLE public.purchases ENABLE TRIGGER purchases_set_updated_at;
ALTER TABLE public.purchases ENABLE TRIGGER purchases_prevent_closed_mutation;

--
-- Name: COLUMN purchases.purchase_date; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.purchase_date IS 'Business/invoice date of the purchase (YYYY-MM-DD). Editable while draft; frozen once closed.';

--
-- Name: purchases_supplier_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

-- Trigram GIN so substring search (`ILIKE '%...%'`) on frozen supplier names
-- stays an index scan (`pg_trgm` is already enabled in migration 0005).
CREATE INDEX purchases_supplier_name_trgm_idx
    ON public.purchases USING gin (supplier_name gin_trgm_ops)
    WHERE (supplier_name IS NOT NULL);

--
-- Name: suppliers_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_name_trgm_idx
    ON public.suppliers USING gin (name gin_trgm_ops);

--
-- Name: suppliers_tax_id_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_tax_id_trgm_idx
    ON public.suppliers USING gin (tax_id gin_trgm_ops)
    WHERE (tax_id IS NOT NULL);
