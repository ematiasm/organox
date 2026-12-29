-- Debit notes module: unpaid-sale price-update settings, append-only debit
-- notes with proportional revaluation metadata, double-entry ledger wiring,
-- and effective-price credit-note ceilings.

-- ============================================================================
-- Owner-configurable unpaid-sale price update settings
-- ============================================================================

ALTER TABLE ONLY public.app_settings
    ADD COLUMN unpaid_sale_price_update_enabled boolean DEFAULT false NOT NULL;
ALTER TABLE ONLY public.app_settings
    ADD COLUMN unpaid_sale_price_update_timing text DEFAULT 'immediately'::text NOT NULL;
ALTER TABLE ONLY public.app_settings
    ADD COLUMN unpaid_sale_price_update_direction text DEFAULT 'up_only'::text NOT NULL;
ALTER TABLE ONLY public.app_settings
    ADD COLUMN unpaid_sale_price_update_allow_waive boolean DEFAULT true NOT NULL;

ALTER TABLE ONLY public.app_settings
    ADD CONSTRAINT app_settings_unpaid_sale_price_update_timing_check
    CHECK (unpaid_sale_price_update_timing IN ('immediately', 'after_due_date'));

ALTER TABLE ONLY public.app_settings
    ADD CONSTRAINT app_settings_unpaid_sale_price_update_direction_check
    CHECK (unpaid_sale_price_update_direction IN ('up_only', 'both'));

-- ============================================================================
-- Append-only debit notes and items
-- ============================================================================

CREATE SEQUENCE public.debit_notes_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

CREATE TABLE public.debit_notes (
    id uuid NOT NULL,
    doc_number bigint DEFAULT nextval('public.debit_notes_doc_number_seq'::regclass) NOT NULL,
    sale_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    customer_name text NOT NULL,
    customer_tax_id text,
    total numeric(12,2) NOT NULL,
    unpaid_ratio numeric(12,6) NOT NULL,
    baseline_basket_total numeric(12,2) NOT NULL,
    new_basket_total numeric(12,2) NOT NULL,
    trigger_source text NOT NULL,
    note text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT debit_notes_pkey PRIMARY KEY (id),
    CONSTRAINT debit_notes_doc_number_unique UNIQUE (doc_number),
    CONSTRAINT debit_notes_doc_number_positive CHECK (doc_number > 0),
    CONSTRAINT debit_notes_customer_name_not_blank CHECK (btrim(customer_name) <> ''::text),
    CONSTRAINT debit_notes_customer_tax_id_not_blank CHECK (
        customer_tax_id IS NULL OR btrim(customer_tax_id) <> ''::text
    ),
    CONSTRAINT debit_notes_total_nonzero CHECK (total <> 0::numeric),
    CONSTRAINT debit_notes_unpaid_ratio_range CHECK (
        unpaid_ratio > 0::numeric AND unpaid_ratio <= 1::numeric
    ),
    CONSTRAINT debit_notes_baseline_basket_total_positive CHECK (
        baseline_basket_total > 0::numeric
    ),
    CONSTRAINT debit_notes_new_basket_total_non_negative CHECK (
        new_basket_total >= 0::numeric
    ),
    CONSTRAINT debit_notes_trigger_source_valid CHECK (
        trigger_source IN ('receipt', 'manual_customer', 'manual_batch')
    ),
    CONSTRAINT debit_notes_note_not_blank CHECK (
        note IS NULL OR btrim(note) <> ''::text
    )
);

ALTER SEQUENCE public.debit_notes_doc_number_seq
    OWNED BY public.debit_notes.doc_number;

ALTER TABLE ONLY public.debit_notes
    ADD CONSTRAINT debit_notes_sale_id_fkey
    FOREIGN KEY (sale_id) REFERENCES public.sales(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.debit_notes
    ADD CONSTRAINT debit_notes_customer_id_fkey
    FOREIGN KEY (customer_id) REFERENCES public.customers(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.debit_notes
    ADD CONSTRAINT debit_notes_created_by_fkey
    FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

CREATE INDEX debit_notes_sale_id_idx
    ON public.debit_notes USING btree (sale_id);

CREATE INDEX debit_notes_customer_id_idx
    ON public.debit_notes USING btree (customer_id);

CREATE TABLE public.debit_note_items (
    id uuid NOT NULL,
    debit_note_id uuid NOT NULL,
    sale_id uuid NOT NULL,
    sale_item_id uuid NOT NULL,
    product_id uuid NOT NULL,
    product_name text NOT NULL,
    sku text,
    unit_code text NOT NULL,
    net_quantity numeric(12,3) NOT NULL,
    previous_unit_price numeric(12,2) NOT NULL,
    new_unit_price numeric(12,2) NOT NULL,
    delta_amount numeric(12,2) NOT NULL,
    CONSTRAINT debit_note_items_pkey PRIMARY KEY (id),
    CONSTRAINT debit_note_items_unique_sale_item UNIQUE (debit_note_id, sale_item_id),
    CONSTRAINT debit_note_items_product_name_not_blank CHECK (
        btrim(product_name) <> ''::text
    ),
    CONSTRAINT debit_note_items_sku_not_blank CHECK (
        sku IS NULL OR btrim(sku) <> ''::text
    ),
    CONSTRAINT debit_note_items_unit_code_not_blank CHECK (
        btrim(unit_code) <> ''::text
    ),
    CONSTRAINT debit_note_items_net_quantity_positive CHECK (
        net_quantity > 0::numeric
    ),
    CONSTRAINT debit_note_items_previous_unit_price_non_negative CHECK (
        previous_unit_price >= 0::numeric
    ),
    CONSTRAINT debit_note_items_new_unit_price_non_negative CHECK (
        new_unit_price >= 0::numeric
    )
);

ALTER TABLE ONLY public.debit_note_items
    ADD CONSTRAINT debit_note_items_debit_note_id_fkey
    FOREIGN KEY (debit_note_id) REFERENCES public.debit_notes(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.debit_note_items
    ADD CONSTRAINT debit_note_items_sale_id_fkey
    FOREIGN KEY (sale_id) REFERENCES public.sales(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.debit_note_items
    ADD CONSTRAINT debit_note_items_sale_item_id_fkey
    FOREIGN KEY (sale_item_id) REFERENCES public.sale_items(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.debit_note_items
    ADD CONSTRAINT debit_note_items_product_id_fkey
    FOREIGN KEY (product_id) REFERENCES public.products(id) ON DELETE RESTRICT;

CREATE INDEX debit_note_items_debit_note_id_idx
    ON public.debit_note_items USING btree (debit_note_id);

CREATE INDEX debit_note_items_sale_item_id_idx
    ON public.debit_note_items USING btree (sale_item_id);

CREATE FUNCTION public.debit_notes_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a new debit note instead of rewriting history',
        TG_TABLE_NAME;
END;
$$;

CREATE TRIGGER debit_notes_no_update
    BEFORE DELETE OR UPDATE ON public.debit_notes
    FOR EACH ROW EXECUTE FUNCTION public.debit_notes_are_append_only();

CREATE TRIGGER debit_note_items_no_update
    BEFORE DELETE OR UPDATE ON public.debit_note_items
    FOR EACH ROW EXECUTE FUNCTION public.debit_notes_are_append_only();

CREATE FUNCTION public.assert_debit_note_consistent() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_debit_note_id uuid;
    v_header record;
    v_item_count bigint;
    v_items_total numeric(12,2);
    v_sale record;
BEGIN
    IF TG_TABLE_NAME = 'debit_notes' THEN
        v_debit_note_id := NEW.id;
    ELSE
        v_debit_note_id := NEW.debit_note_id;
    END IF;

    SELECT sale_id, customer_id, total
    INTO v_header
    FROM public.debit_notes
    WHERE id = v_debit_note_id;

    IF NOT FOUND THEN
        RETURN NULL;
    END IF;

    SELECT COUNT(*), COALESCE(SUM(delta_amount), 0)::numeric(12,2)
    INTO v_item_count, v_items_total
    FROM public.debit_note_items
    WHERE debit_note_id = v_debit_note_id;

    IF v_item_count < 1 THEN
        RAISE EXCEPTION 'debit note % must have at least 1 item', v_debit_note_id;
    END IF;

    IF v_items_total IS DISTINCT FROM v_header.total THEN
        RAISE EXCEPTION 'debit note % items delta sum (%) does not match total (%)',
            v_debit_note_id, v_items_total, v_header.total;
    END IF;

    IF EXISTS (
        SELECT 1
        FROM public.debit_note_items dni
        WHERE dni.debit_note_id = v_debit_note_id
          AND dni.sale_id <> v_header.sale_id
    ) THEN
        RAISE EXCEPTION 'debit note % item sale does not match header sale %',
            v_debit_note_id, v_header.sale_id;
    END IF;

    IF EXISTS (
        SELECT 1
        FROM public.debit_note_items dni
        JOIN public.sale_items si ON si.id = dni.sale_item_id
        WHERE dni.debit_note_id = v_debit_note_id
          AND si.sale_id <> v_header.sale_id
    ) THEN
        RAISE EXCEPTION 'debit note % item sale_item does not belong to sale %',
            v_debit_note_id, v_header.sale_id;
    END IF;

    SELECT status, customer_id
    INTO v_sale
    FROM public.sales
    WHERE id = v_header.sale_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'debit note % references missing sale %',
            v_debit_note_id, v_header.sale_id;
    END IF;

    IF v_sale.status <> 'completed' THEN
        RAISE EXCEPTION 'debit note % requires a completed sale', v_debit_note_id;
    END IF;

    IF v_sale.customer_id IS DISTINCT FROM v_header.customer_id THEN
        RAISE EXCEPTION 'debit note % customer does not match sale customer',
            v_debit_note_id;
    END IF;

    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER debit_notes_consistent
    AFTER INSERT ON public.debit_notes
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.assert_debit_note_consistent();

CREATE CONSTRAINT TRIGGER debit_note_items_consistent
    AFTER INSERT ON public.debit_note_items
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.assert_debit_note_consistent();

-- ============================================================================
-- Journal entries: debit note source link
-- ============================================================================

ALTER TABLE ONLY public.journal_entries
    ADD COLUMN debit_note_id uuid;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_debit_note_id_fkey
    FOREIGN KEY (debit_note_id) REFERENCES public.debit_notes(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.journal_entries
    DROP CONSTRAINT journal_entries_single_source;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_single_source CHECK (
        num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                     expense_id, payroll_settlement_id, debit_note_id) <= 1
    );

ALTER TABLE ONLY public.journal_entries
    DROP CONSTRAINT journal_entries_source_matches_type;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_source_matches_type CHECK (
        (entry_type = 'sale_completion' AND sale_id IS NOT NULL)
        OR (entry_type = 'purchase_completion' AND purchase_id IS NOT NULL)
        OR (entry_type = 'credit_note' AND credit_note_id IS NOT NULL)
        OR (entry_type = 'purchase_return' AND purchase_return_id IS NOT NULL)
        OR (entry_type = 'debit_note' AND debit_note_id IS NOT NULL)
        OR (
            entry_type = 'expense'
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             payroll_settlement_id, debit_note_id) = 0
        )
        OR (
            entry_type = 'payment'
            AND (
                num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             expense_id, payroll_settlement_id, debit_note_id) = 0
                OR expense_id IS NOT NULL
                OR payroll_settlement_id IS NOT NULL
            )
        )
        OR (
            entry_type = 'payroll'
            AND payroll_settlement_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             expense_id, debit_note_id) = 0
        )
        OR (
            entry_type IN ('receipt', 'credit_refund', 'wallet_adjustment', 'reversal')
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             expense_id, payroll_settlement_id, debit_note_id) = 0
        )
    );

CREATE UNIQUE INDEX journal_entries_one_per_debit_note
    ON public.journal_entries USING btree (debit_note_id)
    WHERE (debit_note_id IS NOT NULL AND reverses_entry_id IS NULL);

-- ============================================================================
-- Ledger validation functions
-- ============================================================================

CREATE OR REPLACE FUNCTION public.journal_lines_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_entry_type public.journal_entry_type;
    v_reverses_entry_id uuid;
    v_expense_id uuid;
    v_payroll_settlement_id uuid;
    v_acct_kind public.ledger_account_kind;
    v_cp record;
    v_cp_entry_id uuid;
    v_pm_wallet_account_id uuid;
    v_profile_account_id uuid;
BEGIN
    SELECT entry_type, reverses_entry_id, expense_id, payroll_settlement_id
    INTO v_entry_type, v_reverses_entry_id, v_expense_id, v_payroll_settlement_id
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
            IF v_entry_type = 'expense' AND v_expense_id IS NOT NULL THEN
                IF NEW.payment_method_id IS NULL THEN
                    RAISE EXCEPTION 'wallet cash_leg for first-class expense requires payment_method_id';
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
            ELSIF NEW.line_kind IN ('payment', 'return_credit', 'price_credit') THEN
                IF NEW.credit <= 0 THEN
                    RAISE EXCEPTION 'customer_ar % line must post to credit', NEW.line_kind;
                END IF;
            ELSE
                RAISE EXCEPTION 'invalid line_kind % for customer_ar account', NEW.line_kind;
            END IF;

            IF NEW.line_kind IN ('payment', 'return_refund', 'credit_refund') AND NEW.counterpart_line_id IS NULL THEN
                RAISE EXCEPTION 'customer_ar % line requires counterpart_line_id pointing to its wallet cash_leg', NEW.line_kind;
            END IF;
            IF NEW.line_kind IN ('charge', 'return_credit', 'price_credit') AND NEW.counterpart_line_id IS NOT NULL THEN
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

        WHEN 'employee_ap' THEN
            IF NEW.payment_method_id IS NOT NULL THEN
                RAISE EXCEPTION 'employee_ap lines must not set payment_method_id';
            END IF;
            IF NEW.line_kind = 'charge' THEN
                IF NEW.credit <= 0 THEN
                    RAISE EXCEPTION 'employee_ap charge line must post to credit';
                END IF;
                IF NEW.counterpart_line_id IS NOT NULL THEN
                    RAISE EXCEPTION 'employee_ap charge line must not set counterpart_line_id';
                END IF;
            ELSIF NEW.line_kind = 'payment' THEN
                IF NEW.debit <= 0 THEN
                    RAISE EXCEPTION 'employee_ap payment line must post to debit';
                END IF;
                IF NEW.counterpart_line_id IS NULL THEN
                    RAISE EXCEPTION 'employee_ap payment line requires counterpart_line_id pointing to its wallet cash_leg';
                END IF;
            ELSIF NEW.line_kind = 'reversal_leg' THEN
                IF NEW.debit <= 0 AND NEW.credit <= 0 THEN
                    RAISE EXCEPTION 'employee_ap reversal_leg line must post to debit or credit';
                END IF;
                IF NEW.counterpart_line_id IS NOT NULL THEN
                    RAISE EXCEPTION 'employee_ap reversal_leg line must not set counterpart_line_id';
                END IF;
            ELSE
                RAISE EXCEPTION 'invalid line_kind % for employee_ap account', NEW.line_kind;
            END IF;

        WHEN 'expense_payable' THEN
            IF NEW.payment_method_id IS NOT NULL THEN
                RAISE EXCEPTION 'expense_payable lines must not set payment_method_id';
            END IF;
            IF NEW.line_kind = 'charge' THEN
                IF NEW.credit <= 0 THEN
                    RAISE EXCEPTION 'expense_payable charge line must post to credit';
                END IF;
                IF NEW.counterpart_line_id IS NOT NULL THEN
                    RAISE EXCEPTION 'expense_payable charge line must not set counterpart_line_id';
                END IF;
            ELSIF NEW.line_kind = 'payment' THEN
                IF NEW.debit <= 0 THEN
                    RAISE EXCEPTION 'expense_payable payment line must post to debit';
                END IF;
                IF NEW.counterpart_line_id IS NULL THEN
                    RAISE EXCEPTION 'expense_payable payment line requires counterpart_line_id pointing to its wallet cash_leg';
                END IF;
            ELSE
                RAISE EXCEPTION 'invalid line_kind % for expense_payable account', NEW.line_kind;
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

    IF v_entry_type = 'payroll' AND v_payroll_settlement_id IS NOT NULL THEN
        SELECT pp.ledger_account_id
        INTO v_profile_account_id
        FROM public.payroll_settlements ps
        JOIN public.payroll_profiles pp ON pp.id = ps.payroll_profile_id
        WHERE ps.id = v_payroll_settlement_id;

        IF FOUND THEN
            IF NEW.line_kind = 'charge' THEN
                IF v_acct_kind <> 'employee_ap'
                   OR NEW.account_id IS DISTINCT FROM v_profile_account_id THEN
                    RAISE EXCEPTION
                        'employee_ap charge line must post to payroll settlement profile account % (got account % of kind %)',
                        v_profile_account_id, NEW.account_id, v_acct_kind;
                END IF;
            ELSIF NEW.line_kind = 'expense_leg' THEN
                IF v_acct_kind <> 'expense'
                   OR NEW.account_id IS DISTINCT FROM '00000000-0000-4000-8000-000000000006'::uuid THEN
                    RAISE EXCEPTION
                        'payroll expense_leg line must post to payroll_expenses account % (got account % of kind %)',
                        '00000000-0000-4000-8000-000000000006'::uuid, NEW.account_id, v_acct_kind;
                END IF;
            ELSE
                RAISE EXCEPTION
                    'payroll entries only permit expense_leg (payroll_expenses) and charge (employee_ap) lines (got %)',
                    NEW.line_kind;
            END IF;
        END IF;
    END IF;

    IF v_entry_type = 'payment' AND v_payroll_settlement_id IS NOT NULL THEN
        SELECT pp.ledger_account_id
        INTO v_profile_account_id
        FROM public.payroll_settlements ps
        JOIN public.payroll_profiles pp ON pp.id = ps.payroll_profile_id
        WHERE ps.id = v_payroll_settlement_id;

        IF FOUND THEN
            IF NEW.line_kind = 'payment' THEN
                IF v_acct_kind <> 'employee_ap'
                   OR NEW.account_id IS DISTINCT FROM v_profile_account_id THEN
                    RAISE EXCEPTION
                        'employee_ap payment line must post to payroll settlement profile account % (got account % of kind %)',
                        v_profile_account_id, NEW.account_id, v_acct_kind;
                END IF;
            ELSIF NEW.line_kind = 'cash_leg' THEN
                IF v_acct_kind <> 'wallet' THEN
                    RAISE EXCEPTION
                        'payroll settlement payment cash_leg line must post to a wallet account (got %)',
                        v_acct_kind;
                END IF;
            ELSE
                RAISE EXCEPTION
                    'linked payroll settlement payment entries only permit payment (employee_ap) and cash_leg (wallet) lines (got %)',
                    NEW.line_kind;
            END IF;
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION public.ledger_allocations_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_src record;
    v_tgt record;
BEGIN
    SELECT jl.account_id, jl.entry_id, jl.line_kind, je.expense_id, la.kind AS account_kind
    INTO v_src
    FROM public.journal_lines jl
    JOIN public.journal_entries je ON je.id = jl.entry_id
    JOIN public.ledger_accounts la ON la.id = jl.account_id
    WHERE jl.id = NEW.source_line_id;

    SELECT jl.account_id, jl.entry_id, jl.line_kind, je.expense_id, la.kind AS account_kind
    INTO v_tgt
    FROM public.journal_lines jl
    JOIN public.journal_entries je ON je.id = jl.entry_id
    JOIN public.ledger_accounts la ON la.id = jl.account_id
    WHERE jl.id = NEW.target_line_id;

    IF v_src.account_id IS DISTINCT FROM v_tgt.account_id THEN
        RAISE EXCEPTION 'ledger_allocations source and target lines must belong to the same account';
    END IF;
    IF v_src.account_kind NOT IN ('customer_ar', 'supplier_ap', 'expense_payable', 'employee_ap') THEN
        RAISE EXCEPTION
            'ledger_allocations only apply to customer_ar, supplier_ap, expense_payable, and employee_ap accounts';
    END IF;
    IF v_src.line_kind NOT IN ('payment', 'return_credit', 'price_credit') THEN
        RAISE EXCEPTION 'allocation source must be a payment, return_credit, or price_credit line (got %)', v_src.line_kind;
    END IF;
    IF v_tgt.line_kind NOT IN ('charge', 'return_refund', 'credit_refund') THEN
        RAISE EXCEPTION 'allocation target must be a charge, return_refund, or credit_refund line (got %)', v_tgt.line_kind;
    END IF;
    IF v_src.account_kind = 'expense_payable' THEN
        IF v_src.line_kind <> 'payment' OR v_tgt.line_kind <> 'charge' THEN
            RAISE EXCEPTION 'expense_payable allocations must link a payment line to a charge line';
        END IF;
        IF v_src.expense_id IS NULL
           OR v_tgt.expense_id IS NULL
           OR v_src.expense_id IS DISTINCT FROM v_tgt.expense_id THEN
            RAISE EXCEPTION 'expense_payable allocations must link payment and charge entries for the same expense';
        END IF;
    END IF;
    IF v_src.account_kind = 'employee_ap' THEN
        IF v_src.line_kind <> 'payment' OR v_tgt.line_kind <> 'charge' THEN
            RAISE EXCEPTION 'employee_ap allocations must link a payment line to a charge line';
        END IF;
    END IF;
    IF v_src.line_kind = 'price_credit' THEN
        IF v_src.account_kind <> 'customer_ar'
           OR v_tgt.account_kind <> 'customer_ar'
           OR v_tgt.line_kind <> 'charge' THEN
            RAISE EXCEPTION 'price_credit allocations must target a customer_ar charge line';
        END IF;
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

CREATE OR REPLACE FUNCTION public.ledger_allocations_fit_bounds() RETURNS trigger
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

-- ============================================================================
-- Derived balances include price_credit as credit-side debt cancellation
-- ============================================================================

CREATE OR REPLACE VIEW public.ledger_party_balances AS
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

-- ============================================================================
-- Credit notes use the sale's effective adjusted price and total ceiling
-- ============================================================================

CREATE OR REPLACE FUNCTION public.credit_notes_fit_sale_total() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_sale_status text;
    v_sale_total numeric(14,2);
    v_notes_total numeric(14,2);
    v_active_debit_notes_total numeric(14,2);
    v_allowed_total numeric(14,2);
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

CREATE OR REPLACE FUNCTION public.credit_note_items_fit_sale_line() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_unit_price numeric(12,2);
    v_sale_quantity numeric(12,3);
    v_active_item_deltas numeric(14,2);
    v_prior_credited_qty numeric(12,3); v_prior_credited_amount numeric(14,2);
    v_line_effective_total numeric(14,2); v_remaining_value numeric(14,2); v_remaining_qty numeric(12,3);
    v_min_unit_price numeric(12,2); v_max_unit_price numeric(12,2);
BEGIN
    SELECT si.unit_price, si.quantity
    INTO v_unit_price, v_sale_quantity
    FROM public.sale_items si
    WHERE si.id = NEW.sale_item_id
      AND si.sale_id = NEW.sale_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'sale item % does not exist on sale %', NEW.sale_item_id, NEW.sale_id;
    END IF;

    SELECT COALESCE(SUM(dni.delta_amount), 0)
    INTO v_active_item_deltas
    FROM public.debit_note_items dni
    JOIN public.debit_notes dn ON dn.id = dni.debit_note_id
    JOIN public.journal_entries je ON je.debit_note_id = dn.id
    WHERE dni.sale_item_id = NEW.sale_item_id
      AND dn.sale_id = NEW.sale_id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries rev
          WHERE rev.reverses_entry_id = je.id
      );

    SELECT COALESCE(SUM(cni.quantity), 0),
           COALESCE(SUM(ROUND(cni.quantity * cni.unit_price, 2)), 0)
    INTO v_prior_credited_qty, v_prior_credited_amount
    FROM public.credit_note_items cni
    WHERE cni.sale_item_id = NEW.sale_item_id
      AND cni.id <> NEW.id
      AND NOT EXISTS (
          SELECT 1
          FROM public.journal_entries je
          JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id
          WHERE je.credit_note_id = cni.credit_note_id
      );

    IF v_prior_credited_qty + NEW.quantity > v_sale_quantity THEN
        RAISE EXCEPTION 'credit note items quantity (%) exceeds sale item % quantity (%)',
            v_prior_credited_qty + NEW.quantity, NEW.sale_item_id, v_sale_quantity;
    END IF;

    IF v_active_item_deltas = 0 THEN
        IF NEW.unit_price <> v_unit_price THEN
            RAISE EXCEPTION 'credit note item unit_price (%) does not match sale item % unit_price (%)',
                NEW.unit_price, NEW.sale_item_id, v_unit_price;
        END IF;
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

    IF v_prior_credited_amount + ROUND(NEW.quantity * NEW.unit_price, 2) > v_line_effective_total THEN
        RAISE EXCEPTION 'credit note items total (%) exceeds sale item % effective total (%)',
            v_prior_credited_amount + ROUND(NEW.quantity * NEW.unit_price, 2), NEW.sale_item_id, v_line_effective_total USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.debit_note_reversal_fits_credit_notes() RETURNS trigger
    LANGUAGE plpgsql AS $$
DECLARE
    v_dn_id uuid; v_sale_id uuid; v_sale_total numeric(14,2);
    v_dn_total numeric(14,2); v_cn_total numeric(14,2);
BEGIN
    IF NEW.entry_type <> 'reversal' OR NEW.reverses_entry_id IS NULL THEN RETURN NEW; END IF;
    SELECT orig.debit_note_id INTO v_dn_id FROM public.journal_entries orig WHERE orig.id = NEW.reverses_entry_id;
    IF v_dn_id IS NULL THEN RETURN NEW; END IF;
    SELECT dn.sale_id, s.total INTO v_sale_id, v_sale_total
    FROM public.debit_notes dn JOIN public.sales s ON s.id = dn.sale_id WHERE dn.id = v_dn_id;
    IF NOT FOUND THEN RETURN NEW; END IF;
    SELECT
        (SELECT COALESCE(SUM(dn.total), 0) FROM public.debit_notes dn JOIN public.journal_entries je ON je.debit_note_id = dn.id
         WHERE dn.sale_id = v_sale_id AND NOT EXISTS (SELECT 1 FROM public.journal_entries rev WHERE rev.reverses_entry_id = je.id)),
        (SELECT COALESCE(SUM(cn.total), 0) FROM public.credit_notes cn WHERE cn.sale_id = v_sale_id
         AND NOT EXISTS (SELECT 1 FROM public.journal_entries je JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id WHERE je.credit_note_id = cn.id))
    INTO v_dn_total, v_cn_total;
    IF v_cn_total > GREATEST(v_sale_total + v_dn_total, 0::numeric) THEN
        RAISE EXCEPTION 'reversing debit note % leaves credit notes total (%) above sale % total (%)',
            v_dn_id, v_cn_total, v_sale_id, GREATEST(v_sale_total + v_dn_total, 0::numeric) USING ERRCODE = '23514';
    END IF;
    IF EXISTS (
        SELECT 1 FROM (SELECT DISTINCT dni.sale_item_id FROM public.debit_note_items dni WHERE dni.debit_note_id = v_dn_id) it
        JOIN public.sale_items si ON si.id = it.sale_item_id
        WHERE (SELECT COALESCE(SUM(ROUND(cni.quantity * cni.unit_price, 2)), 0) FROM public.credit_note_items cni WHERE cni.sale_item_id = it.sale_item_id
                 AND NOT EXISTS (SELECT 1 FROM public.journal_entries je JOIN public.journal_entries rev ON rev.reverses_entry_id = je.id WHERE je.credit_note_id = cni.credit_note_id))
            > GREATEST(ROUND(si.unit_price * si.quantity, 2) + COALESCE((SELECT SUM(dni.delta_amount) FROM public.debit_note_items dni
                JOIN public.debit_notes dn ON dn.id = dni.debit_note_id JOIN public.journal_entries je ON je.debit_note_id = dn.id
                WHERE dni.sale_item_id = it.sale_item_id AND dn.sale_id = v_sale_id
                  AND NOT EXISTS (SELECT 1 FROM public.journal_entries rev WHERE rev.reverses_entry_id = je.id)), 0), 0::numeric)
    ) THEN
        RAISE EXCEPTION 'reversing debit note % leaves credit notes above restored sale item cap', v_dn_id USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE CONSTRAINT TRIGGER debit_note_reversal_fits_credit_notes_check
    AFTER INSERT ON public.journal_entries DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.debit_note_reversal_fits_credit_notes();
