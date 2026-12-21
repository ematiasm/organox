-- OrganoX initial schema (single consolidated pre-production migration).
--
-- Includes all operational domains (auth, catalog, units, groups, categories,
-- supplier costs, sales, credit notes, purchases, purchase returns, settings,
-- business profile) and the unified four-table double-entry sub-ledger
-- (ADR 0015):
--   - ledger_accounts
--   - journal_entries
--   - journal_lines
--   - ledger_allocations
-- plus unified operational payment tables (payments, payment_tenders),
-- derived balance views (ledger_wallet_balances, ledger_party_balances),
-- and engine-level append-only, balance, allocation, return-ceiling, and
-- payment-parity triggers.

CREATE EXTENSION IF NOT EXISTS citext WITH SCHEMA public;
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;

COMMENT ON SCHEMA public IS 'standard public schema';

-- Name: credit_note_surplus_mode; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.credit_note_surplus_mode AS ENUM (
    'wallet_refund',
    'customer_credit'
);

--

-- Name: movement_reason; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.movement_reason AS ENUM (
    'purchase',
    'sale',
    'adjustment',
    'loss',
    'return',
    'purchase_return',
    'credit_note_reversal',
    'purchase_return_reversal'
);

--

-- Name: product_kind; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.product_kind AS ENUM (
    'product',
    'service'
);

--

-- Name: purchase_return_surplus_mode; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.purchase_return_surplus_mode AS ENUM (
    'wallet_refund',
    'supplier_credit'
);

--

-- Name: user_role; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.user_role AS ENUM (
    'owner',
    'manager'
);

--

-- ============================================================================
-- Unified double-entry sub-ledger: enums (ADR 0015)
-- ============================================================================

CREATE TYPE public.ledger_account_kind AS ENUM (
    'wallet',
    'customer_ar',
    'supplier_ap',
    'revenue',
    'purchases',
    'expense',
    'adjustment'
);

CREATE TYPE public.posting_side AS ENUM (
    'debit',
    'credit'
);

CREATE TYPE public.journal_entry_type AS ENUM (
    'sale_completion',
    'purchase_completion',
    'receipt',
    'payment',
    'credit_note',
    'purchase_return',
    'credit_refund',
    'expense',
    'wallet_adjustment',
    'reversal'
);

CREATE TYPE public.journal_line_kind AS ENUM (
    'charge',
    'payment',
    'return_credit',
    'return_refund',
    'credit_refund',
    'cash_leg',
    'revenue_leg',
    'purchases_leg',
    'expense_leg',
    'adjustment_leg',
    'reversal_leg'
);

-- Name: credit_notes_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.credit_notes_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a new credit note instead of rewriting history',
        TG_TABLE_NAME;
END;
$$;

--

-- Name: product_quantities_are_valid(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.product_quantities_are_valid() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    product_kind          public.product_kind;
    unit_code             text;
    unit_allows_fractional boolean;
BEGIN
    -- FOR SHARE OF p serializes against a concurrent UPDATE of the product
    -- (which takes FOR NO KEY UPDATE) without blocking the parallel
    -- quantity writes the FK's FOR KEY SHARE allows. Without it, READ
    -- COMMITTED lets a unit change and a fractional quantity write skew
    -- past each other and both commit.
    SELECT p.kind, u.code, u.allows_fractional
    INTO product_kind, unit_code, unit_allows_fractional
    FROM public.products p
    JOIN public.product_units u ON u.id = p.unit_id
    WHERE p.id = NEW.product_id
    FOR SHARE OF p;
    IF NOT FOUND THEN
        RETURN NEW;
    END IF;
    IF product_kind = 'service' THEN
        RAISE EXCEPTION 'a service does not track stock: only products record quantities'
            USING ERRCODE = 'check_violation';
    END IF;
    IF NOT unit_allows_fractional AND NEW.quantity <> trunc(NEW.quantity) THEN
        RAISE EXCEPTION 'the quantity % cannot be recorded for product %: its unit does not allow fractions',
            NEW.quantity, NEW.product_id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: product_units_keep_their_identity(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.product_units_keep_their_identity() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF lower(OLD.code) = 'unit' THEN
            RAISE EXCEPTION 'the unit % is the fallback unit of products.unit_id and cannot be deleted', OLD.code
                USING ERRCODE = 'check_violation';
        END IF;
        RETURN OLD;
    END IF;
    IF NEW.id IS DISTINCT FROM OLD.id THEN
        RAISE EXCEPTION 'the id of product unit % cannot be changed: a unit identity is fixed at creation, and products.unit_id defaults to the fallback id', OLD.code
            USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.code IS DISTINCT FROM OLD.code THEN
        RAISE EXCEPTION 'the code of product unit % cannot be changed', OLD.code
            USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.allows_fractional IS DISTINCT FROM OLD.allows_fractional THEN
        RAISE EXCEPTION 'allows_fractional of product unit % cannot be changed', OLD.code
            USING ERRCODE = 'check_violation';
    END IF;
    IF lower(NEW.code) = 'unit' AND NOT NEW.is_active THEN
        RAISE EXCEPTION 'the unit % is the fallback unit of products.unit_id and cannot be deactivated', NEW.code
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: products_are_consistent_with_their_unit(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.products_are_consistent_with_their_unit() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    unit_code              text;
    unit_allows_fractional boolean;
BEGIN
    IF NEW.min_stock IS NULL OR NEW.unit_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT u.code, u.allows_fractional
    INTO unit_code, unit_allows_fractional
    FROM public.product_units u
    WHERE u.id = NEW.unit_id;
    IF NOT FOUND THEN
        RETURN NEW;
    END IF;
    IF NOT unit_allows_fractional AND NEW.min_stock <> trunc(NEW.min_stock) THEN
        RAISE EXCEPTION 'minimum stock must be a whole number in %', unit_code
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: products_keep_their_quantity_history_valid(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.products_keep_their_quantity_history_valid() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    unit_code              text;
    unit_allows_fractional boolean;
BEGIN
    IF NEW.kind = 'service' AND OLD.kind IS DISTINCT FROM NEW.kind THEN
        IF EXISTS (SELECT 1 FROM public.stock_movements WHERE product_id = NEW.id)
            OR EXISTS (SELECT 1 FROM public.sale_items WHERE product_id = NEW.id)
            OR EXISTS (SELECT 1 FROM public.purchase_items WHERE product_id = NEW.id)
            OR EXISTS (SELECT 1 FROM public.credit_note_items WHERE product_id = NEW.id)
            OR EXISTS (SELECT 1 FROM public.purchase_return_items WHERE product_id = NEW.id) THEN
            RAISE EXCEPTION 'a product with stock movements cannot become a service'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    IF NEW.unit_id IS DISTINCT FROM OLD.unit_id THEN
        SELECT u.code, u.allows_fractional
        INTO unit_code, unit_allows_fractional
        FROM public.product_units u
        WHERE u.id = NEW.unit_id;
        IF FOUND AND NOT unit_allows_fractional THEN
            IF EXISTS (SELECT 1 FROM public.stock_movements WHERE product_id = NEW.id AND quantity <> trunc(quantity))
                OR EXISTS (SELECT 1 FROM public.sale_items WHERE product_id = NEW.id AND quantity <> trunc(quantity))
                OR EXISTS (SELECT 1 FROM public.purchase_items WHERE product_id = NEW.id AND quantity <> trunc(quantity))
                OR EXISTS (SELECT 1 FROM public.credit_note_items WHERE product_id = NEW.id AND quantity <> trunc(quantity))
                OR EXISTS (SELECT 1 FROM public.purchase_return_items WHERE product_id = NEW.id AND quantity <> trunc(quantity)) THEN
                RAISE EXCEPTION 'the unit % does not allow fractions and this product already has fractional quantities', unit_code
                    USING ERRCODE = 'check_violation';
            END IF;
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: purchase_items_closed_purchase_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.purchase_items_closed_purchase_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_status text;
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        SELECT status INTO v_status
        FROM purchases
        WHERE id = OLD.purchase_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'purchase_items of closed purchase % (status: %) are immutable: cannot %',
                OLD.purchase_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'INSERT' OR (TG_OP = 'UPDATE' AND NEW.purchase_id IS DISTINCT FROM OLD.purchase_id) THEN
        SELECT status INTO v_status
        FROM purchases
        WHERE id = NEW.purchase_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'purchase_items of closed purchase % (status: %) are immutable: cannot %',
                NEW.purchase_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: purchase_returns_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.purchase_returns_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a new return instead of rewriting history', TG_TABLE_NAME;
END;
$$;

--

-- Name: purchases_closed_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.purchases_closed_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF OLD.status <> 'draft' THEN
        RAISE EXCEPTION 'closed purchases are immutable: cannot % purchase % with status %',
            TG_OP, OLD.id, OLD.status;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: sale_items_closed_sale_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sale_items_closed_sale_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_status text;
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        SELECT status INTO v_status
        FROM sales
        WHERE id = OLD.sale_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'sale_items of closed sale % (status: %) are immutable: cannot %',
                OLD.sale_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'INSERT' OR (TG_OP = 'UPDATE' AND NEW.sale_id IS DISTINCT FROM OLD.sale_id) THEN
        SELECT status INTO v_status
        FROM sales
        WHERE id = NEW.sale_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'sale_items of closed sale % (status: %) are immutable: cannot %',
                NEW.sale_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: sales_closed_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sales_closed_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF OLD.status <> 'draft' THEN
        RAISE EXCEPTION 'closed sales are immutable: cannot % sale % with status %',
            TG_OP, OLD.id, OLD.status;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--

-- Name: set_updated_at(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.set_updated_at() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END;
$$;

--

-- Name: stock_movements_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.stock_movements_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'stock_movements is append-only: record an adjustment instead of rewriting history';
END;
$$;

--

-- Name: app_settings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.app_settings (
    id boolean DEFAULT true NOT NULL,
    timezone text DEFAULT 'UTC'::text NOT NULL,
    locale text DEFAULT 'en'::text NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    time_format text DEFAULT 'auto'::text NOT NULL,
    allow_out_of_stock_sales boolean DEFAULT false NOT NULL,
    CONSTRAINT app_settings_locale_check CHECK ((locale = ANY (ARRAY['en'::text, 'es'::text]))),
    CONSTRAINT app_settings_singleton_check CHECK (id),
    CONSTRAINT app_settings_time_format_check CHECK ((time_format = ANY (ARRAY['auto'::text, 'h12'::text, 'h23'::text])))
);

--

-- Name: business_profile; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.business_profile (
    id boolean DEFAULT true NOT NULL,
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
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    logo_data bytea,
    logo_content_type text,
    CONSTRAINT business_profile_logo_pair_check CHECK (((logo_data IS NULL) = (logo_content_type IS NULL))),
    CONSTRAINT business_profile_logo_size_check CHECK (((logo_data IS NULL) OR (octet_length(logo_data) <= 524288))),
    CONSTRAINT business_profile_singleton_check CHECK (id)
);

--

-- Name: categories; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.categories (
    id uuid NOT NULL,
    name text NOT NULL,
    description text,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT categories_name_not_blank CHECK ((btrim(name) <> ''::text))
);

--

-- Name: credit_note_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.credit_note_items (
    id uuid NOT NULL,
    credit_note_id uuid NOT NULL,
    sale_id uuid NOT NULL,
    sale_item_id uuid NOT NULL,
    product_id uuid NOT NULL,
    product_name text NOT NULL,
    sku text,
    unit_code text NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_price numeric(12,2) NOT NULL,
    CONSTRAINT credit_note_items_product_name_not_blank CHECK ((btrim(product_name) <> ''::text)),
    CONSTRAINT credit_note_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT credit_note_items_sku_not_blank CHECK (((sku IS NULL) OR (btrim(sku) <> ''::text))),
    CONSTRAINT credit_note_items_unit_code_not_blank CHECK ((btrim(unit_code) <> ''::text)),
    CONSTRAINT credit_note_items_unit_price_not_negative CHECK ((unit_price >= (0)::numeric))
);

--

-- Name: credit_notes_doc_number_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.credit_notes_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

--

-- Name: credit_notes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.credit_notes (
    id uuid NOT NULL,
    doc_number bigint DEFAULT nextval('public.credit_notes_doc_number_seq'::regclass) NOT NULL,
    sale_id uuid NOT NULL,
    total numeric(14,2) NOT NULL,
    reason text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    idempotency_key text,
    surplus_mode public.credit_note_surplus_mode DEFAULT 'wallet_refund'::public.credit_note_surplus_mode NOT NULL,
    CONSTRAINT credit_notes_doc_number_positive CHECK ((doc_number > 0)),
    CONSTRAINT credit_notes_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT credit_notes_reason_not_blank CHECK (((reason IS NULL) OR (btrim(reason) <> ''::text))),
    CONSTRAINT credit_notes_total_not_negative CHECK ((total >= (0)::numeric))
);

ALTER SEQUENCE public.credit_notes_doc_number_seq OWNED BY public.credit_notes.doc_number;

--

-- Name: customers; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.customers (
    id uuid NOT NULL,
    ledger_account_id uuid NOT NULL,
    name text NOT NULL,
    tax_id text,
    email text,
    phone text,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    credit_limit numeric(14,2),
    payment_term_days integer,
    CONSTRAINT customers_credit_limit_not_negative CHECK (((credit_limit IS NULL) OR (credit_limit >= (0)::numeric))),
    CONSTRAINT customers_email_not_blank CHECK (((email IS NULL) OR (btrim(email) <> ''::text))),
    CONSTRAINT customers_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT customers_payment_term_days_check CHECK (((payment_term_days IS NULL) OR ((payment_term_days >= 0) AND (payment_term_days <= 3650)))),
    CONSTRAINT customers_phone_not_blank CHECK (((phone IS NULL) OR (btrim(phone) <> ''::text))),
    CONSTRAINT customers_tax_id_not_blank CHECK (((tax_id IS NULL) OR (btrim(tax_id) <> ''::text)))
);

--

-- Name: login_attempts; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.login_attempts (
    username public.citext CONSTRAINT login_attempts_email_not_null NOT NULL,
    failed_count integer DEFAULT 0 NOT NULL,
    window_start timestamp with time zone DEFAULT now() NOT NULL,
    blocked_until timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT login_attempts_failed_count_not_negative CHECK ((failed_count >= 0))
);

--

-- Name: payment_methods; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.payment_methods (
    id uuid NOT NULL,
    name text NOT NULL,
    wallet_id uuid NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT payment_methods_name_not_blank CHECK ((btrim(name) <> ''::text))
);

--

-- Name: product_groups; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.product_groups (
    id uuid NOT NULL,
    name text NOT NULL,
    description text,
    share_cost boolean DEFAULT false NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    share_category boolean DEFAULT false NOT NULL,
    share_price boolean DEFAULT false NOT NULL,
    CONSTRAINT product_groups_name_not_blank CHECK ((btrim(name) <> ''::text))
);

--

-- Name: product_supplier_costs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.product_supplier_costs (
    product_id uuid NOT NULL,
    supplier_id uuid NOT NULL,
    current_cost numeric(12,2) NOT NULL,
    previous_cost numeric(12,2),
    current_cost_updated_at timestamp with time zone NOT NULL,
    last_purchase_id uuid NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT product_supplier_costs_current_cost_check CHECK ((current_cost > (0)::numeric)),
    CONSTRAINT product_supplier_costs_previous_cost_check CHECK (((previous_cost IS NULL) OR (previous_cost > (0)::numeric)))
);

--

-- Name: product_units; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.product_units (
    id uuid NOT NULL,
    code text NOT NULL,
    name text NOT NULL,
    allows_fractional boolean DEFAULT false NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT product_units_code_length CHECK ((char_length(code) <= 16)),
    CONSTRAINT product_units_code_not_blank CHECK ((btrim(code) <> ''::text)),
    CONSTRAINT product_units_code_trimmed CHECK ((code = btrim(code))),
    CONSTRAINT product_units_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT product_units_name_trimmed CHECK ((name = btrim(name)))
);

--

-- Name: products; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.products (
    id uuid NOT NULL,
    kind public.product_kind NOT NULL,
    sku text,
    name text NOT NULL,
    description text,
    price numeric(12,2),
    min_stock numeric(12,3),
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    cost numeric(12,2),
    group_id uuid,
    barcode text,
    category_id uuid,
    unit_id uuid DEFAULT '11111111-1111-4111-8111-111111111111'::uuid NOT NULL,
    CONSTRAINT products_barcode_not_blank CHECK (((barcode IS NULL) OR (btrim(barcode) <> ''::text))),
    CONSTRAINT products_cost_not_negative CHECK (((cost IS NULL) OR (cost >= (0)::numeric))),
    CONSTRAINT products_min_stock_not_negative CHECK (((min_stock IS NULL) OR (min_stock >= (0)::numeric))),
    CONSTRAINT products_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT products_price_not_negative CHECK (((price IS NULL) OR (price >= (0)::numeric))),
    CONSTRAINT products_service_has_no_group CHECK (((kind <> 'service'::public.product_kind) OR (group_id IS NULL))),
    CONSTRAINT products_service_has_no_min_stock CHECK (((kind <> 'service'::public.product_kind) OR (min_stock IS NULL))),
    CONSTRAINT products_sku_not_blank CHECK (((sku IS NULL) OR (btrim(sku) <> ''::text)))
);

--

-- Name: purchase_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purchase_items (
    id uuid NOT NULL,
    purchase_id uuid NOT NULL,
    product_id uuid NOT NULL,
    product_name text NOT NULL,
    sku text,
    unit_code text NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_cost numeric(12,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT purchase_items_product_name_not_blank CHECK ((btrim(product_name) <> ''::text)),
    CONSTRAINT purchase_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT purchase_items_sku_not_blank CHECK (((sku IS NULL) OR (btrim(sku) <> ''::text))),
    CONSTRAINT purchase_items_unit_code_not_blank CHECK ((btrim(unit_code) <> ''::text)),
    CONSTRAINT purchase_items_unit_cost_not_negative CHECK ((unit_cost >= (0)::numeric))
);

--

-- Name: purchase_return_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purchase_return_items (
    id uuid NOT NULL,
    purchase_return_id uuid NOT NULL,
    purchase_id uuid NOT NULL,
    purchase_item_id uuid NOT NULL,
    product_id uuid NOT NULL,
    product_name text NOT NULL,
    sku text,
    unit_code text NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_cost numeric(12,2) NOT NULL,
    CONSTRAINT purchase_return_items_product_name_not_blank CHECK ((btrim(product_name) <> ''::text)),
    CONSTRAINT purchase_return_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT purchase_return_items_sku_not_blank CHECK (((sku IS NULL) OR (btrim(sku) <> ''::text))),
    CONSTRAINT purchase_return_items_unit_code_not_blank CHECK ((btrim(unit_code) <> ''::text)),
    CONSTRAINT purchase_return_items_unit_cost_not_negative CHECK ((unit_cost >= (0)::numeric))
);

--

-- Name: purchase_returns_doc_number_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.purchase_returns_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

--

-- Name: purchase_returns; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purchase_returns (
    id uuid NOT NULL,
    doc_number bigint DEFAULT nextval('public.purchase_returns_doc_number_seq'::regclass) NOT NULL,
    purchase_id uuid NOT NULL,
    total numeric(14,2) NOT NULL,
    surplus_mode public.purchase_return_surplus_mode DEFAULT 'wallet_refund'::public.purchase_return_surplus_mode NOT NULL,
    reason text,
    idempotency_key text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT purchase_returns_doc_number_positive CHECK ((doc_number > 0)),
    CONSTRAINT purchase_returns_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT purchase_returns_reason_not_blank CHECK (((reason IS NULL) OR (btrim(reason) <> ''::text))),
    CONSTRAINT purchase_returns_total_not_negative CHECK ((total >= (0)::numeric))
);

ALTER SEQUENCE public.purchase_returns_doc_number_seq OWNED BY public.purchase_returns.doc_number;

--

-- Name: purchases; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purchases (
    id uuid NOT NULL,
    status text DEFAULT 'draft'::text NOT NULL,
    doc_number bigint,
    supplier_id uuid,
    supplier_name text,
    supplier_tax_id text,
    total numeric(14,2),
    created_by uuid NOT NULL,
    completed_by uuid,
    note text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    purchase_date date DEFAULT CURRENT_DATE NOT NULL,
    external_reference text,
    due_date date,
    idempotency_key text,
    CONSTRAINT purchases_completed_has_supplier CHECK (((status <> 'completed'::text) OR ((supplier_id IS NOT NULL) AND (supplier_name IS NOT NULL)))),
    CONSTRAINT purchases_completed_has_timestamp CHECK (((status <> 'completed'::text) OR (completed_at IS NOT NULL))),
    CONSTRAINT purchases_completed_has_total CHECK (((status <> 'completed'::text) OR (total IS NOT NULL))),
    CONSTRAINT purchases_doc_number_matches_status CHECK ((((status <> 'completed'::text) OR (doc_number IS NOT NULL)) AND ((status <> 'draft'::text) OR (doc_number IS NULL)))),
    CONSTRAINT purchases_doc_number_positive CHECK (((doc_number IS NULL) OR (doc_number > 0))),
    CONSTRAINT purchases_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT purchases_idempotency_key_only_when_completed CHECK (((idempotency_key IS NULL) OR (status = 'completed'::text))),
    CONSTRAINT purchases_status_valid CHECK ((status = ANY (ARRAY['draft'::text, 'completed'::text]))),
    CONSTRAINT purchases_supplier_name_needs_its_supplier CHECK (((supplier_name IS NULL) OR (supplier_id IS NOT NULL))),
    CONSTRAINT purchases_supplier_tax_id_needs_its_supplier CHECK (((supplier_id IS NOT NULL) OR (supplier_tax_id IS NULL))),
    CONSTRAINT purchases_supplier_tax_id_not_blank CHECK (((supplier_tax_id IS NULL) OR (btrim(supplier_tax_id) <> ''::text))),
    CONSTRAINT purchases_total_not_negative CHECK (((total IS NULL) OR (total >= (0)::numeric)))
);

--

-- Name: purchases_doc_number_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.purchases_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.purchases_doc_number_seq OWNED BY public.purchases.doc_number;

--

-- Name: sale_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sale_items (
    id uuid NOT NULL,
    sale_id uuid NOT NULL,
    product_id uuid NOT NULL,
    product_name text NOT NULL,
    sku text,
    unit_code text NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_price numeric(12,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT sale_items_product_name_not_blank CHECK ((btrim(product_name) <> ''::text)),
    CONSTRAINT sale_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT sale_items_sku_not_blank CHECK (((sku IS NULL) OR (btrim(sku) <> ''::text))),
    CONSTRAINT sale_items_unit_code_not_blank CHECK ((btrim(unit_code) <> ''::text)),
    CONSTRAINT sale_items_unit_price_not_negative CHECK ((unit_price >= (0)::numeric))
);

--

-- Name: sales; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sales (
    id uuid NOT NULL,
    status text DEFAULT 'draft'::text NOT NULL,
    doc_number bigint,
    total numeric(14,2),
    created_by uuid NOT NULL,
    completed_by uuid,
    note text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    customer_id uuid,
    customer_name text,
    customer_tax_id text,
    due_date date,
    idempotency_key text,
    CONSTRAINT sales_completed_has_timestamp CHECK (((status <> 'completed'::text) OR (completed_at IS NOT NULL))),
    CONSTRAINT sales_completed_has_total CHECK (((status <> 'completed'::text) OR (total IS NOT NULL))),
    CONSTRAINT sales_customer_name_needs_its_customer CHECK (((customer_id IS NOT NULL) OR (customer_name IS NULL))),
    CONSTRAINT sales_customer_tax_id_needs_its_customer CHECK (((customer_id IS NOT NULL) OR (customer_tax_id IS NULL))),
    CONSTRAINT sales_customer_tax_id_not_blank CHECK (((customer_tax_id IS NULL) OR (btrim(customer_tax_id) <> ''::text))),
    CONSTRAINT sales_doc_number_matches_status CHECK ((((status <> 'completed'::text) OR (doc_number IS NOT NULL)) AND ((status <> 'draft'::text) OR (doc_number IS NULL)))),
    CONSTRAINT sales_doc_number_positive CHECK (((doc_number IS NULL) OR (doc_number > 0))),
    CONSTRAINT sales_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT sales_idempotency_key_only_when_completed CHECK (((idempotency_key IS NULL) OR (status = 'completed'::text))),
    CONSTRAINT sales_status_valid CHECK ((status = ANY (ARRAY['draft'::text, 'completed'::text]))),
    CONSTRAINT sales_total_not_negative CHECK (((total IS NULL) OR (total >= (0)::numeric)))
);

--

-- Name: sales_doc_number_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.sales_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.sales_doc_number_seq OWNED BY public.sales.doc_number;

--

-- Name: sessions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sessions (
    token_hash bytea NOT NULL,
    user_id uuid NOT NULL,
    user_agent text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

--

-- Name: stock_movements; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.stock_movements (
    id uuid NOT NULL,
    product_id uuid NOT NULL,
    reason public.movement_reason NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_cost numeric(12,2),
    note text,
    created_by uuid,
    sale_id uuid,
    purchase_id uuid,
    credit_note_id uuid,
    purchase_return_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT stock_movements_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT stock_movements_unit_cost_not_negative CHECK (((unit_cost IS NULL) OR (unit_cost >= (0)::numeric))),
    CONSTRAINT stock_movements_single_source CHECK (num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) <= 1),
    CONSTRAINT stock_movements_source_matches_reason CHECK (
        (reason = 'sale' AND purchase_id IS NULL AND credit_note_id IS NULL AND purchase_return_id IS NULL)
        OR (reason = 'purchase' AND sale_id IS NULL AND credit_note_id IS NULL AND purchase_return_id IS NULL)
        OR (reason IN ('return', 'credit_note_reversal') AND credit_note_id IS NOT NULL AND sale_id IS NULL AND purchase_id IS NULL AND purchase_return_id IS NULL)
        OR (reason IN ('purchase_return', 'purchase_return_reversal') AND purchase_return_id IS NOT NULL AND sale_id IS NULL AND purchase_id IS NULL AND credit_note_id IS NULL)
        OR (reason IN ('adjustment', 'loss') AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0)
    )
);

--

-- Name: suppliers; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.suppliers (
    id uuid NOT NULL,
    ledger_account_id uuid NOT NULL,
    name text NOT NULL,
    tax_id text,
    email text,
    phone text,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    credit_limit numeric(14,2),
    payment_term_days integer,
    CONSTRAINT suppliers_credit_limit_not_negative CHECK (((credit_limit IS NULL) OR (credit_limit >= (0)::numeric))),
    CONSTRAINT suppliers_email_not_blank CHECK (((email IS NULL) OR (btrim(email) <> ''::text))),
    CONSTRAINT suppliers_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT suppliers_payment_term_days_check CHECK (((payment_term_days IS NULL) OR ((payment_term_days >= 0) AND (payment_term_days <= 3650)))),
    CONSTRAINT suppliers_phone_not_blank CHECK (((phone IS NULL) OR (btrim(phone) <> ''::text))),
    CONSTRAINT suppliers_tax_id_not_blank CHECK (((tax_id IS NULL) OR (btrim(tax_id) <> ''::text)))
);

--

-- Name: users; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.users (
    id uuid NOT NULL,
    email public.citext,
    password_hash text NOT NULL,
    role public.user_role NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    username public.citext NOT NULL,
    display_name text NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    CONSTRAINT users_display_name_not_blank CHECK ((btrim(display_name) <> ''::text)),
    CONSTRAINT users_email_not_blank CHECK (((email IS NULL) OR (btrim((email)::text) <> ''::text))),
    CONSTRAINT users_password_hash_is_phc CHECK ((password_hash ~~ '$argon2%'::text)),
    CONSTRAINT users_username_not_blank CHECK ((btrim((username)::text) <> ''::text))
);

--

-- Name: wallets; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.wallets (
    id uuid NOT NULL,
    ledger_account_id uuid NOT NULL,
    name text NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT wallets_name_not_blank CHECK ((btrim(name) <> ''::text))
);

--

-- ============================================================================
-- Unified double-entry sub-ledger: core tables (ADR 0015)
-- ============================================================================

CREATE TABLE public.ledger_accounts (
    id uuid NOT NULL,
    code text,
    kind public.ledger_account_kind NOT NULL,
    normal_side public.posting_side NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT ledger_accounts_pkey PRIMARY KEY (id),
    CONSTRAINT ledger_accounts_code_key UNIQUE (code),
    CONSTRAINT ledger_accounts_normal_side_matches_kind CHECK (
        (kind IN ('wallet', 'customer_ar', 'purchases', 'expense') AND normal_side = 'debit')
        OR (kind IN ('supplier_ap', 'revenue', 'adjustment') AND normal_side = 'credit')
    ),
    CONSTRAINT ledger_accounts_system_code_required CHECK (
        (kind IN ('revenue', 'purchases', 'expense', 'adjustment') AND code IS NOT NULL AND btrim(code) <> '')
        OR (kind IN ('wallet', 'customer_ar', 'supplier_ap') AND code IS NULL)
    )
);

CREATE TABLE public.journal_entries (
    id uuid NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY NOT NULL,
    entry_type public.journal_entry_type NOT NULL,
    sale_id uuid,
    purchase_id uuid,
    credit_note_id uuid,
    purchase_return_id uuid,
    reverses_entry_id uuid,
    idempotency_scope uuid,
    idempotency_key text,
    idempotency_hash text,
    note text,
    created_by uuid NOT NULL,
    posted_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT journal_entries_pkey PRIMARY KEY (id),
    CONSTRAINT journal_entries_seq_key UNIQUE (seq),
    CONSTRAINT journal_entries_reverses_entry_id_key UNIQUE (reverses_entry_id),
    CONSTRAINT journal_entries_reverses_entry_id_fkey FOREIGN KEY (reverses_entry_id) REFERENCES public.journal_entries(id) ON DELETE RESTRICT,
    CONSTRAINT journal_entries_single_source CHECK (num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) <= 1),
    CONSTRAINT journal_entries_source_matches_type CHECK (
        (entry_type = 'sale_completion' AND sale_id IS NOT NULL)
        OR (entry_type = 'purchase_completion' AND purchase_id IS NOT NULL)
        OR (entry_type = 'credit_note' AND credit_note_id IS NOT NULL)
        OR (entry_type = 'purchase_return' AND purchase_return_id IS NOT NULL)
        OR (
            entry_type IN ('receipt', 'payment', 'credit_refund', 'expense', 'wallet_adjustment', 'reversal')
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0
        )
    ),
    CONSTRAINT journal_entries_reversal_link CHECK (
        (entry_type = 'reversal' AND reverses_entry_id IS NOT NULL)
        OR (entry_type <> 'reversal' AND reverses_entry_id IS NULL)
    ),
    CONSTRAINT journal_entries_not_self_reversal CHECK (
        reverses_entry_id IS NULL OR reverses_entry_id <> id
    ),
    CONSTRAINT journal_entries_idempotency_pair CHECK (
        (idempotency_key IS NULL AND idempotency_scope IS NULL AND idempotency_hash IS NULL)
        OR (idempotency_key IS NOT NULL AND btrim(idempotency_key) <> '' AND idempotency_scope IS NOT NULL)
    )
);

CREATE TABLE public.journal_lines (
    id uuid NOT NULL,
    entry_id uuid NOT NULL,
    line_no smallint NOT NULL,
    account_id uuid NOT NULL,
    line_kind public.journal_line_kind NOT NULL,
    debit numeric(14,2) DEFAULT 0 NOT NULL,
    credit numeric(14,2) DEFAULT 0 NOT NULL,
    payment_method_id uuid,
    counterpart_line_id uuid,
    CONSTRAINT journal_lines_pkey PRIMARY KEY (id),
    CONSTRAINT journal_lines_entry_line_no_key UNIQUE (entry_id, line_no),
    CONSTRAINT journal_lines_entry_id_fkey FOREIGN KEY (entry_id) REFERENCES public.journal_entries(id) ON DELETE RESTRICT,
    CONSTRAINT journal_lines_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.ledger_accounts(id) ON DELETE RESTRICT,
    CONSTRAINT journal_lines_counterpart_line_id_fkey FOREIGN KEY (counterpart_line_id) REFERENCES public.journal_lines(id) ON DELETE RESTRICT,
    CONSTRAINT journal_lines_line_no_positive CHECK (line_no >= 1),
    CONSTRAINT journal_lines_one_sided_positive CHECK (
        debit >= 0 AND credit >= 0
        AND ((debit > 0 AND credit = 0) OR (credit > 0 AND debit = 0))
    ),
    CONSTRAINT journal_lines_not_self_counterpart CHECK (
        counterpart_line_id IS NULL OR counterpart_line_id <> id
    )
);

CREATE TABLE public.ledger_allocations (
    id uuid NOT NULL,
    source_line_id uuid NOT NULL,
    target_line_id uuid NOT NULL,
    amount numeric(14,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT ledger_allocations_pkey PRIMARY KEY (id),
    CONSTRAINT ledger_allocations_source_target_key UNIQUE (source_line_id, target_line_id),
    CONSTRAINT ledger_allocations_source_line_id_fkey FOREIGN KEY (source_line_id) REFERENCES public.journal_lines(id) ON DELETE RESTRICT,
    CONSTRAINT ledger_allocations_target_line_id_fkey FOREIGN KEY (target_line_id) REFERENCES public.journal_lines(id) ON DELETE RESTRICT,
    CONSTRAINT ledger_allocations_amount_positive CHECK (amount > 0),
    CONSTRAINT ledger_allocations_not_self CHECK (source_line_id <> target_line_id)
);

-- ============================================================================
-- Unified operational payments: sequence & core tables
-- ============================================================================

CREATE SEQUENCE public.payments_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

CREATE TABLE public.payments (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    doc_number bigint DEFAULT nextval('public.payments_doc_number_seq'::regclass) NOT NULL,
    kind text NOT NULL,
    direction text NOT NULL,
    total numeric(14,2) NOT NULL,
    journal_entry_id uuid NOT NULL,
    customer_id uuid,
    supplier_id uuid,
    sale_id uuid,
    purchase_id uuid,
    credit_note_id uuid,
    purchase_return_id uuid,
    note text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT payments_pkey PRIMARY KEY (id),
    CONSTRAINT payments_doc_number_unique UNIQUE (doc_number),
    CONSTRAINT payments_journal_entry_id_unique UNIQUE (journal_entry_id),
    CONSTRAINT payments_journal_entry_id_fkey FOREIGN KEY (journal_entry_id) REFERENCES public.journal_entries(id) ON DELETE RESTRICT,
    CONSTRAINT payments_doc_number_positive CHECK ((doc_number > 0)),
    CONSTRAINT payments_kind_valid CHECK ((kind = ANY (ARRAY[
        'sale_payment'::text,
        'purchase_payment'::text,
        'customer_receipt'::text,
        'supplier_payment'::text,
        'credit_note_refund'::text,
        'purchase_return_refund'::text,
        'customer_credit_refund'::text,
        'supplier_credit_refund'::text
    ]))),
    CONSTRAINT payments_direction_valid CHECK ((direction = ANY (ARRAY['inflow'::text, 'outflow'::text]))),
    CONSTRAINT payments_total_positive CHECK ((total > (0)::numeric)),
    CONSTRAINT payments_note_not_blank CHECK (((note IS NULL) OR (btrim(note) <> ''::text))),
    CONSTRAINT payments_single_party CHECK (num_nonnulls(customer_id, supplier_id) <= 1),
    CONSTRAINT payments_single_document CHECK (num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) <= 1),
    CONSTRAINT payments_shape_matches_kind CHECK (
        (kind = 'sale_payment'::text AND direction = 'inflow'::text AND supplier_id IS NULL AND sale_id IS NOT NULL)
        OR (kind = 'purchase_payment'::text AND direction = 'outflow'::text AND supplier_id IS NOT NULL AND purchase_id IS NOT NULL)
        OR (kind = 'customer_receipt'::text AND direction = 'inflow'::text AND customer_id IS NOT NULL AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0)
        OR (kind = 'supplier_payment'::text AND direction = 'outflow'::text AND supplier_id IS NOT NULL AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0)
        OR (kind = 'credit_note_refund'::text AND direction = 'outflow'::text AND supplier_id IS NULL AND credit_note_id IS NOT NULL)
        OR (kind = 'purchase_return_refund'::text AND direction = 'inflow'::text AND supplier_id IS NOT NULL AND purchase_return_id IS NOT NULL)
        OR (kind = 'customer_credit_refund'::text AND direction = 'outflow'::text AND customer_id IS NOT NULL AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0)
        OR (kind = 'supplier_credit_refund'::text AND direction = 'inflow'::text AND supplier_id IS NOT NULL AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0)
    )
);

ALTER SEQUENCE public.payments_doc_number_seq OWNED BY public.payments.doc_number;

CREATE TABLE public.payment_tenders (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    payment_id uuid NOT NULL,
    line_no smallint NOT NULL,
    payment_method_id uuid NOT NULL,
    wallet_id uuid NOT NULL,
    amount numeric(14,2) NOT NULL,
    journal_line_id uuid NOT NULL,
    reference_number text,
    note text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT payment_tenders_pkey PRIMARY KEY (id),
    CONSTRAINT payment_tenders_payment_line_no_unique UNIQUE (payment_id, line_no),
    CONSTRAINT payment_tenders_journal_line_id_unique UNIQUE (journal_line_id),
    CONSTRAINT payment_tenders_payment_id_fkey FOREIGN KEY (payment_id) REFERENCES public.payments(id) ON DELETE RESTRICT,
    CONSTRAINT payment_tenders_journal_line_id_fkey FOREIGN KEY (journal_line_id) REFERENCES public.journal_lines(id) ON DELETE RESTRICT,
    CONSTRAINT payment_tenders_line_no_positive CHECK ((line_no > 0)),
    CONSTRAINT payment_tenders_amount_positive CHECK ((amount > (0)::numeric)),
    CONSTRAINT payment_tenders_reference_number_not_blank CHECK (((reference_number IS NULL) OR (btrim(reference_number) <> ''::text))),
    CONSTRAINT payment_tenders_note_not_blank CHECK (((note IS NULL) OR (btrim(note) <> ''::text)))
);

-- Name: app_settings app_settings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.app_settings
    ADD CONSTRAINT app_settings_pkey PRIMARY KEY (id);

--

-- Name: business_profile business_profile_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.business_profile
    ADD CONSTRAINT business_profile_pkey PRIMARY KEY (id);

--

-- Name: categories categories_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.categories
    ADD CONSTRAINT categories_pkey PRIMARY KEY (id);

--

-- Name: credit_note_items credit_note_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_note_items
    ADD CONSTRAINT credit_note_items_pkey PRIMARY KEY (id);

--

-- Name: credit_note_items credit_note_items_unique_sale_item; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_note_items
    ADD CONSTRAINT credit_note_items_unique_sale_item UNIQUE (credit_note_id, sale_item_id);

--

-- Name: credit_notes credit_notes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_notes
    ADD CONSTRAINT credit_notes_pkey PRIMARY KEY (id);

--

-- Name: credit_notes credit_notes_id_sale_id_unique; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_notes
    ADD CONSTRAINT credit_notes_id_sale_id_unique UNIQUE (id, sale_id);

--

-- Name: credit_notes credit_notes_doc_number_unique; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_notes
    ADD CONSTRAINT credit_notes_doc_number_unique UNIQUE (doc_number);

--

-- Name: customers customers_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.customers
    ADD CONSTRAINT customers_pkey PRIMARY KEY (id);

--

-- Name: login_attempts login_attempts_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.login_attempts
    ADD CONSTRAINT login_attempts_pkey PRIMARY KEY (username);

--

-- Name: payment_methods payment_methods_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.payment_methods
    ADD CONSTRAINT payment_methods_pkey PRIMARY KEY (id);

--

-- Name: product_groups product_groups_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_groups
    ADD CONSTRAINT product_groups_pkey PRIMARY KEY (id);

--

-- Name: product_supplier_costs product_supplier_costs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_supplier_costs
    ADD CONSTRAINT product_supplier_costs_pkey PRIMARY KEY (product_id, supplier_id);

--

-- Name: product_units product_units_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_units
    ADD CONSTRAINT product_units_pkey PRIMARY KEY (id);

--

-- Name: products products_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_pkey PRIMARY KEY (id);

--

-- Name: purchase_items purchase_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_items
    ADD CONSTRAINT purchase_items_pkey PRIMARY KEY (id);

--

-- Name: purchase_items purchase_items_unique_product; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_items
    ADD CONSTRAINT purchase_items_unique_product UNIQUE (purchase_id, product_id);

--

-- Name: purchase_items purchase_items_purchase_id_id_product_id_unique; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_items
    ADD CONSTRAINT purchase_items_purchase_id_id_product_id_unique UNIQUE (purchase_id, id, product_id);

--

-- Name: purchase_return_items purchase_return_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_return_items
    ADD CONSTRAINT purchase_return_items_pkey PRIMARY KEY (id);

--

-- Name: purchase_return_items purchase_return_items_unique_product; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_return_items
    ADD CONSTRAINT purchase_return_items_unique_purchase_item UNIQUE (purchase_return_id, purchase_item_id);

--

-- Name: purchase_returns purchase_returns_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_returns
    ADD CONSTRAINT purchase_returns_pkey PRIMARY KEY (id);

--

-- Name: purchase_returns purchase_returns_id_purchase_id_unique; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_returns
    ADD CONSTRAINT purchase_returns_id_purchase_id_unique UNIQUE (id, purchase_id);

--

-- Name: purchase_returns purchase_returns_doc_number_unique; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_returns
    ADD CONSTRAINT purchase_returns_doc_number_unique UNIQUE (doc_number);

--

-- Name: purchases purchases_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchases
    ADD CONSTRAINT purchases_pkey PRIMARY KEY (id);

--

-- Name: sale_items sale_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sale_items
    ADD CONSTRAINT sale_items_pkey PRIMARY KEY (id);

--

-- Name: sale_items sale_items_unique_product; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sale_items
    ADD CONSTRAINT sale_items_unique_product UNIQUE (sale_id, product_id);

--

-- Name: sale_items sale_items_sale_id_id_product_id_unique; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sale_items
    ADD CONSTRAINT sale_items_sale_id_id_product_id_unique UNIQUE (sale_id, id, product_id);

--

-- Name: sales sales_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sales
    ADD CONSTRAINT sales_pkey PRIMARY KEY (id);

--

-- Name: sessions sessions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sessions
    ADD CONSTRAINT sessions_pkey PRIMARY KEY (token_hash);

--

-- Name: stock_movements stock_movements_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_pkey PRIMARY KEY (id);

--

-- Name: suppliers suppliers_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.suppliers
    ADD CONSTRAINT suppliers_pkey PRIMARY KEY (id);

--

-- Name: users users_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_pkey PRIMARY KEY (id);

--

-- Name: wallets wallets_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.wallets
    ADD CONSTRAINT wallets_pkey PRIMARY KEY (id);

--

-- Name: credit_note_items credit_note_items_credit_note_sale_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_note_items
    ADD CONSTRAINT credit_note_items_credit_note_sale_fkey FOREIGN KEY (credit_note_id, sale_id) REFERENCES public.credit_notes(id, sale_id) ON DELETE RESTRICT;

--

-- Name: credit_note_items credit_note_items_sale_item_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_note_items
    ADD CONSTRAINT credit_note_items_sale_item_fkey FOREIGN KEY (sale_id, sale_item_id, product_id) REFERENCES public.sale_items(sale_id, id, product_id) ON DELETE RESTRICT;

--

-- Name: credit_note_items credit_note_items_product_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_note_items
    ADD CONSTRAINT credit_note_items_product_id_fkey FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

--

-- Name: credit_notes credit_notes_sale_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_notes
    ADD CONSTRAINT credit_notes_sale_id_fkey FOREIGN KEY (sale_id) REFERENCES public.sales(id) ON DELETE RESTRICT;

--

-- Name: payment_methods payment_methods_wallet_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.payment_methods
    ADD CONSTRAINT payment_methods_wallet_id_fkey FOREIGN KEY (wallet_id) REFERENCES public.wallets(id) ON DELETE RESTRICT;

--

-- Name: product_supplier_costs product_supplier_costs_last_purchase_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_supplier_costs
    ADD CONSTRAINT product_supplier_costs_last_purchase_id_fkey FOREIGN KEY (last_purchase_id) REFERENCES public.purchases(id) ON DELETE RESTRICT;

--

-- Name: product_supplier_costs product_supplier_costs_product_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_supplier_costs
    ADD CONSTRAINT product_supplier_costs_product_id_fkey FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

--

-- Name: product_supplier_costs product_supplier_costs_supplier_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_supplier_costs
    ADD CONSTRAINT product_supplier_costs_supplier_id_fkey FOREIGN KEY (supplier_id) REFERENCES public.suppliers(id) ON DELETE RESTRICT;

--

-- Name: products products_category_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_category_id_fkey FOREIGN KEY (category_id) REFERENCES public.categories(id) ON DELETE RESTRICT;

--

-- Name: products products_group_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_group_id_fkey FOREIGN KEY (group_id) REFERENCES public.product_groups(id) ON DELETE RESTRICT;

--

-- Name: products products_unit_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_unit_id_fkey FOREIGN KEY (unit_id) REFERENCES public.product_units(id) ON DELETE RESTRICT;

--

-- Name: purchase_items purchase_items_product_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_items
    ADD CONSTRAINT purchase_items_product_id_fkey FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

--

-- Name: purchase_items purchase_items_purchase_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_items
    ADD CONSTRAINT purchase_items_purchase_id_fkey FOREIGN KEY (purchase_id) REFERENCES public.purchases(id) ON DELETE CASCADE;

--

-- Name: purchase_return_items purchase_return_items_product_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_return_items
    ADD CONSTRAINT purchase_return_items_product_id_fkey FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

--

-- Name: purchase_return_items purchase_return_items_purchase_return_purchase_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_return_items
    ADD CONSTRAINT purchase_return_items_purchase_return_purchase_fkey FOREIGN KEY (purchase_return_id, purchase_id) REFERENCES public.purchase_returns(id, purchase_id) ON DELETE RESTRICT;

--

-- Name: purchase_return_items purchase_return_items_purchase_item_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_return_items
    ADD CONSTRAINT purchase_return_items_purchase_item_fkey FOREIGN KEY (purchase_id, purchase_item_id, product_id) REFERENCES public.purchase_items(purchase_id, id, product_id) ON DELETE RESTRICT;

--

-- Name: purchase_returns purchase_returns_purchase_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_returns
    ADD CONSTRAINT purchase_returns_purchase_id_fkey FOREIGN KEY (purchase_id) REFERENCES public.purchases(id) ON DELETE RESTRICT;

--

-- Name: purchases purchases_supplier_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchases
    ADD CONSTRAINT purchases_supplier_id_fkey FOREIGN KEY (supplier_id) REFERENCES public.suppliers(id) ON DELETE RESTRICT;

--

-- Name: sale_items sale_items_product_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sale_items
    ADD CONSTRAINT sale_items_product_id_fkey FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

--

-- Name: sale_items sale_items_sale_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sale_items
    ADD CONSTRAINT sale_items_sale_id_fkey FOREIGN KEY (sale_id) REFERENCES public.sales(id) ON DELETE CASCADE;

--

-- Name: sales sales_customer_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sales
    ADD CONSTRAINT sales_customer_id_fkey FOREIGN KEY (customer_id) REFERENCES public.customers(id) ON DELETE RESTRICT;

--

-- Name: sessions sessions_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sessions
    ADD CONSTRAINT sessions_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--

-- Name: stock_movements stock_movements_product_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_product_id_fkey FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

--

-- Name: stock_movements stock_movements_sale_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_sale_id_fkey FOREIGN KEY (sale_id) REFERENCES public.sales(id) ON DELETE RESTRICT;

--

-- Name: stock_movements stock_movements_purchase_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_purchase_id_fkey FOREIGN KEY (purchase_id) REFERENCES public.purchases(id) ON DELETE RESTRICT;

--

-- Name: stock_movements stock_movements_credit_note_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_credit_note_id_fkey FOREIGN KEY (credit_note_id) REFERENCES public.credit_notes(id) ON DELETE RESTRICT;

--

-- Name: stock_movements stock_movements_purchase_return_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_purchase_return_id_fkey FOREIGN KEY (purchase_return_id) REFERENCES public.purchase_returns(id) ON DELETE RESTRICT;

--

-- Name: credit_notes credit_notes_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.credit_notes
    ADD CONSTRAINT credit_notes_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: journal_entries journal_entries_sale_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_sale_id_fkey FOREIGN KEY (sale_id) REFERENCES public.sales(id) ON DELETE RESTRICT;

--

-- Name: journal_entries journal_entries_purchase_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_purchase_id_fkey FOREIGN KEY (purchase_id) REFERENCES public.purchases(id) ON DELETE RESTRICT;

--

-- Name: journal_entries journal_entries_credit_note_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_credit_note_id_fkey FOREIGN KEY (credit_note_id) REFERENCES public.credit_notes(id) ON DELETE RESTRICT;

--

-- Name: journal_entries journal_entries_purchase_return_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_purchase_return_id_fkey FOREIGN KEY (purchase_return_id) REFERENCES public.purchase_returns(id) ON DELETE RESTRICT;

--

-- Name: journal_entries journal_entries_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: purchase_returns purchase_returns_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchase_returns
    ADD CONSTRAINT purchase_returns_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: purchases purchases_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchases
    ADD CONSTRAINT purchases_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: purchases purchases_completed_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purchases
    ADD CONSTRAINT purchases_completed_by_fkey FOREIGN KEY (completed_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: sales sales_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sales
    ADD CONSTRAINT sales_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: sales sales_completed_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sales
    ADD CONSTRAINT sales_completed_by_fkey FOREIGN KEY (completed_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: stock_movements stock_movements_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

--

-- Name: categories_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX categories_name_trgm_idx ON public.categories USING gin (name public.gin_trgm_ops);

--

-- Name: categories_name_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX categories_name_unique ON public.categories USING btree (lower(btrim(name)));

--

-- Name: credit_note_items_product_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX credit_note_items_product_idx ON public.credit_note_items USING btree (product_id);

--

-- Name: credit_note_items credit_note_items_sale_item_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX credit_note_items_sale_item_idx ON public.credit_note_items USING btree (sale_item_id);

--

-- Name: credit_notes_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX credit_notes_created_at_idx ON public.credit_notes USING btree (created_at DESC);

--

-- Name: credit_notes_sale_idempotency_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX credit_notes_sale_idempotency_key_unique ON public.credit_notes USING btree (sale_id, idempotency_key) WHERE (idempotency_key IS NOT NULL);

--

-- Name: credit_notes_sale_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX credit_notes_sale_idx ON public.credit_notes USING btree (sale_id);

--

-- Name: customers_active_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customers_active_idx ON public.customers USING btree (is_active);

--

-- Name: customers_name_lower_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customers_name_lower_idx ON public.customers USING btree (lower(name));

--

-- Name: customers_tax_id_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX customers_tax_id_unique ON public.customers USING btree (upper(tax_id)) WHERE (tax_id IS NOT NULL);

--

-- Name: login_attempts_updated_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX login_attempts_updated_at_idx ON public.login_attempts USING btree (updated_at);

--

-- Name: payment_methods_name_lower_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX payment_methods_name_lower_unique ON public.payment_methods USING btree (lower(name));

--

-- Name: payment_methods_wallet_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX payment_methods_wallet_idx ON public.payment_methods USING btree (wallet_id);

--

-- Name: product_groups_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX product_groups_name_trgm_idx ON public.product_groups USING gin (name public.gin_trgm_ops);

--

-- Name: product_supplier_costs_supplier_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX product_supplier_costs_supplier_id_idx ON public.product_supplier_costs USING btree (supplier_id, product_id);

--

-- Name: product_units_code_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX product_units_code_unique ON public.product_units USING btree (lower(code));

--

-- Name: product_units_name_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX product_units_name_unique ON public.product_units USING btree (lower(name));

--

-- Name: products_barcode_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_barcode_trgm_idx ON public.products USING gin (barcode public.gin_trgm_ops) WHERE (barcode IS NOT NULL);

--

-- Name: products_barcode_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX products_barcode_unique ON public.products USING btree (barcode) WHERE (barcode IS NOT NULL);

--

-- Name: products_category_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_category_id_idx ON public.products USING btree (category_id) WHERE (category_id IS NOT NULL);

--

-- Name: products_group_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_group_id_idx ON public.products USING btree (group_id) WHERE (group_id IS NOT NULL);

--

-- Name: products_kind_active_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_kind_active_idx ON public.products USING btree (kind, is_active);

--

-- Name: products_name_lower_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_name_lower_idx ON public.products USING btree (lower(name));

--

-- Name: products_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_name_trgm_idx ON public.products USING gin (name public.gin_trgm_ops);

--

-- Name: products_sku_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_sku_trgm_idx ON public.products USING gin (sku public.gin_trgm_ops) WHERE (sku IS NOT NULL);

--

-- Name: products_sku_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX products_sku_unique ON public.products USING btree (sku) WHERE (sku IS NOT NULL);

--

-- Name: purchase_items_product_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_items_product_id_idx ON public.purchase_items USING btree (product_id);

--

-- Name: purchase_return_items_product_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_return_items_product_idx ON public.purchase_return_items USING btree (product_id);

--

-- Name: purchase_return_items purchase_return_items_purchase_item_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_return_items_purchase_item_idx ON public.purchase_return_items USING btree (purchase_item_id);

--

-- Name: purchase_returns_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_returns_created_at_idx ON public.purchase_returns USING btree (created_at DESC, id DESC);

--

-- Name: purchase_returns_purchase_idempotency_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX purchase_returns_purchase_idempotency_key_unique ON public.purchase_returns USING btree (purchase_id, idempotency_key) WHERE (idempotency_key IS NOT NULL);

--

-- Name: purchase_returns_purchase_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_returns_purchase_idx ON public.purchase_returns USING btree (purchase_id);

--

-- Name: purchases_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_created_at_idx ON public.purchases USING btree (created_at DESC, id DESC);

--

-- Name: purchases_created_by_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_created_by_idx ON public.purchases USING btree (created_by);

--

-- Name: purchases_doc_number_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX purchases_doc_number_unique ON public.purchases USING btree (doc_number) WHERE (doc_number IS NOT NULL);

--

-- Name: purchases_due_date_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_due_date_idx ON public.purchases USING btree (due_date) WHERE (due_date IS NOT NULL);

--

-- Name: purchases_external_reference_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_external_reference_trgm_idx ON public.purchases USING gin (external_reference public.gin_trgm_ops) WHERE (external_reference IS NOT NULL);

--

-- Name: purchases_idempotency_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX purchases_idempotency_key_unique ON public.purchases USING btree (idempotency_key) WHERE (idempotency_key IS NOT NULL);

--

-- Name: purchases_one_open_draft_per_user_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX purchases_one_open_draft_per_user_idx ON public.purchases USING btree (created_by) WHERE (status = 'draft'::text);

--

-- Name: purchases_status_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_status_idx ON public.purchases USING btree (status);

--

-- Name: purchases_supplier_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_supplier_id_idx ON public.purchases USING btree (supplier_id) WHERE (supplier_id IS NOT NULL);

--

-- Name: purchases_supplier_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_supplier_name_trgm_idx ON public.purchases USING gin (supplier_name public.gin_trgm_ops) WHERE (supplier_name IS NOT NULL);

--

-- Name: sale_items_product_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sale_items_product_id_idx ON public.sale_items USING btree (product_id);

--

-- Name: sales_completed_at_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_completed_at_id_idx ON public.sales USING btree (completed_at DESC, id DESC) WHERE (status = 'completed'::text);

--

-- Name: sales_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_created_at_idx ON public.sales USING btree (created_at DESC);

--

-- Name: sales_created_by_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_created_by_idx ON public.sales USING btree (created_by);

--

-- Name: sales_customer_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_customer_id_idx ON public.sales USING btree (customer_id) WHERE (customer_id IS NOT NULL);

--

-- Name: sales_doc_number_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX sales_doc_number_unique ON public.sales USING btree (doc_number) WHERE (doc_number IS NOT NULL);

--

-- Name: sales_due_date_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_due_date_idx ON public.sales USING btree (due_date) WHERE (due_date IS NOT NULL);

--

-- Name: sales_idempotency_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX sales_idempotency_key_unique ON public.sales USING btree (idempotency_key) WHERE (idempotency_key IS NOT NULL);

--

-- Name: sales_one_open_draft_per_user_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX sales_one_open_draft_per_user_idx ON public.sales USING btree (created_by) WHERE (status = 'draft'::text);

--

-- Name: sales_status_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_status_idx ON public.sales USING btree (status);

--

-- Name: sessions_expires_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sessions_expires_at_idx ON public.sessions USING btree (expires_at);

--

-- Name: sessions_user_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sessions_user_id_idx ON public.sessions USING btree (user_id);

--

-- Name: stock_movements_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_created_at_idx ON public.stock_movements USING btree (created_at DESC);

--

-- Name: stock_movements_product_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_product_idx ON public.stock_movements USING btree (product_id, created_at DESC);

--

-- Name: stock_movements_sale_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_sale_id_idx ON public.stock_movements USING btree (sale_id) WHERE (sale_id IS NOT NULL);

--

-- Name: stock_movements_purchase_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_purchase_id_idx ON public.stock_movements USING btree (purchase_id) WHERE (purchase_id IS NOT NULL);

--

-- Name: stock_movements_credit_note_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_credit_note_id_idx ON public.stock_movements USING btree (credit_note_id) WHERE (credit_note_id IS NOT NULL);

--

-- Name: stock_movements_purchase_return_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_purchase_return_id_idx ON public.stock_movements USING btree (purchase_return_id) WHERE (purchase_return_id IS NOT NULL);

--

-- Name: suppliers_active_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_active_idx ON public.suppliers USING btree (is_active);

--

-- Name: suppliers_name_lower_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_name_lower_idx ON public.suppliers USING btree (lower(name));

--

-- Name: suppliers_name_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_name_trgm_idx ON public.suppliers USING gin (name public.gin_trgm_ops);

--

-- Name: suppliers_tax_id_trgm_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_tax_id_trgm_idx ON public.suppliers USING gin (tax_id public.gin_trgm_ops) WHERE (tax_id IS NOT NULL);

--

-- Name: suppliers_tax_id_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX suppliers_tax_id_unique ON public.suppliers USING btree (upper(tax_id)) WHERE (tax_id IS NOT NULL);

--

-- Name: users_email_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX users_email_unique ON public.users USING btree (email) WHERE (email IS NOT NULL);

--

-- Name: users_username_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX users_username_unique ON public.users USING btree (username);

--

-- Name: wallets_name_lower_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX wallets_name_lower_unique ON public.wallets USING btree (lower(name));

--

-- ============================================================================
-- Unified double-entry sub-ledger: FKs, unique constraints, indexes & views
-- ============================================================================

ALTER TABLE ONLY public.journal_lines
    ADD CONSTRAINT journal_lines_payment_method_id_fkey
    FOREIGN KEY (payment_method_id) REFERENCES public.payment_methods(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.wallets
    ADD CONSTRAINT wallets_ledger_account_id_key UNIQUE (ledger_account_id);
ALTER TABLE ONLY public.wallets
    ADD CONSTRAINT wallets_ledger_account_id_fkey
    FOREIGN KEY (ledger_account_id) REFERENCES public.ledger_accounts(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.customers
    ADD CONSTRAINT customers_ledger_account_id_key UNIQUE (ledger_account_id);
ALTER TABLE ONLY public.customers
    ADD CONSTRAINT customers_ledger_account_id_fkey
    FOREIGN KEY (ledger_account_id) REFERENCES public.ledger_accounts(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.suppliers
    ADD CONSTRAINT suppliers_ledger_account_id_key UNIQUE (ledger_account_id);
ALTER TABLE ONLY public.suppliers
    ADD CONSTRAINT suppliers_ledger_account_id_fkey
    FOREIGN KEY (ledger_account_id) REFERENCES public.ledger_accounts(id) ON DELETE RESTRICT;

CREATE UNIQUE INDEX journal_entries_one_per_sale
    ON public.journal_entries USING btree (sale_id)
    WHERE (sale_id IS NOT NULL);

CREATE UNIQUE INDEX journal_entries_one_per_purchase
    ON public.journal_entries USING btree (purchase_id)
    WHERE (purchase_id IS NOT NULL);

CREATE UNIQUE INDEX journal_entries_one_per_credit_note
    ON public.journal_entries USING btree (credit_note_id)
    WHERE (credit_note_id IS NOT NULL);

CREATE UNIQUE INDEX journal_entries_one_per_purchase_return
    ON public.journal_entries USING btree (purchase_return_id)
    WHERE (purchase_return_id IS NOT NULL);

CREATE UNIQUE INDEX journal_entries_idempotency_uniq
    ON public.journal_entries (idempotency_scope, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE INDEX journal_entries_posted_at_seq_idx
    ON public.journal_entries (posted_at DESC, seq DESC);

CREATE UNIQUE INDEX journal_lines_one_ar_ap_per_cash_leg
    ON public.journal_lines (counterpart_line_id)
    WHERE counterpart_line_id IS NOT NULL AND line_kind <> 'reversal_leg';

CREATE UNIQUE INDEX journal_lines_one_reversal_per_line
    ON public.journal_lines (counterpart_line_id)
    WHERE counterpart_line_id IS NOT NULL AND line_kind = 'reversal_leg';

CREATE INDEX journal_lines_account_entry_idx
    ON public.journal_lines (account_id, entry_id, line_no);

CREATE INDEX journal_lines_entry_id_idx
    ON public.journal_lines (entry_id);

CREATE INDEX journal_lines_payment_method_id_idx
    ON public.journal_lines (payment_method_id)
    WHERE payment_method_id IS NOT NULL;

CREATE INDEX ledger_allocations_source_idx
    ON public.ledger_allocations (source_line_id);

CREATE INDEX ledger_allocations_target_idx
    ON public.ledger_allocations (target_line_id);

-- ============================================================================
-- Unified operational payments: FKs & indexes
-- ============================================================================

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_customer_id_fkey
    FOREIGN KEY (customer_id) REFERENCES public.customers(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_supplier_id_fkey
    FOREIGN KEY (supplier_id) REFERENCES public.suppliers(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_sale_id_fkey
    FOREIGN KEY (sale_id) REFERENCES public.sales(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_purchase_id_fkey
    FOREIGN KEY (purchase_id) REFERENCES public.purchases(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_credit_note_id_fkey
    FOREIGN KEY (credit_note_id) REFERENCES public.credit_notes(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_purchase_return_id_fkey
    FOREIGN KEY (purchase_return_id) REFERENCES public.purchase_returns(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_created_by_fkey
    FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payment_tenders
    ADD CONSTRAINT payment_tenders_payment_method_id_fkey
    FOREIGN KEY (payment_method_id) REFERENCES public.payment_methods(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payment_tenders
    ADD CONSTRAINT payment_tenders_wallet_id_fkey
    FOREIGN KEY (wallet_id) REFERENCES public.wallets(id) ON DELETE RESTRICT;

CREATE INDEX payments_created_at_id_idx
    ON public.payments USING btree (created_at DESC, id DESC);

CREATE INDEX payments_kind_created_at_idx
    ON public.payments USING btree (kind, created_at DESC);

CREATE INDEX payments_customer_id_idx
    ON public.payments USING btree (customer_id, created_at DESC)
    WHERE (customer_id IS NOT NULL);

CREATE INDEX payments_supplier_id_idx
    ON public.payments USING btree (supplier_id, created_at DESC)
    WHERE (supplier_id IS NOT NULL);

CREATE UNIQUE INDEX payments_one_per_sale
    ON public.payments USING btree (sale_id)
    WHERE (sale_id IS NOT NULL);

CREATE UNIQUE INDEX payments_one_per_purchase
    ON public.payments USING btree (purchase_id)
    WHERE (purchase_id IS NOT NULL);

CREATE UNIQUE INDEX payments_one_per_credit_note
    ON public.payments USING btree (credit_note_id)
    WHERE (credit_note_id IS NOT NULL);

CREATE UNIQUE INDEX payments_one_per_purchase_return
    ON public.payments USING btree (purchase_return_id)
    WHERE (purchase_return_id IS NOT NULL);

CREATE INDEX payment_tenders_wallet_id_idx
    ON public.payment_tenders USING btree (wallet_id, created_at DESC);

CREATE INDEX payment_tenders_payment_method_id_idx
    ON public.payment_tenders USING btree (payment_method_id);

-- Single-source derived wallet balances: debit = inflow, credit = outflow.
CREATE VIEW public.ledger_wallet_balances AS
SELECT
    w.id AS wallet_id,
    w.ledger_account_id AS account_id,
    COALESCE(SUM(jl.debit - jl.credit), 0)::numeric(14,2) AS balance
FROM public.wallets w
LEFT JOIN public.journal_lines jl ON jl.account_id = w.ledger_account_id
GROUP BY w.id, w.ledger_account_id;

-- Single-source derived AR/AP balances shared across customers, suppliers,
-- account statements, receivables, payables, and affordability gates.
CREATE VIEW public.ledger_party_balances AS
SELECT
    la.id AS account_id,
    la.kind AS account_kind,
    COALESCE(l.balance, 0)::numeric(14,2) AS balance,
    COALESCE(l.charged, 0)::numeric(14,2) AS charged_total,
    COALESCE(l.credited, 0)::numeric(14,2) AS credited_total,
    (COALESCE(l.charged, 0) - COALESCE(t.allocated_to_charges, 0))::numeric(14,2) AS outstanding_total,
    (COALESCE(l.credited, 0) - COALESCE(s.allocated_from_sources, 0))::numeric(14,2) AS available_credit
FROM public.ledger_accounts la
LEFT JOIN LATERAL (
    SELECT
        SUM(
            CASE
                WHEN la.normal_side = 'debit' THEN jl.debit - jl.credit
                ELSE jl.credit - jl.debit
            END
        ) AS balance,
        SUM(
            CASE
                WHEN jl.line_kind = 'charge'
                 AND NOT EXISTS (
                     SELECT 1
                     FROM public.journal_entries rev
                     WHERE rev.reverses_entry_id = jl.entry_id
                 )
                THEN jl.debit + jl.credit
                ELSE 0
            END
        ) AS charged,
        SUM(
            CASE
                WHEN jl.line_kind IN ('payment', 'return_credit')
                 AND NOT EXISTS (
                     SELECT 1
                     FROM public.journal_entries rev
                     WHERE rev.reverses_entry_id = jl.entry_id
                 )
                THEN jl.debit + jl.credit
                ELSE 0
            END
        ) AS credited
    FROM public.journal_lines jl
    WHERE jl.account_id = la.id
) l ON TRUE
LEFT JOIN LATERAL (
    SELECT SUM(a.amount) AS allocated_to_charges
    FROM public.ledger_allocations a
    JOIN public.journal_lines src ON src.id = a.source_line_id
    JOIN public.journal_lines tgt ON tgt.id = a.target_line_id
    WHERE tgt.account_id = la.id
      AND tgt.line_kind = 'charge'
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = src.entry_id
      )
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = tgt.entry_id
      )
) t ON TRUE
LEFT JOIN LATERAL (
    SELECT SUM(a.amount) AS allocated_from_sources
    FROM public.ledger_allocations a
    JOIN public.journal_lines src ON src.id = a.source_line_id
    JOIN public.journal_lines tgt ON tgt.id = a.target_line_id
    WHERE src.account_id = la.id
      AND src.line_kind IN ('payment', 'return_credit')
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = src.entry_id
      )
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = tgt.entry_id
      )
) s ON TRUE
WHERE la.kind IN ('customer_ar', 'supplier_ap');

-- Name: app_settings app_settings_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER app_settings_set_updated_at BEFORE UPDATE ON public.app_settings FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: business_profile business_profile_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER business_profile_set_updated_at BEFORE UPDATE ON public.business_profile FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: categories categories_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER categories_set_updated_at BEFORE UPDATE ON public.categories FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: credit_note_items credit_note_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER credit_note_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.credit_note_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--

-- Name: credit_note_items credit_note_items_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER credit_note_items_no_update BEFORE DELETE OR UPDATE ON public.credit_note_items FOR EACH ROW EXECUTE FUNCTION public.credit_notes_are_append_only();

--

-- Name: credit_notes credit_notes_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER credit_notes_no_update BEFORE DELETE OR UPDATE ON public.credit_notes FOR EACH ROW EXECUTE FUNCTION public.credit_notes_are_append_only();

--

-- Name: customers customers_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER customers_set_updated_at BEFORE UPDATE ON public.customers FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: payment_methods payment_methods_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER payment_methods_set_updated_at BEFORE UPDATE ON public.payment_methods FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: product_groups product_groups_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER product_groups_set_updated_at BEFORE UPDATE ON public.product_groups FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: product_supplier_costs product_supplier_costs_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER product_supplier_costs_set_updated_at BEFORE UPDATE ON public.product_supplier_costs FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: product_units product_units_keep_their_identity; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER product_units_keep_their_identity BEFORE DELETE OR UPDATE ON public.product_units FOR EACH ROW EXECUTE FUNCTION public.product_units_keep_their_identity();

--

-- Name: product_units product_units_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER product_units_set_updated_at BEFORE UPDATE ON public.product_units FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: products products_are_consistent_with_their_unit; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER products_are_consistent_with_their_unit BEFORE INSERT OR UPDATE ON public.products FOR EACH ROW EXECUTE FUNCTION public.products_are_consistent_with_their_unit();

--

-- Name: products products_keep_their_quantity_history_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER products_keep_their_quantity_history_valid BEFORE UPDATE ON public.products FOR EACH ROW WHEN (((old.kind IS DISTINCT FROM new.kind) OR (old.unit_id IS DISTINCT FROM new.unit_id))) EXECUTE FUNCTION public.products_keep_their_quantity_history_valid();

--

-- Name: products products_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER products_set_updated_at BEFORE UPDATE ON public.products FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: purchase_items purchase_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.purchase_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--

-- Name: purchase_items purchase_items_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_items_prevent_closed_mutation BEFORE INSERT OR DELETE OR UPDATE ON public.purchase_items FOR EACH ROW EXECUTE FUNCTION public.purchase_items_closed_purchase_are_immutable();

--

-- Name: purchase_return_items purchase_return_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_return_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.purchase_return_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--

-- Name: purchase_return_items purchase_return_items_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_return_items_no_update BEFORE DELETE OR UPDATE ON public.purchase_return_items FOR EACH ROW EXECUTE FUNCTION public.purchase_returns_are_append_only();

--

-- Name: purchase_returns purchase_returns_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_returns_no_update BEFORE DELETE OR UPDATE ON public.purchase_returns FOR EACH ROW EXECUTE FUNCTION public.purchase_returns_are_append_only();

--

-- Name: purchases purchases_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchases_prevent_closed_mutation BEFORE DELETE OR UPDATE ON public.purchases FOR EACH ROW EXECUTE FUNCTION public.purchases_closed_are_immutable();

--

-- Name: purchases purchases_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchases_set_updated_at BEFORE UPDATE ON public.purchases FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: sale_items sale_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sale_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.sale_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--

-- Name: sale_items sale_items_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sale_items_prevent_closed_mutation BEFORE INSERT OR DELETE OR UPDATE ON public.sale_items FOR EACH ROW EXECUTE FUNCTION public.sale_items_closed_sale_are_immutable();

--

-- Name: sales sales_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sales_prevent_closed_mutation BEFORE DELETE OR UPDATE ON public.sales FOR EACH ROW EXECUTE FUNCTION public.sales_closed_are_immutable();

--

-- Name: sales sales_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sales_set_updated_at BEFORE UPDATE ON public.sales FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: stock_movements stock_movements_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER stock_movements_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.stock_movements FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--

-- Name: stock_movements stock_movements_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER stock_movements_no_update BEFORE DELETE OR UPDATE ON public.stock_movements FOR EACH ROW EXECUTE FUNCTION public.stock_movements_are_append_only();

--

-- Name: suppliers suppliers_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER suppliers_set_updated_at BEFORE UPDATE ON public.suppliers FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: users users_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER users_set_updated_at BEFORE UPDATE ON public.users FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- Name: wallets wallets_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER wallets_set_updated_at BEFORE UPDATE ON public.wallets FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--

-- ============================================================================
-- Unified double-entry sub-ledger: immutability & invariant triggers
-- ============================================================================

CREATE FUNCTION public.ledger_is_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a reversal or compensating entry instead of rewriting history', TG_TABLE_NAME;
END;
$$;

CREATE FUNCTION public.entity_ledger_account_matches_kind() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    expected_kind public.ledger_account_kind := TG_ARGV[0]::public.ledger_account_kind;
    actual_kind public.ledger_account_kind;
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.ledger_account_id IS DISTINCT FROM OLD.ledger_account_id THEN
        RAISE EXCEPTION '% ledger_account_id is immutable once assigned', TG_TABLE_NAME;
    END IF;

    SELECT kind INTO actual_kind
    FROM public.ledger_accounts
    WHERE id = NEW.ledger_account_id;

    IF actual_kind IS NULL OR actual_kind <> expected_kind THEN
        RAISE EXCEPTION '% ledger_account_id must reference a % account (got %)', TG_TABLE_NAME, expected_kind, actual_kind;
    END IF;

    RETURN NEW;
END;
$$;

CREATE FUNCTION public.journal_entries_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_target_entry_type public.journal_entry_type;
BEGIN
    IF NEW.entry_type = 'reversal' AND NEW.reverses_entry_id IS NOT NULL THEN
        SELECT entry_type
        INTO v_target_entry_type
        FROM public.journal_entries
        WHERE id = NEW.reverses_entry_id;

        IF FOUND AND v_target_entry_type = 'reversal' THEN
            RAISE EXCEPTION 'reversal entry % cannot reverse another reversal entry %',
                NEW.id, NEW.reverses_entry_id;
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE FUNCTION public.journal_lines_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_entry_type public.journal_entry_type;
    v_reverses_entry_id uuid;
    v_acct_kind public.ledger_account_kind;
    v_cp record;
    v_cp_entry_id uuid;
    v_pm_wallet_account_id uuid;
BEGIN
    SELECT entry_type, reverses_entry_id
    INTO v_entry_type, v_reverses_entry_id
    FROM public.journal_entries
    WHERE id = NEW.entry_id;

    SELECT kind INTO v_acct_kind
    FROM public.ledger_accounts
    WHERE id = NEW.account_id;

    IF v_entry_type = 'reversal' THEN
        IF NEW.line_kind <> 'reversal_leg' THEN
            RAISE EXCEPTION 'reversal journal entries must use line_kind = reversal_leg';
        END IF;
        IF NEW.counterpart_line_id IS NOT NULL THEN
            SELECT jl.entry_id
            INTO v_cp_entry_id
            FROM public.journal_lines jl
            WHERE jl.id = NEW.counterpart_line_id;

            IF v_cp_entry_id IS DISTINCT FROM v_reverses_entry_id THEN
                RAISE EXCEPTION 'reversal_leg counterpart_line_id must belong to reversed journal entry %',
                    v_reverses_entry_id;
            END IF;
        END IF;
        RETURN NEW;
    END IF;

    IF NEW.line_kind = 'reversal_leg' THEN
        RAISE EXCEPTION 'line_kind = reversal_leg is only valid on reversal journal entries';
    END IF;

    CASE v_acct_kind
        WHEN 'wallet' THEN
            IF NEW.line_kind <> 'cash_leg' THEN
                RAISE EXCEPTION 'wallet accounts only accept line_kind = cash_leg (got %)', NEW.line_kind;
            END IF;
            IF NEW.counterpart_line_id IS NOT NULL THEN
                RAISE EXCEPTION 'cash_leg lines cannot set counterpart_line_id';
            END IF;
            IF v_entry_type IN (
                'sale_completion', 'purchase_completion', 'receipt', 'payment',
                'credit_note', 'purchase_return', 'credit_refund'
            ) THEN
                IF NEW.payment_method_id IS NULL THEN
                    RAISE EXCEPTION 'wallet cash_leg for % requires payment_method_id', v_entry_type;
                END IF;
            END IF;
            IF NEW.payment_method_id IS NOT NULL THEN
                SELECT w.ledger_account_id INTO v_pm_wallet_account_id
                FROM public.payment_methods pm
                JOIN public.wallets w ON w.id = pm.wallet_id
                WHERE pm.id = NEW.payment_method_id;

                IF v_pm_wallet_account_id IS DISTINCT FROM NEW.account_id THEN
                    RAISE EXCEPTION 'payment_method_id % does not belong to wallet account %', NEW.payment_method_id, NEW.account_id;
                END IF;
            END IF;

        WHEN 'customer_ar' THEN
            IF NEW.payment_method_id IS NOT NULL THEN
                RAISE EXCEPTION 'customer_ar lines must not set payment_method_id';
            END IF;
            IF NEW.line_kind IN ('charge', 'return_refund', 'credit_refund') THEN
                IF NEW.debit <= 0 THEN
                    RAISE EXCEPTION 'customer_ar % line must post to debit', NEW.line_kind;
                END IF;
            ELSIF NEW.line_kind IN ('payment', 'return_credit') THEN
                IF NEW.credit <= 0 THEN
                    RAISE EXCEPTION 'customer_ar % line must post to credit', NEW.line_kind;
                END IF;
            ELSE
                RAISE EXCEPTION 'invalid line_kind % for customer_ar account', NEW.line_kind;
            END IF;

            IF NEW.line_kind IN ('payment', 'return_refund', 'credit_refund') AND NEW.counterpart_line_id IS NULL THEN
                RAISE EXCEPTION 'customer_ar % line requires counterpart_line_id pointing to its wallet cash_leg', NEW.line_kind;
            END IF;
            IF NEW.line_kind IN ('charge', 'return_credit') AND NEW.counterpart_line_id IS NOT NULL THEN
                RAISE EXCEPTION 'customer_ar % line must not set counterpart_line_id', NEW.line_kind;
            END IF;

        WHEN 'supplier_ap' THEN
            IF NEW.payment_method_id IS NOT NULL THEN
                RAISE EXCEPTION 'supplier_ap lines must not set payment_method_id';
            END IF;
            IF NEW.line_kind IN ('charge', 'return_refund', 'credit_refund') THEN
                IF NEW.credit <= 0 THEN
                    RAISE EXCEPTION 'supplier_ap % line must post to credit', NEW.line_kind;
                END IF;
            ELSIF NEW.line_kind IN ('payment', 'return_credit') THEN
                IF NEW.debit <= 0 THEN
                    RAISE EXCEPTION 'supplier_ap % line must post to debit', NEW.line_kind;
                END IF;
            ELSE
                RAISE EXCEPTION 'invalid line_kind % for supplier_ap account', NEW.line_kind;
            END IF;

            IF NEW.line_kind IN ('payment', 'return_refund', 'credit_refund') AND NEW.counterpart_line_id IS NULL THEN
                RAISE EXCEPTION 'supplier_ap % line requires counterpart_line_id pointing to its wallet cash_leg', NEW.line_kind;
            END IF;
            IF NEW.line_kind IN ('charge', 'return_credit') AND NEW.counterpart_line_id IS NOT NULL THEN
                RAISE EXCEPTION 'supplier_ap % line must not set counterpart_line_id', NEW.line_kind;
            END IF;

        WHEN 'revenue' THEN
            IF NEW.line_kind <> 'revenue_leg' OR NEW.payment_method_id IS NOT NULL OR NEW.counterpart_line_id IS NOT NULL THEN
                RAISE EXCEPTION 'revenue account only accepts clean revenue_leg lines';
            END IF;

        WHEN 'purchases' THEN
            IF NEW.line_kind <> 'purchases_leg' OR NEW.payment_method_id IS NOT NULL OR NEW.counterpart_line_id IS NOT NULL THEN
                RAISE EXCEPTION 'purchases account only accepts clean purchases_leg lines';
            END IF;

        WHEN 'expense' THEN
            IF NEW.line_kind <> 'expense_leg' OR NEW.payment_method_id IS NOT NULL OR NEW.counterpart_line_id IS NOT NULL THEN
                RAISE EXCEPTION 'expense account only accepts clean expense_leg lines';
            END IF;

        WHEN 'adjustment' THEN
            IF NEW.line_kind <> 'adjustment_leg' OR NEW.payment_method_id IS NOT NULL OR NEW.counterpart_line_id IS NOT NULL THEN
                RAISE EXCEPTION 'adjustment account only accepts clean adjustment_leg lines';
            END IF;
    END CASE;

    IF NEW.counterpart_line_id IS NOT NULL THEN
        SELECT jl.entry_id, jl.line_kind, jl.debit, jl.credit, la.kind AS account_kind
        INTO v_cp
        FROM public.journal_lines jl
        JOIN public.ledger_accounts la ON la.id = jl.account_id
        WHERE jl.id = NEW.counterpart_line_id;

        IF v_cp.entry_id IS DISTINCT FROM NEW.entry_id THEN
            RAISE EXCEPTION 'counterpart_line_id must belong to the same journal entry';
        END IF;
        IF v_cp.account_kind <> 'wallet' OR v_cp.line_kind <> 'cash_leg' THEN
            RAISE EXCEPTION 'counterpart_line_id must reference a wallet cash_leg line';
        END IF;
        IF (NEW.debit + NEW.credit) <> (v_cp.debit + v_cp.credit) THEN
            RAISE EXCEPTION 'counterpart_line_id amount (%) must equal line amount (%)', (v_cp.debit + v_cp.credit), (NEW.debit + NEW.credit);
        END IF;
        IF (NEW.debit > 0) = (v_cp.debit > 0) THEN
            RAISE EXCEPTION 'counterpart_line_id must post to the opposite side (debit vs credit)';
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE FUNCTION public.assert_journal_entry_balanced(p_entry_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_entry_type public.journal_entry_type;
    v_reverses_id uuid;
    v_count bigint;
    v_debit numeric(14,2);
    v_credit numeric(14,2);
    v_mismatch bigint;
BEGIN
    SELECT entry_type, reverses_entry_id
    INTO v_entry_type, v_reverses_id
    FROM public.journal_entries
    WHERE id = p_entry_id;

    SELECT COUNT(*), COALESCE(SUM(debit), 0), COALESCE(SUM(credit), 0)
    INTO v_count, v_debit, v_credit
    FROM public.journal_lines
    WHERE entry_id = p_entry_id;

    IF v_count < 2 THEN
        RAISE EXCEPTION 'journal entry % must have at least 2 lines (found %)', p_entry_id, v_count;
    END IF;
    IF v_debit <= 0 OR v_debit <> v_credit THEN
        RAISE EXCEPTION 'journal entry % is unbalanced: debit=% credit=%', p_entry_id, v_debit, v_credit;
    END IF;

    IF v_entry_type = 'reversal' THEN
        SELECT COUNT(*) INTO v_mismatch
        FROM (
            SELECT account_id, SUM(debit) AS d, SUM(credit) AS c
            FROM public.journal_lines
            WHERE entry_id = p_entry_id
            GROUP BY account_id
        ) rev
        FULL OUTER JOIN (
            SELECT account_id, SUM(credit) AS d, SUM(debit) AS c
            FROM public.journal_lines
            WHERE entry_id = v_reverses_id
            GROUP BY account_id
        ) orig USING (account_id)
        WHERE rev.d IS DISTINCT FROM orig.d OR rev.c IS DISTINCT FROM orig.c;

        IF v_mismatch > 0 THEN
            RAISE EXCEPTION 'reversal entry % does not exactly mirror reversed entry %', p_entry_id, v_reverses_id;
        END IF;
    END IF;
END;
$$;

CREATE FUNCTION public.journal_entry_header_must_balance() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    PERFORM public.assert_journal_entry_balanced(NEW.id);
    RETURN NULL;
END;
$$;

CREATE FUNCTION public.journal_line_entry_must_balance() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    PERFORM public.assert_journal_entry_balanced(NEW.entry_id);
    RETURN NULL;
END;
$$;

CREATE FUNCTION public.ledger_allocations_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_src record;
    v_tgt record;
BEGIN
    SELECT jl.account_id, jl.entry_id, jl.line_kind, la.kind AS account_kind
    INTO v_src
    FROM public.journal_lines jl
    JOIN public.ledger_accounts la ON la.id = jl.account_id
    WHERE jl.id = NEW.source_line_id;

    SELECT jl.account_id, jl.entry_id, jl.line_kind, la.kind AS account_kind
    INTO v_tgt
    FROM public.journal_lines jl
    JOIN public.ledger_accounts la ON la.id = jl.account_id
    WHERE jl.id = NEW.target_line_id;

    IF v_src.account_id IS DISTINCT FROM v_tgt.account_id THEN
        RAISE EXCEPTION 'ledger_allocations source and target lines must belong to the same account';
    END IF;
    IF v_src.account_kind NOT IN ('customer_ar', 'supplier_ap') THEN
        RAISE EXCEPTION 'ledger_allocations only apply to customer_ar and supplier_ap accounts';
    END IF;
    IF v_src.line_kind NOT IN ('payment', 'return_credit') THEN
        RAISE EXCEPTION 'allocation source must be a payment or return_credit line (got %)', v_src.line_kind;
    END IF;
    IF v_tgt.line_kind NOT IN ('charge', 'return_refund', 'credit_refund') THEN
        RAISE EXCEPTION 'allocation target must be a charge, return_refund, or credit_refund line (got %)', v_tgt.line_kind;
    END IF;
    IF v_tgt.line_kind = 'return_refund' THEN
        IF v_src.line_kind <> 'return_credit' OR v_src.entry_id <> v_tgt.entry_id THEN
            RAISE EXCEPTION 'return_refund allocation must be funded by the return_credit line of the same journal entry';
        END IF;
    END IF;
    IF EXISTS (
        SELECT 1
        FROM public.journal_entries rev
        WHERE rev.reverses_entry_id = v_src.entry_id
    ) THEN
        RAISE EXCEPTION 'allocation source journal entry % is reversed', v_src.entry_id;
    END IF;
    IF EXISTS (
        SELECT 1
        FROM public.journal_entries rev
        WHERE rev.reverses_entry_id = v_tgt.entry_id
    ) THEN
        RAISE EXCEPTION 'allocation target journal entry % is reversed', v_tgt.entry_id;
    END IF;

    RETURN NEW;
END;
$$;

CREATE FUNCTION public.ledger_allocations_fit_bounds() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_src_cap numeric(14,2);
    v_src_used numeric(14,2);
    v_tgt_cap numeric(14,2);
    v_tgt_used numeric(14,2);
BEGIN
    SELECT (debit + credit) INTO v_src_cap
    FROM public.journal_lines WHERE id = NEW.source_line_id;
    SELECT COALESCE(SUM(a.amount), 0) INTO v_src_used
    FROM public.ledger_allocations a
    JOIN public.journal_lines tgt ON tgt.id = a.target_line_id
    WHERE a.source_line_id = NEW.source_line_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = tgt.entry_id
      );

    IF v_src_used > v_src_cap THEN
        RAISE EXCEPTION 'allocations from source line % (%) exceed line amount (%)', NEW.source_line_id, v_src_used, v_src_cap;
    END IF;

    SELECT (debit + credit) INTO v_tgt_cap
    FROM public.journal_lines WHERE id = NEW.target_line_id;
    SELECT COALESCE(SUM(a.amount), 0) INTO v_tgt_used
    FROM public.ledger_allocations a
    JOIN public.journal_lines src ON src.id = a.source_line_id
    WHERE a.target_line_id = NEW.target_line_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = src.entry_id
      );

    IF v_tgt_used > v_tgt_cap THEN
        RAISE EXCEPTION 'allocations to target line % (%) exceed line amount (%)', NEW.target_line_id, v_tgt_used, v_tgt_cap;
    END IF;

    RETURN NULL;
END;
$$;

CREATE FUNCTION public.ledger_refund_line_is_fully_attributed() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_expected numeric(14,2);
    v_attributed numeric(14,2);
BEGIN
    IF NEW.line_kind NOT IN ('return_refund', 'credit_refund') THEN
        RETURN NULL;
    END IF;

    v_expected := NEW.debit + NEW.credit;
    SELECT COALESCE(SUM(amount), 0) INTO v_attributed
    FROM public.ledger_allocations
    WHERE target_line_id = NEW.id;

    IF v_attributed <> v_expected THEN
        RAISE EXCEPTION '% line % must be fully attributed at commit (expected %, got %)',
            NEW.line_kind, NEW.id, v_expected, v_attributed;
    END IF;

    RETURN NULL;
END;
$$;

CREATE FUNCTION public.credit_notes_fit_sale_total() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_sale_status text;
    v_sale_total numeric(14,2);
    v_notes_total numeric(14,2);
BEGIN
    SELECT status, total INTO v_sale_status, v_sale_total
    FROM public.sales WHERE id = NEW.sale_id;

    IF v_sale_status <> 'completed' THEN
        RAISE EXCEPTION 'credit note % requires a completed sale', NEW.id;
    END IF;

    SELECT COALESCE(SUM(cn.total), 0) INTO v_notes_total
    FROM public.credit_notes cn
    WHERE cn.sale_id = NEW.sale_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries je
          JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id
          WHERE je.credit_note_id = cn.id
      );

    IF v_notes_total > v_sale_total THEN
        RAISE EXCEPTION 'credit notes total (%) exceeds sale % total (%)', v_notes_total, NEW.sale_id, v_sale_total;
    END IF;

    RETURN NULL;
END;
$$;

CREATE FUNCTION public.purchase_returns_fit_purchase_total() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_purchase_status text;
    v_purchase_total numeric(14,2);
    v_returns_total numeric(14,2);
BEGIN
    SELECT status, total INTO v_purchase_status, v_purchase_total
    FROM public.purchases WHERE id = NEW.purchase_id;

    IF v_purchase_status <> 'completed' THEN
        RAISE EXCEPTION 'purchase return % requires a completed purchase', NEW.id;
    END IF;

    SELECT COALESCE(SUM(pr.total), 0) INTO v_returns_total
    FROM public.purchase_returns pr
    WHERE pr.purchase_id = NEW.purchase_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries je
          JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id
          WHERE je.purchase_return_id = pr.id
      );

    IF v_returns_total > v_purchase_total THEN
        RAISE EXCEPTION 'purchase returns total (%) exceeds purchase % total (%)', v_returns_total, NEW.purchase_id, v_purchase_total;
    END IF;

    RETURN NULL;
END;
$$;

CREATE FUNCTION public.credit_note_items_fit_sale_line() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_unit_price numeric(12,2);
    v_sale_quantity numeric(12,3);
    v_total_quantity numeric(12,3);
BEGIN
    SELECT si.unit_price, si.quantity
    INTO v_unit_price, v_sale_quantity
    FROM public.sale_items si
    WHERE si.id = NEW.sale_item_id
      AND si.sale_id = NEW.sale_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'sale item % does not exist on sale %', NEW.sale_item_id, NEW.sale_id;
    END IF;

    IF NEW.unit_price <> v_unit_price THEN
        RAISE EXCEPTION 'credit note item unit_price (%) does not match sale item % unit_price (%)',
            NEW.unit_price, NEW.sale_item_id, v_unit_price;
    END IF;

    SELECT COALESCE(SUM(cni.quantity), 0)
    INTO v_total_quantity
    FROM public.credit_note_items cni
    WHERE cni.sale_item_id = NEW.sale_item_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries je
          JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id
          WHERE je.credit_note_id = cni.credit_note_id
      );

    IF v_total_quantity > v_sale_quantity THEN
        RAISE EXCEPTION 'credit note items quantity (%) exceeds sale item % quantity (%)',
            v_total_quantity, NEW.sale_item_id, v_sale_quantity;
    END IF;

    RETURN NULL;
END;
$$;

CREATE FUNCTION public.purchase_return_items_fit_purchase_line() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_unit_cost numeric(12,2);
    v_purchase_quantity numeric(12,3);
    v_total_quantity numeric(12,3);
BEGIN
    SELECT pi.unit_cost, pi.quantity
    INTO v_unit_cost, v_purchase_quantity
    FROM public.purchase_items pi
    WHERE pi.id = NEW.purchase_item_id
      AND pi.purchase_id = NEW.purchase_id FOR NO KEY UPDATE;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'purchase item % does not exist on purchase %', NEW.purchase_item_id, NEW.purchase_id;
    END IF;

    IF NEW.unit_cost <> v_unit_cost THEN
        RAISE EXCEPTION 'purchase return item unit_cost (%) does not match purchase item % unit_cost (%)',
            NEW.unit_cost, NEW.purchase_item_id, v_unit_cost;
    END IF;

    SELECT COALESCE(SUM(pri.quantity), 0)
    INTO v_total_quantity
    FROM public.purchase_return_items pri
    WHERE pri.purchase_item_id = NEW.purchase_item_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries je
          JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id
          WHERE je.purchase_return_id = pri.purchase_return_id
      );

    IF v_total_quantity > v_purchase_quantity THEN
        RAISE EXCEPTION 'purchase return items quantity (%) exceeds purchase item % quantity (%)',
            v_total_quantity, NEW.purchase_item_id, v_purchase_quantity;
    END IF;

    RETURN NULL;
END;
$$;

CREATE TRIGGER ledger_accounts_append_only
    BEFORE DELETE OR UPDATE ON public.ledger_accounts
    FOR EACH ROW EXECUTE FUNCTION public.ledger_is_append_only();

CREATE TRIGGER journal_entries_append_only
    BEFORE DELETE OR UPDATE ON public.journal_entries
    FOR EACH ROW EXECUTE FUNCTION public.ledger_is_append_only();

CREATE TRIGGER journal_lines_append_only
    BEFORE DELETE OR UPDATE ON public.journal_lines
    FOR EACH ROW EXECUTE FUNCTION public.ledger_is_append_only();

CREATE TRIGGER ledger_allocations_append_only
    BEFORE DELETE OR UPDATE ON public.ledger_allocations
    FOR EACH ROW EXECUTE FUNCTION public.ledger_is_append_only();

CREATE TRIGGER wallets_ledger_account_kind_check
    BEFORE INSERT OR UPDATE ON public.wallets
    FOR EACH ROW EXECUTE FUNCTION public.entity_ledger_account_matches_kind('wallet');

CREATE TRIGGER customers_ledger_account_kind_check
    BEFORE INSERT OR UPDATE ON public.customers
    FOR EACH ROW EXECUTE FUNCTION public.entity_ledger_account_matches_kind('customer_ar');

CREATE TRIGGER suppliers_ledger_account_kind_check
    BEFORE INSERT OR UPDATE ON public.suppliers
    FOR EACH ROW EXECUTE FUNCTION public.entity_ledger_account_matches_kind('supplier_ap');

CREATE TRIGGER journal_entries_validate_trigger
    BEFORE INSERT ON public.journal_entries
    FOR EACH ROW EXECUTE FUNCTION public.journal_entries_validate_before_insert();

CREATE TRIGGER journal_lines_validate_trigger
    BEFORE INSERT ON public.journal_lines
    FOR EACH ROW EXECUTE FUNCTION public.journal_lines_validate_before_insert();

CREATE CONSTRAINT TRIGGER journal_entries_balance_check
    AFTER INSERT ON public.journal_entries
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.journal_entry_header_must_balance();

CREATE CONSTRAINT TRIGGER journal_lines_balance_check
    AFTER INSERT ON public.journal_lines
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.journal_line_entry_must_balance();

CREATE TRIGGER ledger_allocations_validate_trigger
    BEFORE INSERT ON public.ledger_allocations
    FOR EACH ROW EXECUTE FUNCTION public.ledger_allocations_validate_before_insert();

CREATE CONSTRAINT TRIGGER ledger_allocations_bounds_check
    AFTER INSERT ON public.ledger_allocations
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.ledger_allocations_fit_bounds();

CREATE CONSTRAINT TRIGGER journal_lines_refund_attribution_check
    AFTER INSERT ON public.journal_lines
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.ledger_refund_line_is_fully_attributed();

CREATE CONSTRAINT TRIGGER credit_notes_total_ceiling_check
    AFTER INSERT ON public.credit_notes
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.credit_notes_fit_sale_total();

CREATE CONSTRAINT TRIGGER purchase_returns_total_ceiling_check
    AFTER INSERT ON public.purchase_returns
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.purchase_returns_fit_purchase_total();

CREATE CONSTRAINT TRIGGER credit_note_items_fit_sale_line_check
    AFTER INSERT ON public.credit_note_items
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.credit_note_items_fit_sale_line();

CREATE CONSTRAINT TRIGGER purchase_return_items_fit_purchase_line_check
    AFTER INSERT ON public.purchase_return_items
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.purchase_return_items_fit_purchase_line();

-- ============================================================================
-- Unified operational payments: immutability & ledger-parity triggers
-- ============================================================================

CREATE FUNCTION public.payments_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a reversal instead of rewriting history', TG_TABLE_NAME;
END;
$$;

CREATE FUNCTION public.payments_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_entry record;
    v_expected_entry_type public.journal_entry_type;
    v_doc_party_id uuid;
BEGIN
    v_expected_entry_type := CASE NEW.kind
        WHEN 'sale_payment' THEN 'sale_completion'::public.journal_entry_type
        WHEN 'purchase_payment' THEN 'purchase_completion'::public.journal_entry_type
        WHEN 'customer_receipt' THEN 'receipt'::public.journal_entry_type
        WHEN 'supplier_payment' THEN 'payment'::public.journal_entry_type
        WHEN 'credit_note_refund' THEN 'credit_note'::public.journal_entry_type
        WHEN 'purchase_return_refund' THEN 'purchase_return'::public.journal_entry_type
        WHEN 'customer_credit_refund' THEN 'credit_refund'::public.journal_entry_type
        WHEN 'supplier_credit_refund' THEN 'credit_refund'::public.journal_entry_type
        ELSE NULL
    END;

    -- Let single-row CHECK constraints report standard 23514 violations first.
    IF v_expected_entry_type IS NULL
       OR NEW.direction NOT IN ('inflow', 'outflow')
       OR NEW.total <= 0
       OR NEW.doc_number <= 0
       OR num_nonnulls(NEW.customer_id, NEW.supplier_id) > 1
       OR num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id) > 1
       OR NOT (
           (NEW.kind = 'sale_payment' AND NEW.direction = 'inflow' AND NEW.supplier_id IS NULL AND NEW.sale_id IS NOT NULL)
           OR (NEW.kind = 'purchase_payment' AND NEW.direction = 'outflow' AND NEW.supplier_id IS NOT NULL AND NEW.purchase_id IS NOT NULL)
           OR (NEW.kind = 'customer_receipt' AND NEW.direction = 'inflow' AND NEW.customer_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id) = 0)
           OR (NEW.kind = 'supplier_payment' AND NEW.direction = 'outflow' AND NEW.supplier_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id) = 0)
           OR (NEW.kind = 'credit_note_refund' AND NEW.direction = 'outflow' AND NEW.supplier_id IS NULL AND NEW.credit_note_id IS NOT NULL)
           OR (NEW.kind = 'purchase_return_refund' AND NEW.direction = 'inflow' AND NEW.supplier_id IS NOT NULL AND NEW.purchase_return_id IS NOT NULL)
           OR (NEW.kind = 'customer_credit_refund' AND NEW.direction = 'outflow' AND NEW.customer_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id) = 0)
           OR (NEW.kind = 'supplier_credit_refund' AND NEW.direction = 'inflow' AND NEW.supplier_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id) = 0)
       ) THEN
        RETURN NEW;
    END IF;

    SELECT entry_type, sale_id, purchase_id, credit_note_id, purchase_return_id
    INTO v_entry
    FROM public.journal_entries
    WHERE id = NEW.journal_entry_id;

    IF NOT FOUND THEN
        RETURN NEW;
    END IF;

    IF v_entry.entry_type IS DISTINCT FROM v_expected_entry_type THEN
        RAISE EXCEPTION 'payment kind % requires journal entry type % (got %)',
            NEW.kind, v_expected_entry_type, v_entry.entry_type;
    END IF;

    IF NEW.sale_id IS DISTINCT FROM v_entry.sale_id
       OR NEW.purchase_id IS DISTINCT FROM v_entry.purchase_id
       OR NEW.credit_note_id IS DISTINCT FROM v_entry.credit_note_id
       OR NEW.purchase_return_id IS DISTINCT FROM v_entry.purchase_return_id THEN
        RAISE EXCEPTION 'payment document links must match journal entry %', NEW.journal_entry_id;
    END IF;

    CASE NEW.kind
        WHEN 'sale_payment' THEN
            SELECT customer_id INTO v_doc_party_id
            FROM public.sales
            WHERE id = NEW.sale_id;

            IF FOUND AND NEW.customer_id IS DISTINCT FROM v_doc_party_id THEN
                RAISE EXCEPTION 'payment customer_id (%) does not match sale % customer_id (%)',
                    NEW.customer_id, NEW.sale_id, v_doc_party_id;
            END IF;

        WHEN 'purchase_payment' THEN
            SELECT supplier_id INTO v_doc_party_id
            FROM public.purchases
            WHERE id = NEW.purchase_id;

            IF FOUND AND NEW.supplier_id IS DISTINCT FROM v_doc_party_id THEN
                RAISE EXCEPTION 'payment supplier_id (%) does not match purchase % supplier_id (%)',
                    NEW.supplier_id, NEW.purchase_id, v_doc_party_id;
            END IF;

        WHEN 'credit_note_refund' THEN
            SELECT s.customer_id INTO v_doc_party_id
            FROM public.credit_notes cn
            JOIN public.sales s ON s.id = cn.sale_id
            WHERE cn.id = NEW.credit_note_id;

            IF FOUND AND NEW.customer_id IS DISTINCT FROM v_doc_party_id THEN
                RAISE EXCEPTION 'payment customer_id (%) does not match credit note % customer_id (%)',
                    NEW.customer_id, NEW.credit_note_id, v_doc_party_id;
            END IF;

        WHEN 'purchase_return_refund' THEN
            SELECT p.supplier_id INTO v_doc_party_id
            FROM public.purchase_returns pr
            JOIN public.purchases p ON p.id = pr.purchase_id
            WHERE pr.id = NEW.purchase_return_id;

            IF FOUND AND NEW.supplier_id IS DISTINCT FROM v_doc_party_id THEN
                RAISE EXCEPTION 'payment supplier_id (%) does not match purchase return % supplier_id (%)',
                    NEW.supplier_id, NEW.purchase_return_id, v_doc_party_id;
            END IF;

        ELSE
            NULL;
    END CASE;

    RETURN NEW;
END;
$$;

CREATE FUNCTION public.payment_tenders_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_payment record;
    v_line record;
    v_wallet_account_id uuid;
BEGIN
    IF NEW.amount <= 0 OR NEW.line_no <= 0 THEN
        RETURN NEW;
    END IF;

    SELECT journal_entry_id, direction
    INTO v_payment
    FROM public.payments
    WHERE id = NEW.payment_id;

    IF NOT FOUND THEN
        RETURN NEW;
    END IF;

    SELECT entry_id, account_id, line_kind, debit, credit, payment_method_id
    INTO v_line
    FROM public.journal_lines
    WHERE id = NEW.journal_line_id;

    IF NOT FOUND THEN
        RETURN NEW;
    END IF;

    IF v_line.entry_id IS DISTINCT FROM v_payment.journal_entry_id THEN
        RAISE EXCEPTION 'payment tender journal_line_id % does not belong to payment journal_entry_id %',
            NEW.journal_line_id, v_payment.journal_entry_id;
    END IF;

    IF v_line.line_kind <> 'cash_leg'::public.journal_line_kind THEN
        RAISE EXCEPTION 'payment tender journal_line_id % must reference a cash_leg line (got %)',
            NEW.journal_line_id, v_line.line_kind;
    END IF;

    IF v_line.payment_method_id IS DISTINCT FROM NEW.payment_method_id THEN
        RAISE EXCEPTION 'payment tender payment_method_id (%) does not match journal line % payment_method_id (%)',
            NEW.payment_method_id, NEW.journal_line_id, v_line.payment_method_id;
    END IF;

    SELECT ledger_account_id
    INTO v_wallet_account_id
    FROM public.wallets
    WHERE id = NEW.wallet_id;

    IF NOT FOUND THEN
        RETURN NEW;
    END IF;

    IF v_wallet_account_id IS DISTINCT FROM v_line.account_id THEN
        RAISE EXCEPTION 'payment tender wallet_id % account (%) does not match journal line % account (%)',
            NEW.wallet_id, v_wallet_account_id, NEW.journal_line_id, v_line.account_id;
    END IF;

    IF v_payment.direction = 'inflow' THEN
        IF v_line.debit <> NEW.amount OR v_line.credit <> 0 THEN
            RAISE EXCEPTION 'inflow payment tender amount (%) must match debit on journal line % (debit=%, credit=%)',
                NEW.amount, NEW.journal_line_id, v_line.debit, v_line.credit;
        END IF;
    ELSE
        IF v_line.credit <> NEW.amount OR v_line.debit <> 0 THEN
            RAISE EXCEPTION 'outflow payment tender amount (%) must match credit on journal line % (debit=%, credit=%)',
                NEW.amount, NEW.journal_line_id, v_line.debit, v_line.credit;
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE FUNCTION public.assert_payment_consistent(p_payment_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_payment record;
    v_tender_count bigint;
    v_tender_sum numeric(14,2);
    v_cash_leg_count bigint;
    v_party_account_id uuid;
BEGIN
    SELECT id, kind, total, journal_entry_id, customer_id, supplier_id
    INTO v_payment
    FROM public.payments
    WHERE id = p_payment_id;

    IF NOT FOUND THEN
        RETURN;
    END IF;

    SELECT COUNT(*), COALESCE(SUM(amount), 0)
    INTO v_tender_count, v_tender_sum
    FROM public.payment_tenders
    WHERE payment_id = p_payment_id;

    IF v_tender_count < 1 THEN
        RAISE EXCEPTION 'payment % must have at least 1 tender', p_payment_id;
    END IF;

    IF v_tender_sum <> v_payment.total THEN
        RAISE EXCEPTION 'payment % tenders sum (%) does not equal payment total (%)',
            p_payment_id, v_tender_sum, v_payment.total;
    END IF;

    SELECT COUNT(*)
    INTO v_cash_leg_count
    FROM public.journal_lines
    WHERE entry_id = v_payment.journal_entry_id
      AND line_kind = 'cash_leg'::public.journal_line_kind;

    IF v_tender_count <> v_cash_leg_count THEN
        RAISE EXCEPTION 'payment % tender count (%) does not match cash_leg count (%) on journal entry %',
            p_payment_id, v_tender_count, v_cash_leg_count, v_payment.journal_entry_id;
    END IF;

    IF v_payment.kind IN ('customer_receipt', 'customer_credit_refund') THEN
        SELECT ledger_account_id INTO v_party_account_id
        FROM public.customers
        WHERE id = v_payment.customer_id;

        IF NOT EXISTS (
            SELECT 1
            FROM public.journal_lines
            WHERE entry_id = v_payment.journal_entry_id
              AND account_id = v_party_account_id
        ) THEN
            RAISE EXCEPTION 'payment % customer % ledger account does not appear on journal entry %',
                p_payment_id, v_payment.customer_id, v_payment.journal_entry_id;
        END IF;
    ELSIF v_payment.kind IN ('supplier_payment', 'supplier_credit_refund') THEN
        SELECT ledger_account_id INTO v_party_account_id
        FROM public.suppliers
        WHERE id = v_payment.supplier_id;

        IF NOT EXISTS (
            SELECT 1
            FROM public.journal_lines
            WHERE entry_id = v_payment.journal_entry_id
              AND account_id = v_party_account_id
        ) THEN
            RAISE EXCEPTION 'payment % supplier % ledger account does not appear on journal entry %',
                p_payment_id, v_payment.supplier_id, v_payment.journal_entry_id;
        END IF;
    END IF;
END;
$$;

CREATE FUNCTION public.payment_header_must_be_consistent() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    PERFORM public.assert_payment_consistent(NEW.id);
    RETURN NULL;
END;
$$;

CREATE FUNCTION public.payment_tender_parent_must_be_consistent() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    PERFORM public.assert_payment_consistent(NEW.payment_id);
    RETURN NULL;
END;
$$;

CREATE TRIGGER payments_append_only
    BEFORE DELETE OR UPDATE ON public.payments
    FOR EACH ROW EXECUTE FUNCTION public.payments_are_append_only();

CREATE TRIGGER payment_tenders_append_only
    BEFORE DELETE OR UPDATE ON public.payment_tenders
    FOR EACH ROW EXECUTE FUNCTION public.payments_are_append_only();

CREATE TRIGGER payments_validate_trigger
    BEFORE INSERT ON public.payments
    FOR EACH ROW EXECUTE FUNCTION public.payments_validate_before_insert();

CREATE TRIGGER payment_tenders_validate_trigger
    BEFORE INSERT ON public.payment_tenders
    FOR EACH ROW EXECUTE FUNCTION public.payment_tenders_validate_before_insert();

CREATE CONSTRAINT TRIGGER payments_consistency_check
    AFTER INSERT ON public.payments
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.payment_header_must_be_consistent();

CREATE CONSTRAINT TRIGGER payment_tenders_consistency_check
    AFTER INSERT ON public.payment_tenders
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.payment_tender_parent_must_be_consistent();

-- Name: TYPE movement_reason; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TYPE public.movement_reason IS 'Why stock moved, and in which direction: purchase, return, and purchase_return_reversal add; sale, purchase_return, credit_note_reversal, and loss subtract; adjustment is either direction, for correcting an inventory count.';

--

-- Name: TABLE app_settings; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.app_settings IS 'Singleton store-wide general settings (business timezone, default UI locale and hour format).';

--

-- Name: COLUMN app_settings.timezone; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.timezone IS 'IANA timezone name validated against pg_timezone_names (for example America/Argentina/Buenos_Aires or UTC).';

--

-- Name: COLUMN app_settings.locale; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.locale IS 'Default store UI locale (en or es).';

--

-- Name: COLUMN app_settings.time_format; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.time_format IS 'Store-wide hour format for displayed timestamps: auto (the locale convention), h12 (AM/PM) or h23 (24-hour).';

--

-- Name: COLUMN app_settings.allow_out_of_stock_sales; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.app_settings.allow_out_of_stock_sales IS 'Whether a sale may complete without enough stock (the stock balance may go negative). Default false.';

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

-- Name: COLUMN business_profile.logo_data; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.logo_data IS 'Business logo image bytes (PNG, JPEG or WebP, at most 512 KiB). NULL when no logo is stored.';

--

-- Name: COLUMN business_profile.logo_content_type; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.business_profile.logo_content_type IS 'Canonical MIME type detected from the logo magic bytes (image/png, image/jpeg or image/webp). NULL whenever logo_data is NULL.';

--

-- Name: COLUMN credit_note_items.product_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.credit_note_items.product_name IS 'Product name snapshot copied from the credited sale item when the credit note is issued; reads return this frozen value.';

--

-- Name: COLUMN credit_note_items.sku; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.credit_note_items.sku IS 'Product SKU snapshot copied from the credited sale item when the credit note is issued; NULL when the sale line had no SKU; reads return this frozen value.';

--

-- Name: COLUMN credit_note_items.unit_code; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.credit_note_items.unit_code IS 'Product unit code snapshot copied from the credited sale item when the credit note is issued; reads return this frozen value.';

--

-- Name: COLUMN credit_notes.doc_number; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.credit_notes.doc_number IS 'Sequential human-readable document number assigned from credit_notes_doc_number_seq when the credit note is issued.';

--

-- Name: COLUMN customers.payment_term_days; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.customers.payment_term_days IS 'Optional default payment term in days (0 = same day, 1..3650 = +N days, NULL = no default).';

--

-- Name: COLUMN login_attempts.username; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.login_attempts.username IS 'Normalized login username tracked for per-account brute-force lockout (no FK to users to avoid enumeration).';

--

-- Name: TABLE payments; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.payments IS 'Append-only operational payment headers linking cash tenders across sales, purchases, returns, and counterparty accounts 1:1 to their posted journal entry.';

--

-- Name: COLUMN payments.doc_number; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.payments.doc_number IS 'Sequential human-readable document number assigned from payments_doc_number_seq when the operational payment is recorded.';

--

-- Name: TABLE payment_tenders; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.payment_tenders IS 'Append-only tender lines of an operational payment, mapped 1:1 to wallet cash_leg journal_lines with optional payment reference_number and note.';

--

-- Name: COLUMN product_groups.share_category; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.product_groups.share_category IS 'When true every member of the group carries one category. Enforced by propagation to all members, inactive ones included; the shared category itself is never stored on the group.';

--

-- Name: COLUMN product_groups.share_price; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.product_groups.share_price IS 'When true every member of the group carries one sale price. Enforced by propagation to all members, inactive ones included; the shared price itself is never stored on the group.';

--

-- Name: TABLE product_supplier_costs; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.product_supplier_costs IS 'Current and previous distinct positive unit cost for each (product, supplier) pair, updated from completed purchases.';

--

-- Name: COLUMN product_supplier_costs.current_cost; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.product_supplier_costs.current_cost IS 'Most recent positive unit cost paid to this supplier for this product.';

--

-- Name: COLUMN product_supplier_costs.previous_cost; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.product_supplier_costs.previous_cost IS 'Immediately preceding distinct positive unit cost from this supplier, or NULL when only one cost has been recorded.';

--

-- Name: COLUMN product_supplier_costs.current_cost_updated_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.product_supplier_costs.current_cost_updated_at IS 'Completion timestamp of the first purchase in the current cost run (unchanged when a repeat purchase carries the same cost).';

--

-- Name: COLUMN product_supplier_costs.last_purchase_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.product_supplier_costs.last_purchase_id IS 'Most recent completed purchase with a positive unit cost for this (product, supplier) pair.';

--

-- Name: COLUMN products.cost; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.cost IS 'Manual unit cost. The sale price keeps its ratio to this value; the markup percent is derived, never stored.';

--

-- Name: COLUMN products.group_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.group_id IS 'Group this variant belongs to. NULL for a standalone product and for every service: a group never mixes stockable products with services.';

--

-- Name: COLUMN products.barcode; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.barcode IS 'Optional retail or supplier barcode (EAN, UPC, Code 128, etc.). Stored as text to preserve leading zeros and non-numeric codes; unique when present.';

--

-- Name: COLUMN products.category_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.category_id IS 'Optional category organizing this product or service. NULL when uncategorized.';

--

-- Name: COLUMN products.unit_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.unit_id IS 'Unit of measure this product or service is measured in. The seeded whole-number unit is the default, so existing products keep whole quantities; services carry a unit for display only and never record quantities.';

--

-- Name: COLUMN purchase_items.product_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchase_items.product_name IS 'Product name snapshot refreshed from the locked catalog at completion; reads of closed purchases return this frozen value.';

--

-- Name: COLUMN purchase_items.sku; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchase_items.sku IS 'Product SKU snapshot refreshed from the locked catalog at completion; NULL when the product has no SKU; reads of closed purchases return this frozen value.';

--

-- Name: COLUMN purchase_items.unit_code; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchase_items.unit_code IS 'Product unit code snapshot refreshed from the locked catalog at completion; reads of closed purchases return this frozen value.';

--

-- Name: COLUMN purchase_return_items.product_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchase_return_items.product_name IS 'Product name snapshot copied from the returned purchase item when the purchase return is issued; reads return this frozen value.';

--

-- Name: COLUMN purchase_return_items.sku; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchase_return_items.sku IS 'Product SKU snapshot copied from the returned purchase item when the purchase return is issued; NULL when the purchase line had no SKU; reads return this frozen value.';

--

-- Name: COLUMN purchase_return_items.unit_code; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchase_return_items.unit_code IS 'Product unit code snapshot copied from the returned purchase item when the purchase return is issued; reads return this frozen value.';

--

-- Name: COLUMN purchase_returns.doc_number; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchase_returns.doc_number IS 'Sequential human-readable document number assigned from purchase_returns_doc_number_seq when the purchase return is issued.';

--

-- Name: COLUMN purchases.doc_number; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.doc_number IS 'Sequential human-readable document number assigned from purchases_doc_number_seq when the purchase completes; NULL while draft so discarded drafts never consume numbers.';

--

-- Name: COLUMN purchases.supplier_tax_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.supplier_tax_id IS 'Supplier tax ID snapshot frozen when the purchase is completed; NULL while draft (reads join the live supplier) and when the supplier has no tax ID.';

--

-- Name: COLUMN purchases.purchase_date; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.purchase_date IS 'Business/invoice date of the purchase (YYYY-MM-DD). Editable while draft; frozen once closed.';

--

-- Name: COLUMN purchases.external_reference; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.external_reference IS 'Reference to the document the supplier issued for this purchase (invoice or receipt number). Optional and duplicable; editable while draft, frozen once closed.';

--

-- Name: COLUMN purchases.due_date; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.due_date IS 'Optional payment due date (YYYY-MM-DD). Editable while draft; frozen once closed.';

--

-- Name: COLUMN purchases.idempotency_key; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.purchases.idempotency_key IS 'Client-supplied idempotency key stored when the purchase is completed; NULL while draft or when the caller sent none. Unique when present so a keyed retry returns the original completion without writing again.';

--

-- Name: COLUMN sale_items.product_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sale_items.product_name IS 'Product name snapshot refreshed from the locked catalog at completion; reads of closed sales return this frozen value.';

--

-- Name: COLUMN sale_items.sku; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sale_items.sku IS 'Product SKU snapshot refreshed from the locked catalog at completion; NULL when the product has no SKU; reads of closed sales return this frozen value.';

--

-- Name: COLUMN sale_items.unit_code; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sale_items.unit_code IS 'Product unit code snapshot refreshed from the locked catalog at completion; reads of closed sales return this frozen value.';

--

-- Name: COLUMN sales.doc_number; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sales.doc_number IS 'Sequential human-readable document number assigned from sales_doc_number_seq when the sale completes; NULL while draft so discarded drafts never consume numbers.';

--

-- Name: COLUMN sales.customer_tax_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sales.customer_tax_id IS 'Customer tax ID snapshot frozen when the sale is completed; NULL while draft (reads join the live customer) and when the customer has no tax ID or the sale is anonymous.';

--

-- Name: COLUMN sales.due_date; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sales.due_date IS 'Optional payment due date (YYYY-MM-DD). Editable while draft; frozen once closed.';

--

-- Name: COLUMN sales.idempotency_key; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sales.idempotency_key IS 'Client-supplied idempotency key stored when the sale is completed; NULL while draft or when the caller sent none. Unique when present so a keyed retry returns the original completion without writing again.';

--

-- Name: COLUMN sessions.token_hash; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sessions.token_hash IS 'SHA-256 of the token handed to the client. The clear token exists only in the cookie, so a leak of this column cannot authenticate.';

--

-- Name: COLUMN sessions.user_agent; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sessions.user_agent IS 'Captured to detect cookie theft: the session counts as compromised when it changes. Truncated to 512 characters at capture.';

--

-- Name: COLUMN suppliers.payment_term_days; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.suppliers.payment_term_days IS 'Optional default payment term in days (0 = same day, 1..3650 = +N days, NULL = no default).';

--

-- Name: COLUMN users.email; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.users.email IS 'Optional staff email (citext, unique when present). Reserved for authentication/admin views, never exposed on business documents.';

--

-- Name: COLUMN users.username; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.users.username IS 'Case-insensitive login handle (citext, unique). Never exposed in operational business DTOs.';

--

-- Name: COLUMN users.display_name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.users.display_name IS 'Public human-readable operator label shown in the UI and operational ActorRef projections.';

--

-- Name: COLUMN users.is_active; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.users.is_active IS 'Soft-deactivation flag. Inactive accounts cannot log in or use existing sessions, while remaining joinable for historical ledger attribution.';

--

-- ============================================================================
-- Reference & singleton seeds
-- ============================================================================

INSERT INTO public.app_settings (id, timezone, locale)
VALUES (true, 'UTC', 'en')
ON CONFLICT DO NOTHING;

INSERT INTO public.business_profile (id)
VALUES (true)
ON CONFLICT DO NOTHING;

INSERT INTO public.product_units (id, code, name, allows_fractional) VALUES
    ('11111111-1111-4111-8111-111111111111', 'unit', 'unit', false),
    ('22222222-2222-4222-8222-222222222222', 'g',    'g',    true),
    ('33333333-3333-4333-8333-333333333333', 'kg',   'kg',   true),
    ('44444444-4444-4444-8444-444444444444', 'ml',   'ml',   true),
    ('55555555-5555-4555-8555-555555555555', 'l',    'l',    true),
    ('66666666-6666-4666-8666-666666666666', 'm',    'm',    true)
ON CONFLICT DO NOTHING;

INSERT INTO public.ledger_accounts (id, code, kind, normal_side) VALUES
    ('00000000-0000-4000-8000-000000000001', 'sales_revenue',      'revenue',    'credit'),
    ('00000000-0000-4000-8000-000000000002', 'purchases_cost',     'purchases',  'debit'),
    ('00000000-0000-4000-8000-000000000003', 'operating_expenses', 'expense',    'debit'),
    ('00000000-0000-4000-8000-000000000004', 'manual_adjustments', 'adjustment', 'credit')
ON CONFLICT DO NOTHING;
