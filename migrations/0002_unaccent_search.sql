-- Accent-insensitive, word-order-insensitive search.
--
-- `unaccent` folds diacritics on both sides of a search (`azucar` finds
-- `Azúcar`) and `search_matches` requires every typed word to appear somewhere
-- in a record's concatenated haystack, in any order.

CREATE EXTENSION IF NOT EXISTS unaccent WITH SCHEMA public;

-- True when `tokens` is NULL (no search box value) or every token in the array
-- matches `haystack`. The caller binds escaped `%token%` patterns built by
-- `crate::search::patterns` and passes a haystack usually built with
-- `concat_ws(' ', ...)`. Tokens never contain whitespace, so a concatenated
-- haystack cannot produce a match that crosses two fields.
CREATE FUNCTION public.search_matches(tokens text[], haystack text) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT tokens IS NULL OR NOT EXISTS (
        SELECT 1
        FROM unnest(tokens) AS token
        WHERE unaccent(COALESCE(haystack, '')) NOT ILIKE token ESCAPE E'\\'
    )
$$;
