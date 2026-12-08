-- Separate login identity (`username`) and public operator label (`display_name`)
-- from optional personal `email`, and add `is_active` for soft deactivation so
-- historical ledger attribution survives when a staff member leaves.

--
-- Name: users.{username,display_name,is_active}; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE public.users
    ADD COLUMN username public.citext,
    ADD COLUMN display_name text,
    ADD COLUMN is_active boolean NOT NULL DEFAULT true;

-- Safe backfill for any existing development rows before enforcing NOT NULL
-- and uniqueness. Derive a lowercase ASCII username (3..=32 chars, starting and
-- ending with [a-z0-9]) from the local part of `email`, checking global
-- uniqueness against every already-assigned row to prevent cross-partition
-- collisions. Sanitize `display_name` (strip control characters, trim, cap at
-- 80 chars, fallback to 'User') so backfilled rows match `ValidatedDisplayName`.
DO $$
DECLARE
    r RECORD;
    cleaned text;
    base_username text;
    candidate text;
    attempt integer;
    clean_display text;
BEGIN
    FOR r IN
        SELECT id, email::text AS email_text
        FROM public.users
        WHERE username IS NULL OR display_name IS NULL
        ORDER BY id
    LOOP
        cleaned := btrim(
            regexp_replace(lower(split_part(r.email_text, '@', 1)), '[^a-z0-9._-]+', '-', 'g'),
            '._-'
        );
        base_username := btrim(left(cleaned, 32), '._-');
        IF length(base_username) < 3 THEN
            base_username := 'user';
        END IF;

        candidate := base_username;
        IF EXISTS (SELECT 1 FROM public.users WHERE username = candidate::public.citext) THEN
            candidate := COALESCE(NULLIF(btrim(left(base_username, 23), '._-'), ''), 'user')
                || '-' || left(r.id::text, 8);
        END IF;

        attempt := 0;
        WHILE EXISTS (SELECT 1 FROM public.users WHERE username = candidate::public.citext) LOOP
            attempt := attempt + 1;
            IF attempt = 1 THEN
                candidate := replace(r.id::text, '-', '');
            ELSE
                candidate := 'u' || left(md5(r.id::text || ':' || attempt::text), 31);
            END IF;
        END LOOP;

        clean_display := btrim(
            left(
                btrim(regexp_replace(split_part(r.email_text, '@', 1), '[[:cntrl:]]+', '', 'g')),
                80
            )
        );
        IF clean_display = '' THEN
            clean_display := 'User';
        END IF;

        UPDATE public.users
        SET
            username = COALESCE(username, candidate::public.citext),
            display_name = COALESCE(display_name, clean_display)
        WHERE id = r.id;
    END LOOP;
END $$;

ALTER TABLE public.users
    ALTER COLUMN username SET NOT NULL,
    ALTER COLUMN display_name SET NOT NULL,
    ALTER COLUMN email DROP NOT NULL,
    DROP CONSTRAINT users_email_not_blank,
    ADD CONSTRAINT users_email_not_blank CHECK (email IS NULL OR btrim(email::text) <> ''),
    ADD CONSTRAINT users_username_not_blank CHECK (btrim(username::text) <> ''),
    ADD CONSTRAINT users_display_name_not_blank CHECK (btrim(display_name) <> '');

DROP INDEX public.users_email_unique;

CREATE UNIQUE INDEX users_email_unique
    ON public.users USING btree (email)
    WHERE (email IS NOT NULL);

CREATE UNIQUE INDEX users_username_unique
    ON public.users USING btree (username);

--
-- Name: login_attempts.username; Type: COLUMN; Schema: public; Owner: -
--

-- Translate existing per-account attempt keys from email to the backfilled
-- username so active lockouts stay attached after the column rename.
UPDATE public.login_attempts la
SET email = u.username
FROM public.users u
WHERE la.email = u.email;

ALTER TABLE public.login_attempts
    RENAME COLUMN email TO username;

--
-- Comments
--

COMMENT ON COLUMN public.users.username IS 'Case-insensitive login handle (citext, unique). Never exposed in operational business DTOs.';
COMMENT ON COLUMN public.users.display_name IS 'Public human-readable operator label shown in the UI and operational ActorRef projections.';
COMMENT ON COLUMN public.users.email IS 'Optional staff email (citext, unique when present). Reserved for authentication/admin views, never exposed on business documents.';
COMMENT ON COLUMN public.users.is_active IS 'Soft-deactivation flag. Inactive accounts cannot log in or use existing sessions, while remaining joinable for historical ledger attribution.';
COMMENT ON COLUMN public.login_attempts.username IS 'Normalized login username tracked for per-account brute-force lockout (no FK to users to avoid enumeration).';
