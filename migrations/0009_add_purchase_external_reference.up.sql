-- External document reference quoted by the supplier on its own invoice or
-- receipt (for example `Invoice A 001-000456`).
--
-- Optional free text on purpose: a purchase recorded without the supplier's
-- document number is still a valid purchase, so the column is nullable `text`
-- and needs no backfill. Two invoices may legitimately show the same number
-- for the same supplier, so the column carries no `UNIQUE` constraint.
--
-- The column is written while the purchase is a `draft` and included in the
-- same `UPDATE` that closes it, so `purchases_prevent_closed_mutation` freezes
-- it with the rest of the row.

--
-- Name: purchases external_reference; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchases
    ADD COLUMN external_reference text;

--
-- Name: COLUMN purchases.external_reference; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.external_reference IS 'Reference to the document the supplier issued for this purchase (invoice or receipt number). Optional and duplicable; editable while draft, frozen once closed.';

--
-- Name: purchases_external_reference_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

-- Trigram GIN so substring search (`ILIKE '%...%'`) on external references
-- stays an index scan (`pg_trgm` is already enabled in migration 0005).
CREATE INDEX purchases_external_reference_trgm_idx
    ON public.purchases USING gin (external_reference gin_trgm_ops)
    WHERE (external_reference IS NOT NULL);
