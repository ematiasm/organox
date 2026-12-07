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
-- and uniqueness. Derive a lowercase ASCII username from the local part of
-- `email`, falling back to `user` when shorter than 3 chars, and disambiguate
-- collisions with the first 8 hex characters of `id`.
WITH derived AS (
    SELECT
        id,
        CASE
            WHEN length(cleaned) >= 3 THEN left(cleaned, 32)
            ELSE 'user'
        END AS base_username,
        COALESCE(NULLIF(btrim(split_part(email::text, '@', 1)), ''), 'User') AS base_display_name
    FROM (
        SELECT
            id,
            email,
            btrim(
                regexp_replace(lower(split_part(email::text, '@', 1)), '[^a-z0-9._-]+', '-', 'g'),
                '._-'
            ) AS cleaned
        FROM public.users
    ) raw
),
numbered AS (
    SELECT
        id,
        CASE
            WHEN row_number() OVER (PARTITION BY base_username ORDER BY id) = 1 THEN base_username
            ELSE left(base_username, 23) || '-' || left(id::text, 8)
        END AS final_username,
        base_display_name
    FROM derived
)
UPDATE public.users u
SET
    username = n.final_username,
    display_name = n.base_display_name
FROM numbered n
WHERE u.id = n.id
  AND (u.username IS NULL OR u.display_name IS NULL);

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
