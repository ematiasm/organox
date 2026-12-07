ALTER TABLE public.login_attempts
    RENAME COLUMN username TO email;

DROP INDEX public.users_username_unique;
DROP INDEX public.users_email_unique;

UPDATE public.users
SET email = username::text || '@local.invalid'
WHERE email IS NULL;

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
