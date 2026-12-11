-- Restoring the required reason refuses to run while any return has
-- reason IS NULL: those documents were recorded under the optional rule,
-- and rewriting them would invent words the operator never wrote.
ALTER TABLE public.purchase_returns DROP CONSTRAINT purchase_returns_reason_not_blank;

ALTER TABLE public.purchase_returns
    ADD CONSTRAINT purchase_returns_reason_not_blank
    CHECK ((btrim(reason) <> ''::text));

ALTER TABLE public.purchase_returns ALTER COLUMN reason SET NOT NULL;
