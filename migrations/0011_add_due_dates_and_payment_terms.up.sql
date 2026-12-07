-- Default payment terms on customers and suppliers, plus optional due dates on
-- purchases and sales.
--
-- `payment_term_days` is nullable (`NULL` = no default, `0` = same day / cash,
-- `1..=3650` = +N calendar days). `due_date` is nullable on both `purchases`
-- and `sales` (historical rows remain `NULL`; editable while `draft`, frozen
-- once closed by the existing `*_prevent_closed_mutation` triggers).

--
-- Name: customers payment_term_days; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.customers
    ADD COLUMN payment_term_days integer;

ALTER TABLE ONLY public.customers
    ADD CONSTRAINT customers_payment_term_days_check
    CHECK (payment_term_days IS NULL OR (payment_term_days >= 0 AND payment_term_days <= 3650));

COMMENT ON COLUMN public.customers.payment_term_days IS 'Optional default payment term in days (0 = same day, 1..3650 = +N days, NULL = no default).';

--
-- Name: suppliers payment_term_days; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.suppliers
    ADD COLUMN payment_term_days integer;

ALTER TABLE ONLY public.suppliers
    ADD CONSTRAINT suppliers_payment_term_days_check
    CHECK (payment_term_days IS NULL OR (payment_term_days >= 0 AND payment_term_days <= 3650));

COMMENT ON COLUMN public.suppliers.payment_term_days IS 'Optional default payment term in days (0 = same day, 1..3650 = +N days, NULL = no default).';

--
-- Name: purchases due_date; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchases
    ADD COLUMN due_date date;

COMMENT ON COLUMN public.purchases.due_date IS 'Optional payment due date (YYYY-MM-DD). Editable while draft; frozen once closed.';

CREATE INDEX purchases_due_date_idx
    ON public.purchases (due_date)
    WHERE (due_date IS NOT NULL);

--
-- Name: sales due_date; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sales
    ADD COLUMN due_date date;

COMMENT ON COLUMN public.sales.due_date IS 'Optional payment due date (YYYY-MM-DD). Editable while draft; frozen once closed.';

CREATE INDEX sales_due_date_idx
    ON public.sales (due_date)
    WHERE (due_date IS NOT NULL);
