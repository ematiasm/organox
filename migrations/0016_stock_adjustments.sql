-- Stock adjustments module: auditable, reversible adjustment documents,
-- generated `signed_quantity` single source of truth on `stock_movements`,
-- and typed `stock_adjustment_id` linkage.

-- ============================================================================
-- Stock adjustment documents and line items
-- ============================================================================

CREATE SEQUENCE public.stock_adjustments_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

CREATE TABLE public.stock_adjustments (
    id uuid NOT NULL,
    doc_number bigint DEFAULT nextval('public.stock_adjustments_doc_number_seq'::regclass) NOT NULL,
    reason public.stock_adjustment_reason NOT NULL,
    note text NOT NULL,
    idempotency_key text,
    idempotency_hash text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    reversed_at timestamp with time zone,
    reversed_by uuid,
    reversal_reason text,
    reversal_idempotency_key text,
    reversal_idempotency_hash text,
    CONSTRAINT stock_adjustments_pkey PRIMARY KEY (id),
    CONSTRAINT stock_adjustments_doc_number_unique UNIQUE (doc_number),
    CONSTRAINT stock_adjustments_doc_number_positive CHECK (doc_number > 0),
    CONSTRAINT stock_adjustments_note_not_blank CHECK (btrim(note) <> ''::text),
    CONSTRAINT stock_adjustments_idempotency_key_not_blank CHECK (
        idempotency_key IS NULL OR btrim(idempotency_key) <> ''::text
    ),
    CONSTRAINT stock_adjustments_idempotency_hash_not_blank CHECK (
        idempotency_hash IS NULL OR btrim(idempotency_hash) <> ''::text
    ),
    CONSTRAINT stock_adjustments_idempotency_pair CHECK (
        (idempotency_key IS NULL) = (idempotency_hash IS NULL)
    ),
    CONSTRAINT stock_adjustments_reversal_reason_not_blank CHECK (
        reversal_reason IS NULL OR btrim(reversal_reason) <> ''::text
    ),
    CONSTRAINT stock_adjustments_reversal_idempotency_key_not_blank CHECK (
        reversal_idempotency_key IS NULL OR btrim(reversal_idempotency_key) <> ''::text
    ),
    CONSTRAINT stock_adjustments_reversal_idempotency_hash_not_blank CHECK (
        reversal_idempotency_hash IS NULL OR btrim(reversal_idempotency_hash) <> ''::text
    ),
    CONSTRAINT stock_adjustments_reversal_fields_consistent CHECK (
        (
            reversed_at IS NULL
            AND reversed_by IS NULL
            AND reversal_reason IS NULL
            AND reversal_idempotency_key IS NULL
            AND reversal_idempotency_hash IS NULL
        )
        OR (
            reversed_at IS NOT NULL
            AND reversed_by IS NOT NULL
            AND reversal_reason IS NOT NULL
            AND ((reversal_idempotency_key IS NULL) = (reversal_idempotency_hash IS NULL))
        )
    )
);

ALTER SEQUENCE public.stock_adjustments_doc_number_seq
    OWNED BY public.stock_adjustments.doc_number;

ALTER TABLE ONLY public.stock_adjustments
    ADD CONSTRAINT stock_adjustments_created_by_fkey
    FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.stock_adjustments
    ADD CONSTRAINT stock_adjustments_reversed_by_fkey
    FOREIGN KEY (reversed_by) REFERENCES public.users(id) ON DELETE RESTRICT;

CREATE INDEX stock_adjustments_created_at_idx
    ON public.stock_adjustments USING btree (created_at DESC, id DESC);

CREATE INDEX stock_adjustments_reason_idx
    ON public.stock_adjustments USING btree (reason, created_at DESC, id DESC);

CREATE UNIQUE INDEX stock_adjustments_idempotency_key_idx
    ON public.stock_adjustments USING btree (idempotency_key)
    WHERE (idempotency_key IS NOT NULL);

CREATE UNIQUE INDEX stock_adjustments_reversal_idempotency_key_idx
    ON public.stock_adjustments USING btree (id, reversal_idempotency_key)
    WHERE (reversal_idempotency_key IS NOT NULL);

CREATE TABLE public.stock_adjustment_items (
    id uuid NOT NULL,
    adjustment_id uuid NOT NULL,
    product_id uuid NOT NULL,
    direction public.stock_adjustment_direction NOT NULL,
    quantity numeric(12,3) NOT NULL,
    unit_cost numeric(12,2),
    note text,
    CONSTRAINT stock_adjustment_items_pkey PRIMARY KEY (id),
    CONSTRAINT stock_adjustment_items_unique_product UNIQUE (adjustment_id, product_id),
    CONSTRAINT stock_adjustment_items_quantity_positive CHECK (quantity > 0::numeric),
    CONSTRAINT stock_adjustment_items_unit_cost_not_negative CHECK (
        unit_cost IS NULL OR unit_cost >= 0::numeric
    ),
    CONSTRAINT stock_adjustment_items_note_not_blank CHECK (
        note IS NULL OR btrim(note) <> ''::text
    )
);

ALTER TABLE ONLY public.stock_adjustment_items
    ADD CONSTRAINT stock_adjustment_items_adjustment_id_fkey
    FOREIGN KEY (adjustment_id) REFERENCES public.stock_adjustments(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.stock_adjustment_items
    ADD CONSTRAINT stock_adjustment_items_product_id_fkey
    FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

CREATE INDEX stock_adjustment_items_adjustment_id_idx
    ON public.stock_adjustment_items USING btree (adjustment_id);

CREATE INDEX stock_adjustment_items_product_id_idx
    ON public.stock_adjustment_items USING btree (product_id);

-- ============================================================================
-- Triggers: immutability, single reversal transition, reason/direction rules
-- ============================================================================

CREATE FUNCTION public.stock_adjustments_are_immutable_except_reversal() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'stock_adjustments is append-only: reverse the adjustment instead of deleting it'
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.reversed_at IS NOT NULL THEN
        RAISE EXCEPTION 'stock_adjustments cannot be modified once reversed'
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.reversed_at IS NULL
        OR NEW.id IS DISTINCT FROM OLD.id
        OR NEW.doc_number IS DISTINCT FROM OLD.doc_number
        OR NEW.reason IS DISTINCT FROM OLD.reason
        OR NEW.note IS DISTINCT FROM OLD.note
        OR NEW.idempotency_key IS DISTINCT FROM OLD.idempotency_key
        OR NEW.idempotency_hash IS DISTINCT FROM OLD.idempotency_hash
        OR NEW.created_by IS DISTINCT FROM OLD.created_by
        OR NEW.created_at IS DISTINCT FROM OLD.created_at
    THEN
        RAISE EXCEPTION 'stock_adjustments is append-only: only a single unreversed-to-reversed transition is permitted'
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER stock_adjustments_no_rewrite
    BEFORE UPDATE OR DELETE ON public.stock_adjustments
    FOR EACH ROW EXECUTE FUNCTION public.stock_adjustments_are_immutable_except_reversal();

CREATE FUNCTION public.stock_adjustment_items_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'stock_adjustment_items is append-only: reverse the stock adjustment instead of rewriting history'
        USING ERRCODE = 'check_violation';
END;
$$;

CREATE TRIGGER stock_adjustment_items_no_update
    BEFORE UPDATE OR DELETE ON public.stock_adjustment_items
    FOR EACH ROW EXECUTE FUNCTION public.stock_adjustment_items_are_append_only();

CREATE FUNCTION public.stock_adjustment_items_direction_matches_reason() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    header_reason public.stock_adjustment_reason;
BEGIN
    SELECT a.reason
    INTO header_reason
    FROM public.stock_adjustments a
    WHERE a.id = NEW.adjustment_id
    FOR SHARE OF a;

    IF NOT FOUND THEN
        RETURN NEW;
    END IF;

    IF header_reason IN ('damage', 'expiration', 'loss') AND NEW.direction <> 'out' THEN
        RAISE EXCEPTION 'stock adjustment with reason % only allows out items', header_reason
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER stock_adjustment_items_enforce_direction
    BEFORE INSERT ON public.stock_adjustment_items
    FOR EACH ROW EXECUTE FUNCTION public.stock_adjustment_items_direction_matches_reason();

CREATE TRIGGER stock_adjustment_items_quantity_valid
    BEFORE INSERT OR UPDATE OF product_id, quantity ON public.stock_adjustment_items
    FOR EACH ROW EXECUTE FUNCTION public.product_quantities_are_valid();

CREATE OR REPLACE FUNCTION public.products_keep_their_quantity_history_valid() RETURNS trigger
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
            OR EXISTS (SELECT 1 FROM public.purchase_return_items WHERE product_id = NEW.id)
            OR EXISTS (SELECT 1 FROM public.stock_adjustment_items WHERE product_id = NEW.id) THEN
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
                OR EXISTS (SELECT 1 FROM public.purchase_return_items WHERE product_id = NEW.id AND quantity <> trunc(quantity))
                OR EXISTS (SELECT 1 FROM public.stock_adjustment_items WHERE product_id = NEW.id AND quantity <> trunc(quantity)) THEN
                RAISE EXCEPTION 'the unit % does not allow fractions and this product already has fractional quantities', unit_code
                    USING ERRCODE = 'check_violation';
            END IF;
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

-- ============================================================================
-- Stock movements: generated `signed_quantity` and `stock_adjustment_id` FK
-- ============================================================================

ALTER TABLE ONLY public.stock_movements
    ADD COLUMN signed_quantity numeric(12,3) GENERATED ALWAYS AS (
        CASE reason
            WHEN 'purchase'                 THEN quantity
            WHEN 'return'                   THEN quantity
            WHEN 'purchase_return_reversal' THEN quantity
            WHEN 'adjustment'               THEN quantity
            WHEN 'loss_reversal'            THEN quantity
            WHEN 'adjustment_out_reversal'  THEN quantity
            WHEN 'sale'                     THEN -quantity
            WHEN 'purchase_return'          THEN -quantity
            WHEN 'credit_note_reversal'     THEN -quantity
            WHEN 'loss'                     THEN -quantity
            WHEN 'adjustment_out'           THEN -quantity
            WHEN 'adjustment_reversal'      THEN -quantity
        END
    ) STORED NOT NULL,
    ADD COLUMN stock_adjustment_id uuid;

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_stock_adjustment_id_fkey
    FOREIGN KEY (stock_adjustment_id) REFERENCES public.stock_adjustments(id) ON DELETE RESTRICT;

CREATE INDEX stock_movements_stock_adjustment_id_idx
    ON public.stock_movements USING btree (stock_adjustment_id)
    WHERE (stock_adjustment_id IS NOT NULL);

ALTER TABLE ONLY public.stock_movements
    DROP CONSTRAINT stock_movements_single_source,
    DROP CONSTRAINT stock_movements_source_matches_reason;

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_single_source CHECK (
        num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, stock_adjustment_id) <= 1
    ),
    ADD CONSTRAINT stock_movements_source_matches_reason CHECK (
        (reason = 'sale' AND purchase_id IS NULL AND credit_note_id IS NULL AND purchase_return_id IS NULL AND stock_adjustment_id IS NULL)
        OR (reason = 'purchase' AND sale_id IS NULL AND credit_note_id IS NULL AND purchase_return_id IS NULL AND stock_adjustment_id IS NULL)
        OR (reason IN ('return', 'credit_note_reversal') AND credit_note_id IS NOT NULL AND sale_id IS NULL AND purchase_id IS NULL AND purchase_return_id IS NULL AND stock_adjustment_id IS NULL)
        OR (reason IN ('purchase_return', 'purchase_return_reversal') AND purchase_return_id IS NOT NULL AND sale_id IS NULL AND purchase_id IS NULL AND credit_note_id IS NULL AND stock_adjustment_id IS NULL)
        OR (reason IN ('adjustment', 'loss') AND sale_id IS NULL AND purchase_id IS NULL AND credit_note_id IS NULL AND purchase_return_id IS NULL)
        OR (reason IN ('adjustment_out', 'adjustment_reversal', 'adjustment_out_reversal', 'loss_reversal') AND stock_adjustment_id IS NOT NULL AND sale_id IS NULL AND purchase_id IS NULL AND credit_note_id IS NULL AND purchase_return_id IS NULL)
    );
