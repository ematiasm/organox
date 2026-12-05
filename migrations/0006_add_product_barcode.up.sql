-- Product barcode: optional retail or supplier barcode on `products`.
--
-- Stored as `text` (never an integer) so leading zeros (UPC-A, EAN-13) and
-- alphanumeric codes (Code 128, Code 39, internal labels) are preserved intact.
-- Unique when present, with a partial trigram index matching `sku` so catalog
-- and POS substring search stays an index scan.

--
-- Name: products barcode; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD COLUMN barcode text;

--
-- Name: COLUMN products.barcode; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.barcode IS 'Optional retail or supplier barcode (EAN, UPC, Code 128, etc.). Stored as text to preserve leading zeros and non-numeric codes; unique when present.';

--
-- Name: products products_barcode_not_blank; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_barcode_not_blank CHECK (((barcode IS NULL) OR (btrim(barcode) <> ''::text)));

--
-- Name: products_barcode_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX products_barcode_unique ON public.products USING btree (barcode) WHERE (barcode IS NOT NULL);

--
-- Name: products_barcode_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_barcode_trgm_idx ON public.products USING gin (barcode gin_trgm_ops) WHERE (barcode IS NOT NULL);
