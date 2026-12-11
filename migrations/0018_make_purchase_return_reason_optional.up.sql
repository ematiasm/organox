-- The purchase-return reason becomes optional: the operator's words when
-- they have them, NULL when a return is recorded without one. Existing
-- returns keep theirs; new ones may store NULL.
ALTER TABLE public.purchase_returns ALTER COLUMN reason DROP NOT NULL;

ALTER TABLE public.purchase_returns DROP CONSTRAINT purchase_returns_reason_not_blank;

-- NULL means "no reason given"; a written reason still cannot be blank.
ALTER TABLE public.purchase_returns
    ADD CONSTRAINT purchase_returns_reason_not_blank
    CHECK ((reason IS NULL) OR (btrim(reason) <> ''::text));
