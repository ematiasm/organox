-- Reconcile the line cap when active debit deltas net to zero after prior revalued credits.
ALTER TABLE public.credit_note_items ADD COLUMN IF NOT EXISTS line_total numeric(12,2) CHECK (line_total IS NULL OR line_total >= 0);

CREATE OR REPLACE FUNCTION public.credit_note_items_fit_sale_line() RETURNS trigger
    LANGUAGE plpgsql AS $$
DECLARE
    v_unit_price numeric(12,2); v_sale_quantity numeric(12,3); v_active_item_deltas numeric(14,2);
    v_prior_credited_qty numeric(12,3); v_prior_credited_amount numeric(14,2); v_min_unit_price numeric(12,2); v_max_unit_price numeric(12,2);
    v_has_revalued_prior_credits boolean;
    v_line_effective_total numeric(14,2); v_remaining_value numeric(14,2); v_remaining_qty numeric(12,3);
BEGIN
    SELECT si.unit_price, si.quantity INTO v_unit_price, v_sale_quantity FROM public.sale_items si WHERE si.id = NEW.sale_item_id AND si.sale_id = NEW.sale_id;
    IF NOT FOUND THEN RAISE EXCEPTION 'sale item % does not exist on sale %', NEW.sale_item_id, NEW.sale_id; END IF;
    SELECT COALESCE(SUM(dni.delta_amount), 0) INTO v_active_item_deltas FROM public.debit_note_items dni
    JOIN public.debit_notes dn ON dn.id = dni.debit_note_id JOIN public.journal_entries je ON je.debit_note_id = dn.id
    WHERE dni.sale_item_id = NEW.sale_item_id AND dn.sale_id = NEW.sale_id
      AND NOT EXISTS (SELECT 1 FROM public.journal_entries rev WHERE rev.reverses_entry_id = je.id);
    SELECT COALESCE(SUM(cni.quantity), 0), COALESCE(SUM(COALESCE(cni.line_total, ROUND(cni.quantity * cni.unit_price, 2))), 0), COALESCE(BOOL_OR(cni.unit_price <> v_unit_price), false)
    INTO v_prior_credited_qty, v_prior_credited_amount, v_has_revalued_prior_credits
    FROM public.credit_note_items cni
    WHERE cni.sale_item_id = NEW.sale_item_id AND cni.id <> NEW.id
      AND NOT EXISTS (
          SELECT 1 FROM public.journal_entries je
          JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id
          WHERE je.credit_note_id = cni.credit_note_id
      );
    IF v_prior_credited_qty + NEW.quantity > v_sale_quantity THEN
        RAISE EXCEPTION 'credit note items quantity (%) exceeds sale item % quantity (%)',
            v_prior_credited_qty + NEW.quantity, NEW.sale_item_id, v_sale_quantity;
    END IF;
    IF v_active_item_deltas = 0 AND NOT v_has_revalued_prior_credits THEN
        IF NEW.unit_price <> v_unit_price THEN
            RAISE EXCEPTION 'credit note item unit_price (%) does not match sale item % unit_price (%)',
                NEW.unit_price, NEW.sale_item_id, v_unit_price;
        END IF;
        IF NEW.line_total IS NOT NULL THEN RAISE EXCEPTION 'credit note item line_total (%) is only allowed after a debit-note revaluation', NEW.line_total USING ERRCODE = '23514'; END IF;
        RETURN NULL;
    END IF;
    v_remaining_qty := v_sale_quantity - v_prior_credited_qty;
    v_line_effective_total := GREATEST(ROUND(v_unit_price * v_sale_quantity, 2) + v_active_item_deltas, 0::numeric);
    v_remaining_value := GREATEST(v_line_effective_total - v_prior_credited_amount, 0::numeric);
    v_min_unit_price := FLOOR((v_remaining_value * 100::numeric) / v_remaining_qty) / 100::numeric;
    v_max_unit_price := CEIL((v_remaining_value * 100::numeric) / v_remaining_qty) / 100::numeric;
    IF NEW.unit_price < v_min_unit_price OR NEW.unit_price > v_max_unit_price THEN
        RAISE EXCEPTION 'credit note item unit_price (%) does not match sale item % unit_price range [%, %]',
            NEW.unit_price, NEW.sale_item_id, v_min_unit_price, v_max_unit_price USING ERRCODE = '23514';
    END IF;
    IF NEW.line_total IS NOT NULL AND (NEW.quantity <> v_remaining_qty OR NEW.line_total <> v_remaining_value) THEN RAISE EXCEPTION 'credit note item line_total (%) must equal remaining value (%) for remaining quantity (%)', NEW.line_total, v_remaining_value, v_remaining_qty USING ERRCODE = '23514'; END IF;
    IF v_prior_credited_amount + COALESCE(NEW.line_total, ROUND(NEW.quantity * NEW.unit_price, 2)) > v_line_effective_total THEN
        RAISE EXCEPTION 'credit note items total (%) exceeds sale item % effective total (%)',
            v_prior_credited_amount + COALESCE(NEW.line_total, ROUND(NEW.quantity * NEW.unit_price, 2)), NEW.sale_item_id, v_line_effective_total USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.debit_note_reversal_fits_credit_notes() RETURNS trigger
    LANGUAGE plpgsql AS $$
DECLARE
    v_dn_id uuid; v_sale_id uuid; v_sale_total numeric(14,2); v_dn_total numeric(14,2); v_cn_total numeric(14,2);
BEGIN
    IF NEW.entry_type <> 'reversal' OR NEW.reverses_entry_id IS NULL THEN RETURN NEW; END IF;
    SELECT orig.debit_note_id INTO v_dn_id FROM public.journal_entries orig WHERE orig.id = NEW.reverses_entry_id;
    IF v_dn_id IS NULL THEN RETURN NEW; END IF;
    SELECT dn.sale_id, s.total INTO v_sale_id, v_sale_total FROM public.debit_notes dn JOIN public.sales s ON s.id = dn.sale_id WHERE dn.id = v_dn_id;
    IF NOT FOUND THEN RETURN NEW; END IF;
    SELECT
        (SELECT COALESCE(SUM(dn.total), 0) FROM public.debit_notes dn JOIN public.journal_entries je ON je.debit_note_id = dn.id
         WHERE dn.sale_id = v_sale_id AND NOT EXISTS (SELECT 1 FROM public.journal_entries rev WHERE rev.reverses_entry_id = je.id)),
        (SELECT COALESCE(SUM(cn.total), 0) FROM public.credit_notes cn WHERE cn.sale_id = v_sale_id
         AND NOT EXISTS (SELECT 1 FROM public.journal_entries je JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id WHERE je.credit_note_id = cn.id))
    INTO v_dn_total, v_cn_total;
    IF v_cn_total > GREATEST(v_sale_total + v_dn_total, 0::numeric) THEN RAISE EXCEPTION 'reversing debit note % leaves credit notes total (%) above sale % total (%)', v_dn_id, v_cn_total, v_sale_id, GREATEST(v_sale_total + v_dn_total, 0::numeric) USING ERRCODE = '23514'; END IF;
    IF EXISTS (
        SELECT 1 FROM (SELECT DISTINCT dni.sale_item_id FROM public.debit_note_items dni WHERE dni.debit_note_id = v_dn_id) it
        JOIN public.sale_items si ON si.id = it.sale_item_id
        WHERE (SELECT COALESCE(SUM(COALESCE(cni.line_total, ROUND(cni.quantity * cni.unit_price, 2))), 0) FROM public.credit_note_items cni WHERE cni.sale_item_id = it.sale_item_id
                 AND NOT EXISTS (SELECT 1 FROM public.journal_entries je JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id WHERE je.credit_note_id = cni.credit_note_id))
            > GREATEST(ROUND(si.unit_price * si.quantity, 2) + COALESCE((SELECT SUM(dni.delta_amount) FROM public.debit_note_items dni
                JOIN public.debit_notes dn ON dn.id = dni.debit_note_id JOIN public.journal_entries je ON je.debit_note_id = dn.id
                WHERE dni.sale_item_id = it.sale_item_id AND dn.sale_id = v_sale_id
                  AND NOT EXISTS (SELECT 1 FROM public.journal_entries rev WHERE rev.reverses_entry_id = je.id)), 0), 0::numeric)
    ) THEN RAISE EXCEPTION 'reversing debit note % leaves credit notes above restored sale item cap', v_dn_id USING ERRCODE = '23514'; END IF;
    RETURN NEW;
END;
$$;
