-- Widen derived ledger balances and cumulative aggregate accumulators from
-- numeric(14,2) to numeric(20,2) so sums across many documents can exceed
-- MAX_AMOUNT without SQLSTATE 22003 overflow. Base table columns stay
-- numeric(14,2): only the derived views and trigger-local sum accumulators
-- change.

-- ============================================================================
-- Derived balance views
-- ============================================================================

DROP VIEW public.ledger_wallet_balances;

CREATE VIEW public.ledger_wallet_balances AS
SELECT
    w.id AS wallet_id,
    w.ledger_account_id AS account_id,
    COALESCE(SUM(jl.debit - jl.credit), 0)::numeric(20,2) AS balance
FROM public.wallets w
LEFT JOIN public.journal_lines jl ON jl.account_id = w.ledger_account_id
GROUP BY w.id, w.ledger_account_id;

DROP VIEW public.ledger_party_balances;

CREATE VIEW public.ledger_party_balances AS
SELECT
    la.id AS account_id,
    la.kind AS account_kind,
    COALESCE(l.balance, 0)::numeric(20,2) AS balance,
    COALESCE(l.charged, 0)::numeric(20,2) AS charged_total,
    COALESCE(l.credited, 0)::numeric(20,2) AS credited_total,
    (COALESCE(l.charged, 0) - COALESCE(t.allocated_to_charges, 0))::numeric(20,2) AS outstanding_total,
    (COALESCE(l.credited, 0) - COALESCE(s.allocated_from_sources, 0))::numeric(20,2) AS available_credit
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
                WHEN jl.line_kind IN ('payment', 'return_credit', 'price_credit')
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
      AND src.line_kind IN ('payment', 'return_credit', 'price_credit')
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

DROP VIEW public.ledger_expense_balances;

CREATE VIEW public.ledger_expense_balances AS
SELECT
    e.id AS expense_id,
    je.id AS accrual_entry_id,
    charge.charge_line_id AS charge_line_id,
    e.total,
    (rev.id IS NOT NULL) AS is_voided,
    COALESCE(p.paid_total, 0)::numeric(20,2) AS paid_total,
    CASE
        WHEN rev.id IS NOT NULL THEN 0::numeric(20,2)
        ELSE (e.total - COALESCE(p.paid_total, 0))::numeric(20,2)
    END AS outstanding_total,
    CASE
        WHEN rev.id IS NOT NULL THEN 'voided'::text
        WHEN COALESCE(p.paid_total, 0) = 0::numeric THEN 'pending'::text
        WHEN COALESCE(p.paid_total, 0) < e.total THEN 'partial'::text
        ELSE 'paid'::text
    END AS status
FROM public.expenses e
LEFT JOIN public.journal_entries je
    ON je.expense_id = e.id
    AND je.entry_type = 'expense'
LEFT JOIN public.journal_entries rev
    ON rev.reverses_entry_id = je.id
LEFT JOIN LATERAL (
    SELECT jl.id AS charge_line_id
    FROM public.journal_lines jl
    JOIN public.ledger_accounts la ON la.id = jl.account_id
    WHERE jl.entry_id = je.id
      AND jl.line_kind = 'charge'
      AND la.kind = 'expense_payable'
    LIMIT 1
) charge ON TRUE
LEFT JOIN LATERAL (
    SELECT SUM(a.amount) AS paid_total
    FROM public.ledger_allocations a
    JOIN public.journal_lines src ON src.id = a.source_line_id
    WHERE a.target_line_id = charge.charge_line_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries src_rev
          WHERE src_rev.reverses_entry_id = src.entry_id
      )
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries tgt_rev
          WHERE tgt_rev.reverses_entry_id = je.id
      )
) p ON TRUE;

DROP VIEW public.ledger_payroll_settlement_balances;

CREATE VIEW public.ledger_payroll_settlement_balances AS
SELECT
    ps.id AS settlement_id,
    ps.payroll_profile_id,
    ps.net_total,
    CASE
        WHEN rev.id IS NOT NULL THEN 0::numeric(20,2)
        ELSE COALESCE(p.paid_total, 0)::numeric(20,2)
    END AS paid_total,
    CASE
        WHEN rev.id IS NOT NULL THEN 0::numeric(20,2)
        ELSE (ps.net_total - COALESCE(p.paid_total, 0))::numeric(20,2)
    END AS outstanding_total,
    (rev.id IS NOT NULL) AS is_voided,
    CASE
        WHEN rev.id IS NOT NULL THEN 'voided'::text
        WHEN COALESCE(p.paid_total, 0) = 0::numeric THEN 'pending'::text
        WHEN COALESCE(p.paid_total, 0) < ps.net_total THEN 'partial'::text
        ELSE 'paid'::text
    END AS status
FROM public.payroll_settlements ps
LEFT JOIN public.journal_entries je
    ON je.payroll_settlement_id = ps.id
    AND je.entry_type = 'payroll'
LEFT JOIN public.journal_entries rev
    ON rev.reverses_entry_id = je.id
LEFT JOIN LATERAL (
    SELECT jl.id AS charge_line_id
    FROM public.journal_lines jl
    JOIN public.ledger_accounts la ON la.id = jl.account_id
    WHERE jl.entry_id = je.id
      AND jl.line_kind = 'charge'
      AND la.kind = 'employee_ap'
    LIMIT 1
) charge ON TRUE
LEFT JOIN LATERAL (
    SELECT SUM(a.amount) AS paid_total
    FROM public.ledger_allocations a
    JOIN public.journal_lines src ON src.id = a.source_line_id
    WHERE a.target_line_id = charge.charge_line_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries src_rev
          WHERE src_rev.reverses_entry_id = src.entry_id
      )
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries tgt_rev
          WHERE tgt_rev.reverses_entry_id = je.id
      )
) p ON TRUE;

DROP VIEW public.ledger_employee_balances;

CREATE VIEW public.ledger_employee_balances AS
SELECT
    pp.id AS payroll_profile_id,
    pp.user_id,
    pp.ledger_account_id,
    COALESCE(l.accrued_total, 0)::numeric(20,2) AS accrued_total,
    COALESCE(l.paid_total, 0)::numeric(20,2) AS paid_total,
    COALESCE(a.allocated_total, 0)::numeric(20,2) AS allocated_total,
    (COALESCE(l.accrued_total, 0) - COALESCE(a.allocated_total, 0))::numeric(20,2) AS payable_balance,
    (COALESCE(l.paid_total, 0) - COALESCE(a.allocated_total, 0))::numeric(20,2) AS advance_credit,
    (COALESCE(l.accrued_total, 0) - COALESCE(l.paid_total, 0))::numeric(20,2) AS net_balance
FROM public.payroll_profiles pp
LEFT JOIN LATERAL (
    SELECT
        SUM(CASE WHEN jl.line_kind = 'charge' THEN jl.credit ELSE 0 END) AS accrued_total,
        SUM(CASE WHEN jl.line_kind = 'payment' THEN jl.debit ELSE 0 END) AS paid_total
    FROM public.journal_lines jl
    JOIN public.journal_entries je ON je.id = jl.entry_id
    WHERE jl.account_id = pp.ledger_account_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = je.id
      )
) l ON TRUE
LEFT JOIN LATERAL (
    SELECT SUM(a.amount) AS allocated_total
    FROM public.ledger_allocations a
    JOIN public.journal_lines src ON src.id = a.source_line_id
    JOIN public.journal_lines tgt ON tgt.id = a.target_line_id
    WHERE src.account_id = pp.ledger_account_id
      AND tgt.account_id = pp.ledger_account_id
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
) a ON TRUE;

-- ============================================================================
-- Trigger/assertion functions with cumulative sum accumulators
-- ============================================================================

CREATE OR REPLACE FUNCTION public.assert_journal_entry_balanced(p_entry_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_entry_type public.journal_entry_type;
    v_reverses_id uuid;
    v_count bigint;
    v_debit numeric(20,2);
    v_credit numeric(20,2);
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

CREATE OR REPLACE FUNCTION public.ledger_allocations_fit_bounds() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_src_cap numeric(20,2);
    v_src_used numeric(20,2);
    v_tgt_cap numeric(20,2);
    v_tgt_used numeric(20,2);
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

CREATE OR REPLACE FUNCTION public.credit_notes_fit_sale_total() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_sale_status text;
    v_sale_total numeric(20,2);
    v_notes_total numeric(20,2);
    v_active_debit_notes_total numeric(20,2);
    v_allowed_total numeric(20,2);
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

    SELECT COALESCE(SUM(dn.total), 0)
    INTO v_active_debit_notes_total
    FROM public.debit_notes dn
    JOIN public.journal_entries je ON je.debit_note_id = dn.id
    WHERE dn.sale_id = NEW.sale_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = je.id
      );

    v_allowed_total := GREATEST(v_sale_total + v_active_debit_notes_total, 0::numeric);

    IF v_notes_total > v_allowed_total THEN
        RAISE EXCEPTION 'credit notes total (%) exceeds sale % total (%)',
            v_notes_total, NEW.sale_id, v_allowed_total;
    END IF;

    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.purchase_returns_fit_purchase_total() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_purchase_status text;
    v_purchase_total numeric(20,2);
    v_returns_total numeric(20,2);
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

CREATE OR REPLACE FUNCTION public.assert_payment_consistent(p_payment_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_payment record;
    v_tender_count bigint;
    v_tender_sum numeric(20,2);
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

CREATE OR REPLACE FUNCTION public.assert_payroll_settlement_items_match_totals() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_settlement_id uuid;
    v_header record;
    v_additions numeric(20,2);
    v_deductions numeric(20,2);
BEGIN
    IF TG_TABLE_NAME = 'payroll_settlements' THEN
        v_settlement_id := NEW.id;
    ELSE
        v_settlement_id := NEW.payroll_settlement_id;
    END IF;

    SELECT additions_total, deductions_total
    INTO v_header
    FROM public.payroll_settlements
    WHERE id = v_settlement_id;

    IF NOT FOUND THEN
        RETURN NULL;
    END IF;

    SELECT
        COALESCE(SUM(CASE WHEN kind = 'addition' THEN amount ELSE 0 END), 0)::numeric(20,2),
        COALESCE(SUM(CASE WHEN kind = 'deduction' THEN amount ELSE 0 END), 0)::numeric(20,2)
    INTO v_additions, v_deductions
    FROM public.payroll_settlement_items
    WHERE payroll_settlement_id = v_settlement_id;

    IF v_additions IS DISTINCT FROM v_header.additions_total
       OR v_deductions IS DISTINCT FROM v_header.deductions_total THEN
        RAISE EXCEPTION
            'payroll settlement % items totals (additions %, deductions %) do not match header totals (additions %, deductions %)',
            v_settlement_id, v_additions, v_deductions,
            v_header.additions_total, v_header.deductions_total;
    END IF;

    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.credit_note_items_fit_sale_line() RETURNS trigger
    LANGUAGE plpgsql AS $$
DECLARE
    v_unit_price numeric(12,2); v_sale_quantity numeric(12,3); v_active_item_deltas numeric(20,2);
    v_prior_credited_qty numeric(12,3); v_prior_credited_amount numeric(20,2); v_min_unit_price numeric(12,2); v_max_unit_price numeric(12,2);
    v_has_revalued_prior_credits boolean;
    v_line_effective_total numeric(20,2); v_remaining_value numeric(20,2); v_remaining_qty numeric(12,3);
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
    v_dn_id uuid; v_sale_id uuid; v_sale_total numeric(20,2); v_dn_total numeric(20,2); v_cn_total numeric(20,2);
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
