-- Product units of measure, and quantity rules enforced by the database.
--
-- `products.unit_id` says how a product is measured. The seeded `unit`
-- (whole numbers only) is the default, so every existing product keeps
-- today's behaviour unless it is explicitly assigned a measured unit such
-- as `g` or `kg`. Services may carry any unit for display: they never reach
-- a quantity table, and the triggers below keep it that way.
--
-- The preflight at the top refuses to bury fractional history under the
-- whole-quantity default: it never guesses a unit for someone else's data.
-- If it aborts, the resolution is a mechanical follow-up migration that
-- seeds the units the shop needs and assigns them per product before this
-- migration is re-applied, because the ledgers are append-only and their
-- quantities cannot be rewritten. The quantity triggers are named
-- `*_check_quantities_are_valid` so they sort (and therefore fire) before
-- the closed-document mutation triggers on the same tables: a service or
-- a fractional quantity is reported as such, not as a closed-document
-- mutation.

--
-- Name: preflight fractional quantities; Type: DO; Schema: public; Owner: -
--

DO $$
DECLARE
    offenders text;
    min_stock_offenders text;
    services_with_history text;
BEGIN
    SELECT
        string_agg(
            format('%s (id: %s, table: %s, rows: %s)', product_name, product_id, table_name, row_count),
            E'\n'
        ) FILTER (WHERE table_name <> 'products.min_stock'),
        string_agg(
            format('%s (id: %s, min_stock: %s)', product_name, product_id, row_count),
            E'\n'
        ) FILTER (WHERE table_name = 'products.min_stock')
    INTO offenders, min_stock_offenders
    FROM (
        SELECT p.id AS product_id, p.name AS product_name, 'stock_movements' AS table_name, count(*) AS row_count
        FROM public.stock_movements t
        JOIN public.products p ON p.id = t.product_id
        WHERE t.quantity <> trunc(t.quantity)
        GROUP BY p.id, p.name
        UNION ALL
        SELECT p.id, p.name, 'sale_items', count(*)
        FROM public.sale_items t
        JOIN public.products p ON p.id = t.product_id
        WHERE t.quantity <> trunc(t.quantity)
        GROUP BY p.id, p.name
        UNION ALL
        SELECT p.id, p.name, 'purchase_items', count(*)
        FROM public.purchase_items t
        JOIN public.products p ON p.id = t.product_id
        WHERE t.quantity <> trunc(t.quantity)
        GROUP BY p.id, p.name
        UNION ALL
        SELECT p.id, p.name, 'credit_note_items', count(*)
        FROM public.credit_note_items t
        JOIN public.products p ON p.id = t.product_id
        WHERE t.quantity <> trunc(t.quantity)
        GROUP BY p.id, p.name
        UNION ALL
        SELECT p.id, p.name, 'purchase_return_items', count(*)
        FROM public.purchase_return_items t
        JOIN public.products p ON p.id = t.product_id
        WHERE t.quantity <> trunc(t.quantity)
        GROUP BY p.id, p.name
        UNION ALL
        SELECT p.id, p.name, 'products.min_stock', p.min_stock
        FROM public.products p
        WHERE p.min_stock IS NOT NULL AND p.min_stock <> trunc(p.min_stock)
    ) AS fractional;
    IF offenders IS NOT NULL THEN
        RAISE EXCEPTION 'Cannot apply migration 0016: these products already record fractional quantities and their unit cannot be guessed. Because the ledgers are append-only, assign a measured unit to each one in a follow-up migration before re-applying 0016. Affected products:%',
            E'\n' || offenders;
    END IF;
    IF min_stock_offenders IS NOT NULL THEN
        RAISE EXCEPTION 'Cannot apply migration 0016: these products have a fractional minimum stock that a whole-number unit cannot express. Round each minimum to a whole number (a plain UPDATE, no schema change is needed) and re-apply 0016. Affected products:%',
            E'\n' || min_stock_offenders;
    END IF;

    -- Quantities already owned by a service are the invalid state this
    -- migration exists to stop. They are not ours to delete and the unit is
    -- irrelevant to them, so report them instead of failing: the new
    -- triggers refuse only future writes.
    SELECT string_agg(format('%s (id: %s)', p.name, p.id), E'\n')
    INTO services_with_history
    FROM public.products p
    WHERE p.kind = 'service'
      AND (EXISTS (SELECT 1 FROM public.stock_movements WHERE product_id = p.id)
        OR EXISTS (SELECT 1 FROM public.sale_items WHERE product_id = p.id)
        OR EXISTS (SELECT 1 FROM public.purchase_items WHERE product_id = p.id)
        OR EXISTS (SELECT 1 FROM public.credit_note_items WHERE product_id = p.id)
        OR EXISTS (SELECT 1 FROM public.purchase_return_items WHERE product_id = p.id));
    IF services_with_history IS NOT NULL THEN
        RAISE NOTICE 'Migration 0016 does not remove quantity rows already owned by service products: only future writes are refused now. Reconcile these by hand:%',
            E'\n' || services_with_history;
    END IF;
END $$;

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
    CONSTRAINT product_units_code_not_blank CHECK ((btrim(code) <> ''::text)),
    CONSTRAINT product_units_code_trimmed CHECK ((code = btrim(code))),
    CONSTRAINT product_units_code_length CHECK ((char_length(code) <= 16)),
    CONSTRAINT product_units_name_not_blank CHECK ((btrim(name) <> ''::text)),
    CONSTRAINT product_units_name_trimmed CHECK ((name = btrim(name)))
);

--
-- Name: product_units product_units_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.product_units
    ADD CONSTRAINT product_units_pkey PRIMARY KEY (id);

--
-- Name: product_units product_units_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER product_units_set_updated_at BEFORE UPDATE ON public.product_units FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: product_units_code_unique; Type: INDEX; Schema: public; Owner: -
--

-- Case-insensitive unique code across active and inactive units so
-- reactivating an inactive unit can never collide with a newer one.
CREATE UNIQUE INDEX product_units_code_unique ON public.product_units USING btree (lower(code));

--
-- Name: product_units_name_unique; Type: INDEX; Schema: public; Owner: -
--

-- Case-insensitive unique name across active and inactive units, same
-- reason as the code above.
CREATE UNIQUE INDEX product_units_name_unique ON public.product_units USING btree (lower(name));

--
-- Name: product_units seeds; Type: INSERT; Schema: public; Owner: -
--

-- Fixed UUIDs keep the migration deterministic. `code` and `name` are both
-- the symbol: unit names are operator data and are never translated.
INSERT INTO public.product_units (id, code, name, allows_fractional) VALUES
    ('11111111-1111-4111-8111-111111111111', 'unit', 'unit', false),
    ('22222222-2222-4222-8222-222222222222', 'g', 'g', true),
    ('33333333-3333-4333-8333-333333333333', 'kg', 'kg', true),
    ('44444444-4444-4444-8444-444444444444', 'ml', 'ml', true),
    ('55555555-5555-4555-8555-555555555555', 'l', 'l', true),
    ('66666666-6666-4666-8666-666666666666', 'm', 'm', true);

--
-- Name: products unit_id; Type: COLUMN; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD COLUMN unit_id uuid DEFAULT '11111111-1111-4111-8111-111111111111'::uuid NOT NULL;

--
-- Name: COLUMN products.unit_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.unit_id IS 'Unit of measure this product or service is measured in. The seeded whole-number unit is the default, so existing products keep whole quantities; services carry a unit for display only and never record quantities.';

--
-- Name: products products_unit_id_fkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.products
    ADD CONSTRAINT products_unit_id_fkey FOREIGN KEY (unit_id) REFERENCES public.product_units(id) ON DELETE RESTRICT;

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
-- Name: stock_movements_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER stock_movements_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.stock_movements FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--
-- Name: sale_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sale_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.sale_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--
-- Name: purchase_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.purchase_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--
-- Name: credit_note_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER credit_note_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.credit_note_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

--
-- Name: purchase_return_items_check_quantities_are_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_return_items_check_quantities_are_valid BEFORE INSERT OR UPDATE ON public.purchase_return_items FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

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
-- Name: products products_are_consistent_with_their_unit; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER products_are_consistent_with_their_unit BEFORE INSERT OR UPDATE ON public.products FOR EACH ROW EXECUTE FUNCTION public.products_are_consistent_with_their_unit();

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
-- Name: products products_keep_their_quantity_history_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER products_keep_their_quantity_history_valid BEFORE UPDATE ON public.products FOR EACH ROW WHEN (OLD.kind IS DISTINCT FROM NEW.kind OR OLD.unit_id IS DISTINCT FROM NEW.unit_id) EXECUTE FUNCTION public.products_keep_their_quantity_history_valid();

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
-- Name: product_units product_units_keep_their_identity; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER product_units_keep_their_identity BEFORE UPDATE OR DELETE ON public.product_units FOR EACH ROW EXECUTE FUNCTION public.product_units_keep_their_identity();
