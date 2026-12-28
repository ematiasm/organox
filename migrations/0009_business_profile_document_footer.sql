-- Add an optional footer printed on generated business documents. The API
-- normalizes blank values to NULL and trims the stored text; the column CHECK
-- is the database backstop for the 300-character limit.

ALTER TABLE ONLY public.business_profile
    ADD COLUMN document_footer text;

ALTER TABLE ONLY public.business_profile
    ADD CONSTRAINT business_profile_document_footer_length_check
    CHECK (
        document_footer IS NULL OR char_length(document_footer) <= 300
    );

COMMENT ON COLUMN public.business_profile.document_footer IS 'Optional footer text printed on generated business documents (at most 300 characters).';
