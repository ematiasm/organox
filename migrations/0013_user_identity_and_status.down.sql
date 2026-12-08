-- Refuse to roll back when any user has no email rather than fabricating
-- synthetic addresses that would pollute identity or collide with real emails.
DO $$
DECLARE
    missing_count bigint;
BEGIN
    SELECT count(*) INTO missing_count FROM public.users WHERE email IS NULL;
    IF missing_count > 0 THEN
        RAISE EXCEPTION
            'Cannot roll back migration 0013: % user row(s) have NULL email. Backfill real emails or restore from backup before rolling back.',
            missing_count;
    END IF;
END $$;

-- Translate per-account attempt counters from username back to email for known
-- users and drop untranslatable username-only rows before renaming the column.
UPDATE public.login_attempts la
SET username = u.email
FROM public.users u
WHERE la.username = u.username;

DELETE FROM public.login_attempts
WHERE position('@' in username::text) = 0;

ALTER TABLE public.login_attempts
    RENAME COLUMN username TO email;

DROP INDEX public.users_username_unique;
DROP INDEX public.users_email_unique;

ALTER TABLE public.users
    DROP CONSTRAINT users_display_name_not_blank,
    DROP CONSTRAINT users_username_not_blank,
    DROP CONSTRAINT users_email_not_blank,
    ADD CONSTRAINT users_email_not_blank CHECK (btrim(email::text) <> ''),
    ALTER COLUMN email SET NOT NULL,
    DROP COLUMN is_active,
    DROP COLUMN display_name,
    DROP COLUMN username;

CREATE UNIQUE INDEX users_email_unique
    ON public.users USING btree (email);
