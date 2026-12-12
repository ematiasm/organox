-- Remove the business logo columns (image bytes and detected type).

ALTER TABLE public.business_profile
    DROP CONSTRAINT business_profile_logo_pair_check,
    DROP CONSTRAINT business_profile_logo_size_check,
    DROP COLUMN logo_data,
    DROP COLUMN logo_content_type;
