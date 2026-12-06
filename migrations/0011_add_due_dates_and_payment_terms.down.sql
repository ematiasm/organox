-- Revert due dates on purchases/sales and default payment terms on customers/suppliers.

DROP INDEX IF EXISTS public.sales_due_date_idx;
DROP INDEX IF EXISTS public.purchases_due_date_idx;

ALTER TABLE ONLY public.sales
    DROP COLUMN IF EXISTS due_date;

ALTER TABLE ONLY public.purchases
    DROP COLUMN IF EXISTS due_date;

ALTER TABLE ONLY public.suppliers
    DROP COLUMN IF EXISTS payment_term_days;

ALTER TABLE ONLY public.customers
    DROP COLUMN IF EXISTS payment_term_days;
