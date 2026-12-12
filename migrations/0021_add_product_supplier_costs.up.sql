-- Per-supplier product cost history (previous and current unit cost).
--
-- Tracks the latest positive unit cost paid to each supplier for each product,
-- together with the immediately preceding distinct unit cost. Updated
-- atomically when a purchase completes; lines with `unit_cost = 0` (bonuses or
-- free samples) are ignored so they never overwrite real supplier pricing.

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
    updated_at timestamp with time zone NOT NULL DEFAULT now(),
    CONSTRAINT product_supplier_costs_pkey PRIMARY KEY (product_id, supplier_id),
    CONSTRAINT product_supplier_costs_current_cost_check CHECK (current_cost > 0),
    CONSTRAINT product_supplier_costs_previous_cost_check CHECK (previous_cost IS NULL OR previous_cost > 0),
    CONSTRAINT product_supplier_costs_product_id_fkey FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT,
    CONSTRAINT product_supplier_costs_supplier_id_fkey FOREIGN KEY (supplier_id) REFERENCES public.suppliers(id) ON DELETE RESTRICT,
    CONSTRAINT product_supplier_costs_last_purchase_id_fkey FOREIGN KEY (last_purchase_id) REFERENCES public.purchases(id) ON DELETE RESTRICT
);

--
-- Name: TABLE product_supplier_costs; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.product_supplier_costs IS 'Current and previous distinct positive unit cost for each (product, supplier) pair, updated from completed purchases.';

COMMENT ON COLUMN public.product_supplier_costs.current_cost IS 'Most recent positive unit cost paid to this supplier for this product.';
COMMENT ON COLUMN public.product_supplier_costs.previous_cost IS 'Immediately preceding distinct positive unit cost from this supplier, or NULL when only one cost has been recorded.';
COMMENT ON COLUMN public.product_supplier_costs.current_cost_updated_at IS 'Completion timestamp of the first purchase in the current cost run (unchanged when a repeat purchase carries the same cost).';
COMMENT ON COLUMN public.product_supplier_costs.last_purchase_id IS 'Most recent completed purchase with a positive unit cost for this (product, supplier) pair.';

--
-- Name: product_supplier_costs_supplier_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX product_supplier_costs_supplier_id_idx
    ON public.product_supplier_costs (supplier_id, product_id);

--
-- Name: product_supplier_costs product_supplier_costs_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER product_supplier_costs_set_updated_at
    BEFORE UPDATE ON public.product_supplier_costs
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Backfill from existing completed purchases with positive unit_cost.
-- Replays consecutive cost runs in (completed_at ASC, purchase_id ASC) order
-- so repeated purchases at the same price preserve previous_cost and the
-- timestamp when current_cost first took effect.
--

WITH ordered AS (
    SELECT
        pi.product_id,
        p.supplier_id,
        pi.unit_cost,
        p.completed_at,
        p.id AS purchase_id,
        LAG(pi.unit_cost) OVER (
            PARTITION BY pi.product_id, p.supplier_id
            ORDER BY p.completed_at ASC, p.id ASC
        ) AS prev_in_run,
        ROW_NUMBER() OVER (
            PARTITION BY pi.product_id, p.supplier_id
            ORDER BY p.completed_at DESC, p.id DESC
        ) AS rev_rn
    FROM public.purchase_items pi
    JOIN public.purchases p ON p.id = pi.purchase_id
    WHERE p.status = 'completed'
      AND p.supplier_id IS NOT NULL
      AND p.completed_at IS NOT NULL
      AND pi.unit_cost > 0
),
latest AS (
    SELECT
        product_id,
        supplier_id,
        unit_cost AS current_cost,
        purchase_id AS last_purchase_id
    FROM ordered
    WHERE rev_rn = 1
),
transitions AS (
    SELECT
        product_id,
        supplier_id,
        unit_cost,
        completed_at,
        ROW_NUMBER() OVER (
            PARTITION BY product_id, supplier_id
            ORDER BY completed_at DESC, purchase_id DESC
        ) AS run_rn
    FROM ordered
    WHERE prev_in_run IS DISTINCT FROM unit_cost
)
INSERT INTO public.product_supplier_costs (
    product_id,
    supplier_id,
    current_cost,
    previous_cost,
    current_cost_updated_at,
    last_purchase_id
)
SELECT
    l.product_id,
    l.supplier_id,
    l.current_cost,
    t_prev.unit_cost AS previous_cost,
    t_curr.completed_at AS current_cost_updated_at,
    l.last_purchase_id
FROM latest l
JOIN transitions t_curr
    ON t_curr.product_id = l.product_id
   AND t_curr.supplier_id = l.supplier_id
   AND t_curr.run_rn = 1
LEFT JOIN transitions t_prev
    ON t_prev.product_id = l.product_id
   AND t_prev.supplier_id = l.supplier_id
   AND t_prev.run_rn = 2;
