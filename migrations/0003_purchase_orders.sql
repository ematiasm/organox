-- Purchase orders (Pedidos): stock maximums, preferred suppliers, order
-- supplier fallback setting, purchase-order documents, and their 1:1 link
-- from purchases.

-- ============================================================================
-- Products: max_stock with paired bounds and unit validation
-- ============================================================================

ALTER TABLE ONLY public.products
    ADD COLUMN max_stock numeric(12,3);

UPDATE public.products
SET max_stock = min_stock
WHERE min_stock IS NOT NULL;

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_max_stock_not_negative
    CHECK ((max_stock IS NULL) OR (max_stock >= (0)::numeric));

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_stock_bounds_paired
    CHECK ((min_stock IS NULL) = (max_stock IS NULL));

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_max_stock_gte_min_stock
    CHECK ((min_stock IS NULL) OR (max_stock >= min_stock));

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_service_has_no_max_stock
    CHECK ((kind <> 'service'::public.product_kind) OR (max_stock IS NULL));

CREATE OR REPLACE FUNCTION public.products_are_consistent_with_their_unit() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    unit_code              text;
    unit_allows_fractional boolean;
BEGIN
    IF NEW.unit_id IS NULL THEN
        RETURN NEW;
    END IF;
    IF NEW.min_stock IS NULL AND NEW.max_stock IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT u.code, u.allows_fractional
    INTO unit_code, unit_allows_fractional
    FROM public.product_units u
    WHERE u.id = NEW.unit_id;
    IF NOT FOUND THEN
        RETURN NEW;
    END IF;
    IF NOT unit_allows_fractional THEN
        IF NEW.min_stock IS NOT NULL AND NEW.min_stock <> trunc(NEW.min_stock) THEN
            RAISE EXCEPTION 'minimum stock must be a whole number in %', unit_code
                USING ERRCODE = 'check_violation';
        END IF;
        IF NEW.max_stock IS NOT NULL AND NEW.max_stock <> trunc(NEW.max_stock) THEN
            RAISE EXCEPTION 'maximum stock must be a whole number in %', unit_code
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

-- ============================================================================
-- Preferred supplier per product
-- ============================================================================

ALTER TABLE ONLY public.product_supplier_costs
    ADD COLUMN is_preferred boolean DEFAULT false NOT NULL;

CREATE UNIQUE INDEX product_supplier_costs_one_preferred_per_product
    ON public.product_supplier_costs USING btree (product_id)
    WHERE is_preferred;

-- ============================================================================
-- Settings: purchase-order supplier fallback
-- ============================================================================

ALTER TABLE ONLY public.app_settings
    ADD COLUMN order_supplier_fallback text DEFAULT 'last_supplier'::text NOT NULL;

ALTER TABLE ONLY public.app_settings
    ADD CONSTRAINT app_settings_order_supplier_fallback_check
    CHECK (order_supplier_fallback = ANY (ARRAY[
        'last_supplier'::text,
        'lowest_cost'::text,
        'manual'::text
    ]));

-- ============================================================================
-- Purchase orders (Pedidos)
-- ============================================================================

CREATE SEQUENCE public.purchase_orders_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

CREATE TABLE public.purchase_orders (
    id uuid NOT NULL,
    status text DEFAULT 'draft'::text NOT NULL,
    doc_number bigint,
    supplier_id uuid NOT NULL,
    supplier_name text,
    supplier_tax_id text,
    total numeric(14,2) DEFAULT 0.00 NOT NULL,
    note text,
    created_by uuid NOT NULL,
    confirmed_by uuid,
    cancelled_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    confirmed_at timestamp with time zone,
    cancelled_at timestamp with time zone,
    converted_at timestamp with time zone,
    CONSTRAINT purchase_orders_pkey PRIMARY KEY (id),
    CONSTRAINT purchase_orders_status_valid
        CHECK (status = ANY (ARRAY[
            'draft'::text,
            'confirmed'::text,
            'converted'::text,
            'cancelled'::text
        ])),
    CONSTRAINT purchase_orders_doc_number_matches_status
        CHECK (
            (status = 'draft'::text AND doc_number IS NULL)
            OR (status <> 'draft'::text AND doc_number IS NOT NULL)
        ),
    CONSTRAINT purchase_orders_doc_number_positive
        CHECK ((doc_number IS NULL) OR (doc_number > 0)),
    CONSTRAINT purchase_orders_supplier_name_not_blank
        CHECK ((supplier_name IS NULL) OR (btrim(supplier_name) <> ''::text)),
    CONSTRAINT purchase_orders_supplier_tax_id_not_blank
        CHECK ((supplier_tax_id IS NULL) OR (btrim(supplier_tax_id) <> ''::text)),
    CONSTRAINT purchase_orders_supplier_name_required
        CHECK ((status = 'draft'::text) OR (supplier_name IS NOT NULL)),
    CONSTRAINT purchase_orders_total_not_negative
        CHECK (total >= (0)::numeric),
    CONSTRAINT purchase_orders_status_audit_consistent
        CHECK (
            (status = 'draft'::text
                AND confirmed_at IS NULL AND confirmed_by IS NULL
                AND cancelled_at IS NULL AND cancelled_by IS NULL
                AND converted_at IS NULL)
            OR (status = 'confirmed'::text
                AND confirmed_at IS NOT NULL AND confirmed_by IS NOT NULL
                AND cancelled_at IS NULL AND cancelled_by IS NULL
                AND converted_at IS NULL)
            OR (status = 'converted'::text
                AND confirmed_at IS NOT NULL AND confirmed_by IS NOT NULL
                AND converted_at IS NOT NULL
                AND cancelled_at IS NULL AND cancelled_by IS NULL)
            OR (status = 'cancelled'::text
                AND confirmed_at IS NOT NULL AND confirmed_by IS NOT NULL
                AND cancelled_at IS NOT NULL AND cancelled_by IS NOT NULL
                AND converted_at IS NULL)
        )
);

ALTER SEQUENCE public.purchase_orders_doc_number_seq
    OWNED BY public.purchase_orders.doc_number;

ALTER TABLE ONLY public.purchase_orders
    ADD CONSTRAINT purchase_orders_supplier_id_fkey
    FOREIGN KEY (supplier_id) REFERENCES public.suppliers(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.purchase_orders
    ADD CONSTRAINT purchase_orders_created_by_fkey
    FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.purchase_orders
    ADD CONSTRAINT purchase_orders_confirmed_by_fkey
    FOREIGN KEY (confirmed_by) REFERENCES public.users(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.purchase_orders
    ADD CONSTRAINT purchase_orders_cancelled_by_fkey
    FOREIGN KEY (cancelled_by) REFERENCES public.users(id) ON DELETE RESTRICT;

CREATE UNIQUE INDEX purchase_orders_doc_number_unique
    ON public.purchase_orders USING btree (doc_number)
    WHERE (doc_number IS NOT NULL);

CREATE INDEX purchase_orders_status_idx
    ON public.purchase_orders USING btree (status);

CREATE INDEX purchase_orders_supplier_id_idx
    ON public.purchase_orders USING btree (supplier_id);

CREATE INDEX purchase_orders_created_by_idx
    ON public.purchase_orders USING btree (created_by);

CREATE TABLE public.purchase_order_items (
    id uuid NOT NULL,
    purchase_order_id uuid NOT NULL,
    product_id uuid NOT NULL,
    product_name text NOT NULL,
    sku text,
    unit_code text NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_cost numeric(12,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT purchase_order_items_pkey PRIMARY KEY (id),
    CONSTRAINT purchase_order_items_unique_product
        UNIQUE (purchase_order_id, product_id),
    CONSTRAINT purchase_order_items_product_name_not_blank
        CHECK (btrim(product_name) <> ''::text),
    CONSTRAINT purchase_order_items_sku_not_blank
        CHECK ((sku IS NULL) OR (btrim(sku) <> ''::text)),
    CONSTRAINT purchase_order_items_unit_code_not_blank
        CHECK (btrim(unit_code) <> ''::text),
    CONSTRAINT purchase_order_items_quantity_positive
        CHECK (quantity > (0)::numeric),
    CONSTRAINT purchase_order_items_unit_cost_positive
        CHECK (unit_cost > (0)::numeric)
);

ALTER TABLE ONLY public.purchase_order_items
    ADD CONSTRAINT purchase_order_items_purchase_order_id_fkey
    FOREIGN KEY (purchase_order_id) REFERENCES public.purchase_orders(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.purchase_order_items
    ADD CONSTRAINT purchase_order_items_product_id_fkey
    FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

CREATE INDEX purchase_order_items_product_id_idx
    ON public.purchase_order_items USING btree (product_id);

-- ============================================================================
-- Purchase link: 1:1 purchase per purchase order
-- ============================================================================

ALTER TABLE ONLY public.purchases
    ADD COLUMN purchase_order_id uuid;

ALTER TABLE ONLY public.purchases
    ADD CONSTRAINT purchases_purchase_order_id_fkey
    FOREIGN KEY (purchase_order_id) REFERENCES public.purchase_orders(id) ON DELETE RESTRICT;

CREATE UNIQUE INDEX purchases_one_per_purchase_order
    ON public.purchases USING btree (purchase_order_id)
    WHERE (purchase_order_id IS NOT NULL);

-- ============================================================================
-- Purchase order lifecycle, immutability, and item triggers
-- ============================================================================

CREATE TRIGGER purchase_orders_set_updated_at
    BEFORE UPDATE ON public.purchase_orders
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

CREATE TRIGGER purchase_order_items_set_updated_at
    BEFORE UPDATE ON public.purchase_order_items
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

CREATE TRIGGER purchase_order_items_check_quantities_are_valid
    BEFORE INSERT OR UPDATE ON public.purchase_order_items
    FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

CREATE FUNCTION public.purchase_orders_closed_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.status <> 'draft' THEN
            RAISE EXCEPTION 'closed purchase orders are immutable: cannot delete purchase order % with status %',
                OLD.id, OLD.status;
        END IF;
        RETURN OLD;
    END IF;

    IF OLD.status = 'draft' THEN
        IF NEW.status IN ('draft', 'confirmed') THEN
            RETURN NEW;
        END IF;
        RAISE EXCEPTION 'purchase order % cannot transition from draft to %: only draft -> confirmed is allowed',
            OLD.id, NEW.status;
    END IF;

    IF OLD.status = 'confirmed' AND NEW.status IN ('converted', 'cancelled') THEN
        IF NEW.id IS DISTINCT FROM OLD.id
           OR NEW.doc_number IS DISTINCT FROM OLD.doc_number
           OR NEW.supplier_id IS DISTINCT FROM OLD.supplier_id
           OR NEW.supplier_name IS DISTINCT FROM OLD.supplier_name
           OR NEW.supplier_tax_id IS DISTINCT FROM OLD.supplier_tax_id
           OR NEW.total IS DISTINCT FROM OLD.total
           OR NEW.note IS DISTINCT FROM OLD.note
           OR NEW.created_by IS DISTINCT FROM OLD.created_by
           OR NEW.created_at IS DISTINCT FROM OLD.created_at
           OR NEW.confirmed_by IS DISTINCT FROM OLD.confirmed_by
           OR NEW.confirmed_at IS DISTINCT FROM OLD.confirmed_at THEN
            RAISE EXCEPTION 'closed purchase orders are immutable: cannot change frozen fields of purchase order % (status: %)',
                OLD.id, OLD.status;
        END IF;
        RETURN NEW;
    END IF;

    IF OLD.status = 'confirmed' THEN
        RAISE EXCEPTION 'confirmed purchase orders are immutable: cannot update purchase order % with status %',
            OLD.id, OLD.status;
    END IF;

    RAISE EXCEPTION 'closed purchase orders are immutable: cannot % purchase order % with status %',
        TG_OP, OLD.id, OLD.status;
END;
$$;

CREATE TRIGGER purchase_orders_prevent_closed_mutation
    BEFORE DELETE OR UPDATE ON public.purchase_orders
    FOR EACH ROW EXECUTE FUNCTION public.purchase_orders_closed_are_immutable();

CREATE FUNCTION public.purchase_order_items_closed_order_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_status text;
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        SELECT status INTO v_status
        FROM public.purchase_orders
        WHERE id = OLD.purchase_order_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'purchase_order_items of closed purchase order % (status: %) are immutable: cannot %',
                OLD.purchase_order_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'INSERT' OR (TG_OP = 'UPDATE' AND NEW.purchase_order_id IS DISTINCT FROM OLD.purchase_order_id) THEN
        SELECT status INTO v_status
        FROM public.purchase_orders
        WHERE id = NEW.purchase_order_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'purchase_order_items of closed purchase order % (status: %) are immutable: cannot %',
                NEW.purchase_order_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER purchase_order_items_prevent_closed_mutation
    BEFORE INSERT OR DELETE OR UPDATE ON public.purchase_order_items
    FOR EACH ROW EXECUTE FUNCTION public.purchase_order_items_closed_order_are_immutable();
