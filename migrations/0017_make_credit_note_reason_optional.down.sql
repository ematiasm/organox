-- Restoring the required reason refuses to run while any note has
-- reason IS NULL: those documents were recorded under the optional rule,
-- and rewriting them would invent words the operator never wrote.
ALTER TABLE public.credit_notes DROP CONSTRAINT credit_notes_reason_not_blank;

ALTER TABLE public.credit_notes
    ADD CONSTRAINT credit_notes_reason_not_blank
    CHECK ((btrim(reason) <> ''::text));

ALTER TABLE public.credit_notes ALTER COLUMN reason SET NOT NULL;
