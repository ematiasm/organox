-- Singleton store business profile (identity and bank data).
--
-- Single-row table enforced by `id boolean PRIMARY KEY DEFAULT true CHECK (id)`
-- so queries never need to disambiguate multiple configuration rows. Every
-- profile column is nullable: an installation that has not filled its profile
-- yet (including existing installs that only receive this migration) stores
-- NULLs until the owner completes it in System -> Business or at first-run
-- setup. Bank details live here, never on `app_settings`, because settings are
-- readable by managers while this profile is owner-only.

--
-- Name: business_profile; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.business_profile (
    id boolean NOT NULL DEFAULT true,
    trade_name text,
    legal_name text,
    address text,
    phone text,
    email text,
    tax_id text,
    bank_name text,
    bank_account text,
    bank_account_holder text,
    bank_note text,
    updated_at timestamp with time zone NOT NULL DEFAULT now(),
    CONSTRAINT business_profile_pkey PRIMARY KEY (id),
    CONSTRAINT business_profile_singleton_check CHECK (id)
);

--
-- Name: TABLE business_profile; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.business_profile IS 'Singleton store business profile: identity, contact and bank data (owner-only).';

--
-- Name: COLUMN business_profile.trade_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.trade_name IS 'Public store name (nombre comercial).';

--
-- Name: COLUMN business_profile.legal_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.legal_name IS 'Registered legal name (razon social) when different from the trade name.';

--
-- Name: COLUMN business_profile.address; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.address IS 'Store address as free text.';

--
-- Name: COLUMN business_profile.phone; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.phone IS 'Store contact phone as free text.';

--
-- Name: COLUMN business_profile.email; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.email IS 'Store contact email, normalized (trimmed and lowercased) by the API layer.';

--
-- Name: COLUMN business_profile.tax_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.tax_id IS 'Tax identification number (CUIT/CUIT-like) as provided by the owner.';

--
-- Name: COLUMN business_profile.bank_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.bank_name IS 'Bank holding the store account. Owner-only.';

--
-- Name: COLUMN business_profile.bank_account; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.bank_account IS 'Bank account identifier (CBU or alias). Owner-only.';

--
-- Name: COLUMN business_profile.bank_account_holder; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.bank_account_holder IS 'Holder name of the bank account. Owner-only.';

--
-- Name: COLUMN business_profile.bank_note; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.bank_note IS 'Optional free-text note about the bank data. Owner-only.';

--
-- Name: business_profile business_profile_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER business_profile_set_updated_at
    BEFORE UPDATE ON public.business_profile
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Seed the empty singleton row so reads never race first-run setup.
--

INSERT INTO public.business_profile (id)
VALUES (true)
ON CONFLICT DO NOTHING;
