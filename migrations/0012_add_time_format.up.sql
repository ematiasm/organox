-- Store-wide hour format for displayed timestamps.
--
-- `auto` is the default on purpose. Before this column existed the hour format
-- came from the UI locale (both `en-US` and `es-AR` render a meridiem marker),
-- so a fixed default would have silently restyled every timestamp of every
-- existing installation. `auto` keeps that convention until the owner picks
-- `h12` or `h23` in System -> General.

--
-- Name: app_settings.time_format; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE public.app_settings
    ADD COLUMN time_format text NOT NULL DEFAULT 'auto',
    ADD CONSTRAINT app_settings_time_format_check
        CHECK (time_format IN ('auto', 'h12', 'h23'));

--
-- Name: TABLE app_settings; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.app_settings IS 'Singleton store-wide general settings (business timezone, default UI locale and hour format).';

--
-- Name: COLUMN app_settings.time_format; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.time_format IS 'Store-wide hour format for displayed timestamps: auto (the locale convention), h12 (AM/PM) or h23 (24-hour).';
