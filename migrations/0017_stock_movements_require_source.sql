-- Retire sourceless manual stock movements and tighten stock_adjustments
-- integrity invariants.

-- ============================================================================
-- Every new stock movement must carry its originating document foreign key.
-- ============================================================================
--
-- NOT VALID keeps legacy rows inserted before sourceless manual movements were
-- retired from breaking the upgrade, while PostgreSQL enforces the rule for
-- every new INSERT and UPDATE.

ALTER TABLE ONLY public.stock_movements
    ADD CONSTRAINT stock_movements_require_document_source CHECK (
        (reason = 'sale' AND sale_id IS NOT NULL)
        OR (reason = 'purchase' AND purchase_id IS NOT NULL)
        OR (reason IN ('adjustment', 'loss') AND stock_adjustment_id IS NOT NULL)
        OR reason NOT IN ('sale', 'purchase', 'adjustment', 'loss')
    ) NOT VALID;

-- ============================================================================
-- Reject items added to an already-reversed stock adjustment.
-- ============================================================================

CREATE OR REPLACE FUNCTION public.stock_adjustment_items_direction_matches_reason() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    header_reason public.stock_adjustment_reason;
    header_reversed_at timestamp with time zone;
BEGIN
    SELECT a.reason, a.reversed_at
    INTO header_reason, header_reversed_at
    FROM public.stock_adjustments a
    WHERE a.id = NEW.adjustment_id
    FOR SHARE OF a;

    IF NOT FOUND THEN
        RETURN NEW;
    END IF;

    IF header_reversed_at IS NOT NULL THEN
        RAISE EXCEPTION 'stock_adjustment_items cannot be added to a reversed stock adjustment'
            USING ERRCODE = 'check_violation';
    END IF;

    IF header_reason IN ('damage', 'expiration', 'loss') AND NEW.direction <> 'out' THEN
        RAISE EXCEPTION 'stock adjustment with reason % only allows out items', header_reason
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

-- ============================================================================
-- Drop the inert reversal idempotency index.
-- ============================================================================
--
-- `id` is already the primary key, so `(id, reversal_idempotency_key)` never
-- rejected a second key; single reversal is enforced by the
-- `stock_adjustments_no_rewrite` trigger.

DROP INDEX IF EXISTS public.stock_adjustments_reversal_idempotency_key_idx;
