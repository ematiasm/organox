-- Business logo image on the singleton business profile.
--
-- The image bytes live in the database (not the filesystem) so they ride
-- the existing Postgres volume and `pg_dump` backup with no new
-- infrastructure. At most one logo exists (single-tenant store), capped at
-- 512 KiB by a CHECK constraint as a backstop to the API-layer validation.
-- Only raster images are accepted by the API (PNG/JPEG/WebP, detected from
-- the magic bytes); `logo_content_type` stores that canonical detected type
-- and is never taken from a client declaration. Both columns are NULL
-- together or set together, enforced by the pair CHECK below.

ALTER TABLE public.business_profile
    ADD COLUMN logo_data bytea,
    ADD COLUMN logo_content_type text,
    ADD CONSTRAINT business_profile_logo_size_check
        CHECK (logo_data IS NULL OR octet_length(logo_data) <= 524288),
    ADD CONSTRAINT business_profile_logo_pair_check
        CHECK ((logo_data IS NULL) = (logo_content_type IS NULL));

COMMENT ON COLUMN public.business_profile.logo_data IS 'Business logo image bytes (PNG, JPEG or WebP, at most 512 KiB). NULL when no logo is stored.';

COMMENT ON COLUMN public.business_profile.logo_content_type IS 'Canonical MIME type detected from the logo magic bytes (image/png, image/jpeg or image/webp). NULL whenever logo_data is NULL.';
