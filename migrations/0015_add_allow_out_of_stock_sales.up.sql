-- Store-wide policy: allow completing a sale without enough stock.
--
-- `false` is the default on purpose: it is the behavior every installation had
-- before this column existed (the POS blocks out-of-stock products and the
-- server rejects the completion with 409). An owner opts in from
-- Administration -> Sales and stock; with it on, the stock ledger records the
-- sale anyway and the product balance can go negative.

--
-- Name: app_settings.allow_out_of_stock_sales; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE public.app_settings
    ADD COLUMN allow_out_of_stock_sales boolean NOT NULL DEFAULT false;

--
-- Name: COLUMN app_settings.allow_out_of_stock_sales; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.allow_out_of_stock_sales IS 'Whether a sale may complete without enough stock (the stock balance may go negative). Default false.';
