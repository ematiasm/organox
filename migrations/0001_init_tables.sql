-- Baseline migration 1/4: the citext extension, the public schema comment,
-- enum/type definitions, and the tables (with their column defaults and
-- owned sequences).
--
-- Together with the other three numbered files this is the pre-production
-- baseline squashed from the previous 43 migrations: it reproduces exactly
-- the schema those migrations produced, taken from a `pg_dump --schema-only`
-- of a database built by applying all of them. From here on, applied
-- migrations are immutable: a schema change is a new migration, never an
-- edit to these baseline files.
--
-- The `citext` extension (originally created in the old 0002_auth.sql) is
-- restored explicitly because `pg_dump --schema=public` does not emit it,
-- while columns like users.email use its type.

--
-- Name: citext; Type: EXTENSION; Schema: -; Owner: -
--

CREATE EXTENSION IF NOT EXISTS citext WITH SCHEMA public;


--
-- Name: SCHEMA public; Type: COMMENT; Schema: -; Owner: -
--

COMMENT ON SCHEMA public IS 'standard public schema';

--
-- Name: credit_note_surplus_mode; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.credit_note_surplus_mode AS ENUM (
    'wallet_refund',
    'customer_credit'
);

--
-- Name: customer_account_entry_kind; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.customer_account_entry_kind AS ENUM (
    'sale_charge',
    'receipt',
    'credit_note',
    'credit_refund',
    'credit_note_credit'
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
    'purchase_return'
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
-- Name: purchase_status; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.purchase_status AS ENUM (
    'draft',
    'completed',
    'cancelled'
);

--
-- Name: sale_status; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.sale_status AS ENUM (
    'draft',
    'completed',
    'cancelled'
);

--
-- Name: supplier_account_entry_kind; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.supplier_account_entry_kind AS ENUM (
    'purchase_charge',
    'payment',
    'purchase_return',
    'purchase_return_credit',
    'credit_refund'
);

--
-- Name: user_role; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.user_role AS ENUM (
    'owner',
    'manager'
);

--
-- Name: wallet_movement_kind; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.wallet_movement_kind AS ENUM (
    'sale_payment',
    'expense',
    'adjustment_in',
    'adjustment_out',
    'sale_refund',
    'account_payment',
    'account_payment_refund',
    'purchase_payment',
    'supplier_account_payment',
    'supplier_account_refund',
    'purchase_refund'
);

--
-- Name: credit_note_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.credit_note_items (
    id uuid NOT NULL,
    credit_note_id uuid NOT NULL,
    product_id uuid NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_price numeric(12,2) NOT NULL,
    CONSTRAINT credit_note_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT credit_note_items_unit_price_not_negative CHECK ((unit_price >= (0)::numeric))
);

--
-- Name: credit_notes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.credit_notes (
    id uuid NOT NULL,
    sale_id uuid NOT NULL,
    total numeric(14,2) NOT NULL,
    reason text NOT NULL,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    idempotency_key text,
    surplus_mode public.credit_note_surplus_mode DEFAULT 'wallet_refund'::public.credit_note_surplus_mode NOT NULL,
    CONSTRAINT credit_notes_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT credit_notes_reason_not_blank CHECK ((btrim(reason) <> ''::text)),
    CONSTRAINT credit_notes_total_not_negative CHECK ((total >= (0)::numeric))
);

--
-- Name: customer_account_allocations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.customer_account_allocations (
    id uuid NOT NULL,
    entry_id uuid NOT NULL,
    sale_id uuid NOT NULL,
    amount numeric(14,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT customer_account_allocations_amount_positive CHECK ((amount > (0)::numeric))
);

--
-- Name: customer_account_credit_refund_allocations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.customer_account_credit_refund_allocations (
    id uuid NOT NULL,
    refund_entry_id uuid CONSTRAINT customer_account_credit_refund_allocat_refund_entry_id_not_null NOT NULL,
    receipt_entry_id uuid CONSTRAINT customer_account_credit_refund_alloca_receipt_entry_id_not_null NOT NULL,
    amount numeric(14,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT customer_account_credit_refund_allocations_amount_positive CHECK ((amount > (0)::numeric))
);

--
-- Name: customer_account_entries; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.customer_account_entries (
    id uuid NOT NULL,
    customer_id uuid NOT NULL,
    kind public.customer_account_entry_kind NOT NULL,
    amount numeric(14,2) NOT NULL,
    sale_id uuid,
    credit_note_id uuid,
    wallet_movement_id uuid,
    idempotency_key text,
    note text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    idempotency_hash text,
    CONSTRAINT customer_account_entries_amount_not_zero CHECK ((amount <> (0)::numeric)),
    CONSTRAINT customer_account_entries_credit_note_link CHECK (((kind = ANY (ARRAY['credit_note'::public.customer_account_entry_kind, 'credit_note_credit'::public.customer_account_entry_kind])) = (credit_note_id IS NOT NULL))),
    CONSTRAINT customer_account_entries_idempotency_hash_requires_key CHECK (((idempotency_hash IS NULL) OR ((idempotency_key IS NOT NULL) AND (btrim(idempotency_hash) <> ''::text)))),
    CONSTRAINT customer_account_entries_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT customer_account_entries_sale_link CHECK (((kind = ANY (ARRAY['sale_charge'::public.customer_account_entry_kind, 'credit_note'::public.customer_account_entry_kind])) = (sale_id IS NOT NULL))),
    CONSTRAINT customer_account_entries_sign_matches_kind CHECK ((((kind = ANY (ARRAY['sale_charge'::public.customer_account_entry_kind, 'credit_refund'::public.customer_account_entry_kind])) AND (amount > (0)::numeric)) OR ((kind = ANY (ARRAY['receipt'::public.customer_account_entry_kind, 'credit_note'::public.customer_account_entry_kind, 'credit_note_credit'::public.customer_account_entry_kind])) AND (amount < (0)::numeric)))),
    CONSTRAINT customer_account_entries_wallet_link CHECK (((kind = ANY (ARRAY['receipt'::public.customer_account_entry_kind, 'credit_refund'::public.customer_account_entry_kind])) = (wallet_movement_id IS NOT NULL)))
);

--
-- Name: customers; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.customers (
    id uuid NOT NULL,
    name text NOT NULL,
    tax_id text,
    email text,
    phone text,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    credit_limit numeric(14,2),
    CONSTRAINT customers_credit_limit_not_negative CHECK (((credit_limit IS NULL) OR (credit_limit >= (0)::numeric))),
    CONSTRAINT customers_email_not_blank CHECK (((email IS NULL) OR (btrim(email) <> ''::text))),
    CONSTRAINT customers_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT customers_phone_not_blank CHECK (((phone IS NULL) OR (btrim(phone) <> ''::text))),
    CONSTRAINT customers_tax_id_not_blank CHECK (((tax_id IS NULL) OR (btrim(tax_id) <> ''::text)))
);

--
-- Name: login_attempts; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.login_attempts (
    email public.citext NOT NULL,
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
    CONSTRAINT products_cost_not_negative CHECK (((cost IS NULL) OR (cost >= (0)::numeric))),
    CONSTRAINT products_min_stock_not_negative CHECK (((min_stock IS NULL) OR (min_stock >= (0)::numeric))),
    CONSTRAINT products_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT products_price_not_negative CHECK (((price IS NULL) OR (price >= (0)::numeric))),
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
    quantity numeric(12,3) NOT NULL,
    unit_cost numeric(12,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT purchase_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT purchase_items_unit_cost_not_negative CHECK ((unit_cost >= (0)::numeric))
);

--
-- Name: purchase_return_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purchase_return_items (
    id uuid NOT NULL,
    purchase_return_id uuid NOT NULL,
    product_id uuid NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_cost numeric(12,2) NOT NULL,
    CONSTRAINT purchase_return_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT purchase_return_items_unit_cost_not_negative CHECK ((unit_cost >= (0)::numeric))
);

--
-- Name: purchase_returns; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purchase_returns (
    id uuid NOT NULL,
    purchase_id uuid NOT NULL,
    total numeric(14,2) NOT NULL,
    surplus_mode public.purchase_return_surplus_mode NOT NULL,
    reason text NOT NULL,
    idempotency_key text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT purchase_returns_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT purchase_returns_reason_not_blank CHECK ((btrim(reason) <> ''::text)),
    CONSTRAINT purchase_returns_total_not_negative CHECK ((total >= (0)::numeric))
);

--
-- Name: purchases; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purchases (
    id uuid NOT NULL,
    status public.purchase_status DEFAULT 'draft'::public.purchase_status NOT NULL,
    supplier_id uuid,
    supplier_name text,
    total numeric(14,2),
    created_by uuid NOT NULL,
    completed_by uuid,
    note text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    CONSTRAINT purchases_completed_has_supplier CHECK (((status <> 'completed'::public.purchase_status) OR ((supplier_id IS NOT NULL) AND (supplier_name IS NOT NULL)))),
    CONSTRAINT purchases_completed_has_timestamp CHECK (((status <> 'completed'::public.purchase_status) OR (completed_at IS NOT NULL))),
    CONSTRAINT purchases_completed_has_total CHECK (((status <> 'completed'::public.purchase_status) OR (total IS NOT NULL))),
    CONSTRAINT purchases_supplier_name_needs_its_supplier CHECK (((supplier_name IS NULL) OR (supplier_id IS NOT NULL))),
    CONSTRAINT purchases_total_not_negative CHECK (((total IS NULL) OR (total >= (0)::numeric)))
);

--
-- Name: sale_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sale_items (
    id uuid NOT NULL,
    sale_id uuid NOT NULL,
    product_id uuid NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_price numeric(12,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT sale_items_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT sale_items_unit_price_not_negative CHECK ((unit_price >= (0)::numeric))
);

--
-- Name: sales; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sales (
    id uuid NOT NULL,
    status public.sale_status DEFAULT 'draft'::public.sale_status NOT NULL,
    total numeric(14,2),
    created_by uuid NOT NULL,
    completed_by uuid,
    note text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    customer_id uuid,
    customer_name text,
    CONSTRAINT sales_completed_has_timestamp CHECK (((status <> 'completed'::public.sale_status) OR (completed_at IS NOT NULL))),
    CONSTRAINT sales_completed_has_total CHECK (((status <> 'completed'::public.sale_status) OR (total IS NOT NULL))),
    CONSTRAINT sales_customer_name_needs_its_customer CHECK (((customer_id IS NOT NULL) OR (customer_name IS NULL))),
    CONSTRAINT sales_total_not_negative CHECK (((total IS NULL) OR (total >= (0)::numeric)))
);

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
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT stock_movements_quantity_positive CHECK ((quantity > (0)::numeric)),
    CONSTRAINT stock_movements_unit_cost_not_negative CHECK (((unit_cost IS NULL) OR (unit_cost >= (0)::numeric)))
);

--
-- Name: supplier_account_allocations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.supplier_account_allocations (
    id uuid NOT NULL,
    entry_id uuid NOT NULL,
    purchase_id uuid NOT NULL,
    amount numeric(14,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT supplier_account_allocations_amount_positive CHECK ((amount > (0)::numeric))
);

--
-- Name: supplier_account_credit_refund_allocations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.supplier_account_credit_refund_allocations (
    id uuid NOT NULL,
    refund_entry_id uuid CONSTRAINT supplier_account_credit_refund_allocat_refund_entry_id_not_null NOT NULL,
    source_entry_id uuid CONSTRAINT supplier_account_credit_refund_allocat_source_entry_id_not_null NOT NULL,
    amount numeric(14,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT supplier_account_credit_refund_allocations_amount_positive CHECK ((amount > (0)::numeric))
);

--
-- Name: supplier_account_entries; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.supplier_account_entries (
    id uuid NOT NULL,
    supplier_id uuid NOT NULL,
    kind public.supplier_account_entry_kind NOT NULL,
    amount numeric(14,2) NOT NULL,
    purchase_id uuid,
    wallet_movement_id uuid,
    idempotency_key text,
    note text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    purchase_return_id uuid,
    idempotency_hash text,
    CONSTRAINT supplier_account_entries_amount_not_zero CHECK ((amount <> (0)::numeric)),
    CONSTRAINT supplier_account_entries_idempotency_hash_requires_key CHECK (((idempotency_hash IS NULL) OR ((idempotency_key IS NOT NULL) AND (btrim(idempotency_hash) <> ''::text)))),
    CONSTRAINT supplier_account_entries_idempotency_key_not_blank CHECK (((idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text))),
    CONSTRAINT supplier_account_entries_purchase_link CHECK (((kind = ANY (ARRAY['purchase_charge'::public.supplier_account_entry_kind, 'purchase_return'::public.supplier_account_entry_kind])) = (purchase_id IS NOT NULL))),
    CONSTRAINT supplier_account_entries_purchase_return_link CHECK (((kind = ANY (ARRAY['purchase_return'::public.supplier_account_entry_kind, 'purchase_return_credit'::public.supplier_account_entry_kind])) = (purchase_return_id IS NOT NULL))),
    CONSTRAINT supplier_account_entries_sign_matches_kind CHECK ((((kind = ANY (ARRAY['purchase_charge'::public.supplier_account_entry_kind, 'credit_refund'::public.supplier_account_entry_kind])) AND (amount > (0)::numeric)) OR ((kind = ANY (ARRAY['payment'::public.supplier_account_entry_kind, 'purchase_return'::public.supplier_account_entry_kind, 'purchase_return_credit'::public.supplier_account_entry_kind])) AND (amount < (0)::numeric)))),
    CONSTRAINT supplier_account_entries_wallet_link CHECK (((kind = ANY (ARRAY['payment'::public.supplier_account_entry_kind, 'credit_refund'::public.supplier_account_entry_kind])) = (wallet_movement_id IS NOT NULL)))
);

--
-- Name: suppliers; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.suppliers (
    id uuid NOT NULL,
    name text NOT NULL,
    tax_id text,
    email text,
    phone text,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    credit_limit numeric(14,2),
    CONSTRAINT suppliers_credit_limit_not_negative CHECK (((credit_limit IS NULL) OR (credit_limit >= (0)::numeric))),
    CONSTRAINT suppliers_email_not_blank CHECK (((email IS NULL) OR (btrim(email) <> ''::text))),
    CONSTRAINT suppliers_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT suppliers_phone_not_blank CHECK (((phone IS NULL) OR (btrim(phone) <> ''::text))),
    CONSTRAINT suppliers_tax_id_not_blank CHECK (((tax_id IS NULL) OR (btrim(tax_id) <> ''::text)))
);

--
-- Name: users; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.users (
    id uuid NOT NULL,
    email public.citext NOT NULL,
    password_hash text NOT NULL,
    role public.user_role NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT users_email_not_blank CHECK ((btrim((email)::text) <> ''::text)),
    CONSTRAINT users_password_hash_is_phc CHECK ((password_hash ~~ '$argon2%'::text))
);

--
-- Name: wallet_movements; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.wallet_movements (
    id uuid NOT NULL,
    wallet_id uuid NOT NULL,
    kind public.wallet_movement_kind NOT NULL,
    amount numeric(14,2) NOT NULL,
    sale_id uuid,
    payment_method_id uuid,
    note text,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    credit_note_id uuid,
    customer_id uuid,
    purchase_id uuid,
    supplier_id uuid,
    purchase_return_id uuid,
    CONSTRAINT wallet_movements_account_payment_is_complete CHECK (((kind <> ALL (ARRAY['account_payment'::public.wallet_movement_kind, 'account_payment_refund'::public.wallet_movement_kind])) OR ((customer_id IS NOT NULL) AND (payment_method_id IS NOT NULL)))),
    CONSTRAINT wallet_movements_amount_positive CHECK ((amount > (0)::numeric)),
    CONSTRAINT wallet_movements_at_most_one_entity_link CHECK ((num_nonnulls(sale_id, purchase_id, customer_id, supplier_id) <= 1)),
    CONSTRAINT wallet_movements_credit_note_only_for_sale_refunds CHECK (((kind = 'sale_refund'::public.wallet_movement_kind) OR (credit_note_id IS NULL))),
    CONSTRAINT wallet_movements_customer_link_only_for_account_kinds CHECK (((kind = ANY (ARRAY['account_payment'::public.wallet_movement_kind, 'account_payment_refund'::public.wallet_movement_kind])) OR (customer_id IS NULL))),
    CONSTRAINT wallet_movements_purchase_kind_is_complete CHECK (((kind <> ALL (ARRAY['purchase_payment'::public.wallet_movement_kind, 'purchase_refund'::public.wallet_movement_kind])) OR ((purchase_id IS NOT NULL) AND (payment_method_id IS NOT NULL)))),
    CONSTRAINT wallet_movements_purchase_link_only_for_purchase_kinds CHECK (((kind = ANY (ARRAY['purchase_payment'::public.wallet_movement_kind, 'purchase_refund'::public.wallet_movement_kind])) OR (purchase_id IS NULL))),
    CONSTRAINT wallet_movements_purchase_refund_names_its_return CHECK (((kind <> 'purchase_refund'::public.wallet_movement_kind) OR (purchase_return_id IS NOT NULL))),
    CONSTRAINT wallet_movements_purchase_return_only_for_purchase_refunds CHECK (((kind = 'purchase_refund'::public.wallet_movement_kind) OR (purchase_return_id IS NULL))),
    CONSTRAINT wallet_movements_sale_kind_is_complete CHECK (((kind <> ALL (ARRAY['sale_payment'::public.wallet_movement_kind, 'sale_refund'::public.wallet_movement_kind])) OR ((sale_id IS NOT NULL) AND (payment_method_id IS NOT NULL)))),
    CONSTRAINT wallet_movements_sale_link_only_for_sale_kinds CHECK (((kind = ANY (ARRAY['sale_payment'::public.wallet_movement_kind, 'sale_refund'::public.wallet_movement_kind])) OR (sale_id IS NULL))),
    CONSTRAINT wallet_movements_sale_refund_names_its_note CHECK (((kind <> 'sale_refund'::public.wallet_movement_kind) OR (credit_note_id IS NOT NULL))),
    CONSTRAINT wallet_movements_supplier_account_is_complete CHECK (((kind <> ALL (ARRAY['supplier_account_payment'::public.wallet_movement_kind, 'supplier_account_refund'::public.wallet_movement_kind])) OR ((supplier_id IS NOT NULL) AND (payment_method_id IS NOT NULL)))),
    CONSTRAINT wallet_movements_supplier_link_only_for_account_kinds CHECK (((kind = ANY (ARRAY['supplier_account_payment'::public.wallet_movement_kind, 'supplier_account_refund'::public.wallet_movement_kind])) OR (supplier_id IS NULL)))
);

--
-- Name: wallets; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.wallets (
    id uuid NOT NULL,
    name text NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT wallets_name_not_blank CHECK ((btrim(name) <> ''::text))
);
