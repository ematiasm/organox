-- Singleton store-wide general settings (business timezone and default locale).
--
-- Single-row table enforced by `id boolean PRIMARY KEY DEFAULT true CHECK (id)`
-- so queries never need to disambiguate multiple configuration rows. Seeded
-- with `'UTC'` and `'en'` so existing installations and tests keep working
-- without manual intervention.

--
-- Name: app_settings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.app_settings (
    id boolean NOT NULL DEFAULT true,
    timezone text NOT NULL DEFAULT 'UTC',
    locale text NOT NULL DEFAULT 'en',
    updated_at timestamp with time zone NOT NULL DEFAULT now(),
    CONSTRAINT app_settings_pkey PRIMARY KEY (id),
    CONSTRAINT app_settings_singleton_check CHECK (id),
    CONSTRAINT app_settings_locale_check CHECK (locale IN ('en', 'es'))
);

--
-- Name: TABLE app_settings; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.app_settings IS 'Singleton store-wide general settings (business timezone and default UI locale).';

--
-- Name: COLUMN app_settings.timezone; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.timezone IS 'IANA timezone name validated against pg_timezone_names (for example America/Argentina/Buenos_Aires or UTC).';

--
-- Name: COLUMN app_settings.locale; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.locale IS 'Default store UI locale (en or es).';

--
-- Name: app_settings app_settings_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER app_settings_set_updated_at
    BEFORE UPDATE ON public.app_settings
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Seed default singleton row.
--

INSERT INTO public.app_settings (id, timezone, locale)
VALUES (true, 'UTC', 'en')
ON CONFLICT DO NOTHING;
