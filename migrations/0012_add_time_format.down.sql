ALTER TABLE public.app_settings DROP COLUMN time_format;

COMMENT ON TABLE public.app_settings IS 'Singleton store-wide general settings (business timezone and default UI locale).';
