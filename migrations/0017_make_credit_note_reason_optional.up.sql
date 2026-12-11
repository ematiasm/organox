-- The credit-note reason becomes optional: the operator's words when they
-- have them, NULL when a return is recorded without one. Notes that already
-- carry a reason keep it untouched.
ALTER TABLE public.credit_notes ALTER COLUMN reason DROP NOT NULL;

ALTER TABLE public.credit_notes DROP CONSTRAINT credit_notes_reason_not_blank;

-- NULL means "no reason given"; a written reason still cannot be blank.
ALTER TABLE public.credit_notes
    ADD CONSTRAINT credit_notes_reason_not_blank
    CHECK ((reason IS NULL) OR (btrim(reason) <> ''::text));
