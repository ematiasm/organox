-- Payroll module: employee payable control account, profiles, immutable
-- settlements with append-only items, ledger/payments wiring, and the
-- single-source payroll balance views.

-- ============================================================================
-- Control account: payroll_expenses and employee_ap constraints
-- ============================================================================

ALTER TABLE ONLY public.ledger_accounts
    DROP CONSTRAINT ledger_accounts_normal_side_matches_kind;

ALTER TABLE ONLY public.ledger_accounts
    ADD CONSTRAINT ledger_accounts_normal_side_matches_kind CHECK (
        (kind IN ('wallet', 'customer_ar', 'purchases', 'expense') AND normal_side = 'debit')
        OR (kind IN ('supplier_ap', 'revenue', 'adjustment', 'expense_payable', 'employee_ap') AND normal_side = 'credit')
    );

ALTER TABLE ONLY public.ledger_accounts
    DROP CONSTRAINT ledger_accounts_system_code_required;

ALTER TABLE ONLY public.ledger_accounts
    ADD CONSTRAINT ledger_accounts_system_code_required CHECK (
        (kind IN ('revenue', 'purchases', 'expense', 'adjustment', 'expense_payable')
            AND code IS NOT NULL AND btrim(code) <> '')
        OR (kind IN ('wallet', 'customer_ar', 'supplier_ap', 'employee_ap') AND code IS NULL)
    );

INSERT INTO public.ledger_accounts (id, code, kind, normal_side) VALUES
    ('00000000-0000-4000-8000-000000000006', 'payroll_expenses', 'expense', 'debit')
ON CONFLICT DO NOTHING;

-- ============================================================================
-- Payroll profiles (1:1 with users, no customer link)
-- ============================================================================

CREATE TABLE public.payroll_profiles (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    ledger_account_id uuid NOT NULL,
    pay_frequency text NOT NULL,
    base_salary numeric(14,2) NOT NULL,
    hire_date date,
    is_active boolean DEFAULT true NOT NULL,
    note text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT payroll_profiles_pkey PRIMARY KEY (id),
    CONSTRAINT payroll_profiles_user_id_key UNIQUE (user_id),
    CONSTRAINT payroll_profiles_ledger_account_id_key UNIQUE (ledger_account_id),
    CONSTRAINT payroll_profiles_user_id_fkey
        FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE RESTRICT,
    CONSTRAINT payroll_profiles_ledger_account_id_fkey
        FOREIGN KEY (ledger_account_id) REFERENCES public.ledger_accounts(id) ON DELETE RESTRICT,
    CONSTRAINT payroll_profiles_pay_frequency_valid CHECK (
        pay_frequency IN ('monthly', 'biweekly', 'weekly', 'daily')
    ),
    CONSTRAINT payroll_profiles_base_salary_not_negative CHECK (base_salary >= 0::numeric),
    CONSTRAINT payroll_profiles_note_not_blank CHECK (
        note IS NULL OR btrim(note) <> ''::text
    )
);

CREATE FUNCTION public.payroll_profiles_prevent_delete_or_user_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'payroll_profiles are immutable: cannot delete payroll profile %', OLD.id;
    END IF;

    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.user_id IS DISTINCT FROM OLD.user_id
       OR NEW.ledger_account_id IS DISTINCT FROM OLD.ledger_account_id
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION
            'payroll_profiles are immutable: id, user_id, ledger_account_id, and created_at cannot change on payroll profile %',
            OLD.id;
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER payroll_profiles_ledger_account_matches_kind
    BEFORE INSERT OR UPDATE ON public.payroll_profiles
    FOR EACH ROW EXECUTE FUNCTION public.entity_ledger_account_matches_kind('employee_ap');

CREATE TRIGGER payroll_profiles_prevent_delete_or_user_change
    BEFORE DELETE OR UPDATE ON public.payroll_profiles
    FOR EACH ROW EXECUTE FUNCTION public.payroll_profiles_prevent_delete_or_user_change();

CREATE TRIGGER payroll_profiles_set_updated_at
    BEFORE UPDATE ON public.payroll_profiles
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

-- ============================================================================
-- Payroll settlements and append-only items
-- ============================================================================

CREATE SEQUENCE public.payroll_settlements_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

CREATE TABLE public.payroll_settlements (
    id uuid NOT NULL,
    doc_number bigint DEFAULT nextval('public.payroll_settlements_doc_number_seq'::regclass) NOT NULL,
    payroll_profile_id uuid NOT NULL,
    period_start date NOT NULL,
    period_end date NOT NULL,
    settlement_date date NOT NULL,
    due_date date,
    base_amount numeric(14,2) NOT NULL,
    additions_total numeric(14,2) DEFAULT 0 NOT NULL,
    deductions_total numeric(14,2) DEFAULT 0 NOT NULL,
    net_total numeric(14,2) NOT NULL,
    note text,
    idempotency_key text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT payroll_settlements_pkey PRIMARY KEY (id),
    CONSTRAINT payroll_settlements_doc_number_unique UNIQUE (doc_number),
    CONSTRAINT payroll_settlements_doc_number_positive CHECK (doc_number > 0),
    CONSTRAINT payroll_settlements_payroll_profile_id_fkey
        FOREIGN KEY (payroll_profile_id) REFERENCES public.payroll_profiles(id) ON DELETE RESTRICT,
    CONSTRAINT payroll_settlements_created_by_fkey
        FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT,
    CONSTRAINT payroll_settlements_period_order_check CHECK (period_end >= period_start),
    CONSTRAINT payroll_settlements_due_date_check CHECK (
        due_date IS NULL OR due_date >= settlement_date
    ),
    CONSTRAINT payroll_settlements_base_amount_not_negative CHECK (base_amount >= 0::numeric),
    CONSTRAINT payroll_settlements_additions_total_not_negative CHECK (additions_total >= 0::numeric),
    CONSTRAINT payroll_settlements_deductions_total_not_negative CHECK (deductions_total >= 0::numeric),
    CONSTRAINT payroll_settlements_net_total_valid CHECK (
        net_total > 0::numeric
        AND net_total = base_amount + additions_total - deductions_total
    ),
    CONSTRAINT payroll_settlements_note_not_blank CHECK (
        note IS NULL OR btrim(note) <> ''::text
    ),
    CONSTRAINT payroll_settlements_idempotency_key_not_blank CHECK (
        idempotency_key IS NULL OR btrim(idempotency_key) <> ''::text
    )
);

ALTER SEQUENCE public.payroll_settlements_doc_number_seq
    OWNED BY public.payroll_settlements.doc_number;

CREATE UNIQUE INDEX payroll_settlements_idempotency_key_unique
    ON public.payroll_settlements USING btree (idempotency_key)
    WHERE (idempotency_key IS NOT NULL);

CREATE INDEX payroll_settlements_profile_date_id_idx
    ON public.payroll_settlements USING btree (payroll_profile_id, settlement_date DESC, id DESC);

CREATE INDEX payroll_settlements_date_id_idx
    ON public.payroll_settlements USING btree (settlement_date DESC, id DESC);

CREATE FUNCTION public.payroll_settlements_prevent_delete_or_immutable_update() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'payroll settlements are immutable: cannot delete settlement %', OLD.id;
    END IF;

    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.doc_number IS DISTINCT FROM OLD.doc_number
       OR NEW.payroll_profile_id IS DISTINCT FROM OLD.payroll_profile_id
       OR NEW.period_start IS DISTINCT FROM OLD.period_start
       OR NEW.period_end IS DISTINCT FROM OLD.period_end
       OR NEW.settlement_date IS DISTINCT FROM OLD.settlement_date
       OR NEW.base_amount IS DISTINCT FROM OLD.base_amount
       OR NEW.additions_total IS DISTINCT FROM OLD.additions_total
       OR NEW.deductions_total IS DISTINCT FROM OLD.deductions_total
       OR NEW.net_total IS DISTINCT FROM OLD.net_total
       OR NEW.idempotency_key IS DISTINCT FROM OLD.idempotency_key
       OR NEW.created_by IS DISTINCT FROM OLD.created_by
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION
            'payroll settlements are immutable: only due_date, note, and updated_at may change on settlement %',
            OLD.id;
    END IF;

    NEW.updated_at := now();
    RETURN NEW;
END;
$$;

CREATE TRIGGER payroll_settlements_prevent_delete_or_immutable_update
    BEFORE DELETE OR UPDATE ON public.payroll_settlements
    FOR EACH ROW EXECUTE FUNCTION public.payroll_settlements_prevent_delete_or_immutable_update();

CREATE TABLE public.payroll_settlement_items (
    id uuid NOT NULL,
    payroll_settlement_id uuid NOT NULL,
    position integer NOT NULL,
    kind text NOT NULL,
    label text NOT NULL,
    amount numeric(14,2) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT payroll_settlement_items_pkey PRIMARY KEY (id),
    CONSTRAINT payroll_settlement_items_settlement_position_key UNIQUE (payroll_settlement_id, position),
    CONSTRAINT payroll_settlement_items_payroll_settlement_id_fkey
        FOREIGN KEY (payroll_settlement_id) REFERENCES public.payroll_settlements(id) ON DELETE RESTRICT,
    CONSTRAINT payroll_settlement_items_position_not_negative CHECK (position >= 0),
    CONSTRAINT payroll_settlement_items_kind_valid CHECK (kind IN ('addition', 'deduction')),
    CONSTRAINT payroll_settlement_items_label_not_blank CHECK (btrim(label) <> ''::text),
    CONSTRAINT payroll_settlement_items_amount_positive CHECK (amount > 0::numeric)
);

CREATE FUNCTION public.payroll_settlement_items_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a new settlement instead of rewriting history',
        TG_TABLE_NAME;
END;
$$;

CREATE TRIGGER payroll_settlement_items_append_only
    BEFORE DELETE OR UPDATE ON public.payroll_settlement_items
    FOR EACH ROW EXECUTE FUNCTION public.payroll_settlement_items_are_append_only();

CREATE FUNCTION public.assert_payroll_settlement_items_match_totals() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_settlement_id uuid;
    v_header record;
    v_additions numeric(14,2);
    v_deductions numeric(14,2);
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
        COALESCE(SUM(CASE WHEN kind = 'addition' THEN amount ELSE 0 END), 0)::numeric(14,2),
        COALESCE(SUM(CASE WHEN kind = 'deduction' THEN amount ELSE 0 END), 0)::numeric(14,2)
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

CREATE CONSTRAINT TRIGGER payroll_settlements_items_match_totals
    AFTER INSERT ON public.payroll_settlements
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.assert_payroll_settlement_items_match_totals();

CREATE CONSTRAINT TRIGGER payroll_settlements_items_match_totals
    AFTER INSERT ON public.payroll_settlement_items
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.assert_payroll_settlement_items_match_totals();

-- ============================================================================
-- Journal entries: payroll settlement source link
-- ============================================================================

ALTER TABLE ONLY public.journal_entries
    ADD COLUMN payroll_settlement_id uuid;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_payroll_settlement_id_fkey
    FOREIGN KEY (payroll_settlement_id) REFERENCES public.payroll_settlements(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.journal_entries
    DROP CONSTRAINT journal_entries_single_source;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_single_source CHECK (
        num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                     expense_id, payroll_settlement_id) <= 1
    );

ALTER TABLE ONLY public.journal_entries
    DROP CONSTRAINT journal_entries_source_matches_type;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_source_matches_type CHECK (
        (entry_type = 'sale_completion' AND sale_id IS NOT NULL)
        OR (entry_type = 'purchase_completion' AND purchase_id IS NOT NULL)
        OR (entry_type = 'credit_note' AND credit_note_id IS NOT NULL)
        OR (entry_type = 'purchase_return' AND purchase_return_id IS NOT NULL)
        OR (
            entry_type = 'expense'
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             payroll_settlement_id) = 0
        )
        OR (
            entry_type = 'payment'
            AND (
                num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             expense_id, payroll_settlement_id) = 0
                OR expense_id IS NOT NULL
                OR payroll_settlement_id IS NOT NULL
            )
        )
        OR (
            entry_type = 'payroll'
            AND payroll_settlement_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             expense_id) = 0
        )
        OR (
            entry_type IN ('receipt', 'credit_refund', 'wallet_adjustment', 'reversal')
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                             expense_id, payroll_settlement_id) = 0
        )
    );

CREATE UNIQUE INDEX journal_entries_one_per_payroll_settlement
    ON public.journal_entries USING btree (payroll_settlement_id)
    WHERE (payroll_settlement_id IS NOT NULL AND entry_type = 'payroll');

-- ============================================================================
-- Payments: employee_payment kind and payroll links
-- ============================================================================

ALTER TABLE ONLY public.payments
    ADD COLUMN payroll_profile_id uuid;

ALTER TABLE ONLY public.payments
    ADD COLUMN payroll_settlement_id uuid;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_payroll_profile_id_fkey
    FOREIGN KEY (payroll_profile_id) REFERENCES public.payroll_profiles(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_payroll_settlement_id_fkey
    FOREIGN KEY (payroll_settlement_id) REFERENCES public.payroll_settlements(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.payments
    DROP CONSTRAINT payments_kind_valid;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_kind_valid CHECK (kind = ANY (ARRAY[
        'sale_payment'::text,
        'purchase_payment'::text,
        'customer_receipt'::text,
        'supplier_payment'::text,
        'credit_note_refund'::text,
        'purchase_return_refund'::text,
        'customer_credit_refund'::text,
        'supplier_credit_refund'::text,
        'expense_payment'::text,
        'employee_payment'::text
    ]));

ALTER TABLE ONLY public.payments
    DROP CONSTRAINT payments_single_party;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_single_party CHECK (
        num_nonnulls(customer_id, supplier_id, payroll_profile_id) <= 1
    );

ALTER TABLE ONLY public.payments
    DROP CONSTRAINT payments_single_document;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_single_document CHECK (
        num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id,
                     expense_id, payroll_settlement_id) <= 1
    );

ALTER TABLE ONLY public.payments
    DROP CONSTRAINT payments_shape_matches_kind;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_shape_matches_kind CHECK (
        (kind = 'sale_payment'::text AND direction = 'inflow'::text
            AND supplier_id IS NULL AND sale_id IS NOT NULL AND expense_id IS NULL
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'purchase_payment'::text AND direction = 'outflow'::text
            AND supplier_id IS NOT NULL AND purchase_id IS NOT NULL AND expense_id IS NULL
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'customer_receipt'::text AND direction = 'inflow'::text
            AND customer_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'supplier_payment'::text AND direction = 'outflow'::text
            AND supplier_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'credit_note_refund'::text AND direction = 'outflow'::text
            AND supplier_id IS NULL AND credit_note_id IS NOT NULL AND expense_id IS NULL
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'purchase_return_refund'::text AND direction = 'inflow'::text
            AND supplier_id IS NOT NULL AND purchase_return_id IS NOT NULL AND expense_id IS NULL
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'customer_credit_refund'::text AND direction = 'outflow'::text
            AND customer_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'supplier_credit_refund'::text AND direction = 'inflow'::text
            AND supplier_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'expense_payment'::text AND direction = 'outflow'::text
            AND customer_id IS NULL AND supplier_id IS NULL AND expense_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0
            AND payroll_profile_id IS NULL AND payroll_settlement_id IS NULL)
        OR (kind = 'employee_payment'::text AND direction = 'outflow'::text
            AND customer_id IS NULL AND supplier_id IS NULL AND payroll_profile_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0)
    );

CREATE INDEX payments_payroll_profile_id_idx
    ON public.payments USING btree (payroll_profile_id)
    WHERE (payroll_profile_id IS NOT NULL);

CREATE INDEX payments_payroll_settlement_id_idx
    ON public.payments USING btree (payroll_settlement_id)
    WHERE (payroll_settlement_id IS NOT NULL);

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
    IF v_src.line_kind NOT IN ('payment', 'return_credit') THEN
        RAISE EXCEPTION 'allocation source must be a payment or return_credit line (got %)', v_src.line_kind;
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

CREATE OR REPLACE FUNCTION public.payments_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_entry record;
    v_expected_entry_type public.journal_entry_type;
    v_doc_party_id uuid;
    v_profile_account_id uuid;
    v_settlement_profile_id uuid;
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
        WHEN 'expense_payment' THEN 'payment'::public.journal_entry_type
        WHEN 'employee_payment' THEN 'payment'::public.journal_entry_type
        ELSE NULL
    END;

    -- Let single-row CHECK constraints report standard 23514 violations first.
    IF v_expected_entry_type IS NULL
       OR NEW.direction NOT IN ('inflow', 'outflow')
       OR NEW.total <= 0
       OR NEW.doc_number <= 0
       OR num_nonnulls(NEW.customer_id, NEW.supplier_id, NEW.payroll_profile_id) > 1
       OR num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id,
                       NEW.purchase_return_id, NEW.expense_id, NEW.payroll_settlement_id) > 1
       OR NOT (
           (NEW.kind = 'sale_payment' AND NEW.direction = 'inflow'
               AND NEW.supplier_id IS NULL AND NEW.sale_id IS NOT NULL AND NEW.expense_id IS NULL
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'purchase_payment' AND NEW.direction = 'outflow'
               AND NEW.supplier_id IS NOT NULL AND NEW.purchase_id IS NOT NULL AND NEW.expense_id IS NULL
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'customer_receipt' AND NEW.direction = 'inflow'
               AND NEW.customer_id IS NOT NULL
               AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'supplier_payment' AND NEW.direction = 'outflow'
               AND NEW.supplier_id IS NOT NULL
               AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'credit_note_refund' AND NEW.direction = 'outflow'
               AND NEW.supplier_id IS NULL AND NEW.credit_note_id IS NOT NULL AND NEW.expense_id IS NULL
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'purchase_return_refund' AND NEW.direction = 'inflow'
               AND NEW.supplier_id IS NOT NULL AND NEW.purchase_return_id IS NOT NULL AND NEW.expense_id IS NULL
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'customer_credit_refund' AND NEW.direction = 'outflow'
               AND NEW.customer_id IS NOT NULL
               AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'supplier_credit_refund' AND NEW.direction = 'inflow'
               AND NEW.supplier_id IS NOT NULL
               AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'expense_payment' AND NEW.direction = 'outflow'
               AND NEW.customer_id IS NULL AND NEW.supplier_id IS NULL AND NEW.expense_id IS NOT NULL
               AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id) = 0
               AND NEW.payroll_profile_id IS NULL AND NEW.payroll_settlement_id IS NULL)
           OR (NEW.kind = 'employee_payment' AND NEW.direction = 'outflow'
               AND NEW.customer_id IS NULL AND NEW.supplier_id IS NULL AND NEW.payroll_profile_id IS NOT NULL
               AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0)
       ) THEN
        RETURN NEW;
    END IF;

    SELECT entry_type, sale_id, purchase_id, credit_note_id, purchase_return_id,
           expense_id, payroll_settlement_id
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
       OR NEW.purchase_return_id IS DISTINCT FROM v_entry.purchase_return_id
       OR NEW.expense_id IS DISTINCT FROM v_entry.expense_id
       OR NEW.payroll_settlement_id IS DISTINCT FROM v_entry.payroll_settlement_id THEN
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

        WHEN 'employee_payment' THEN
            SELECT ledger_account_id INTO v_profile_account_id
            FROM public.payroll_profiles
            WHERE id = NEW.payroll_profile_id;

            IF FOUND THEN
                IF NEW.payroll_settlement_id IS NOT NULL THEN
                    SELECT payroll_profile_id INTO v_settlement_profile_id
                    FROM public.payroll_settlements
                    WHERE id = NEW.payroll_settlement_id;

                    IF FOUND AND v_settlement_profile_id IS DISTINCT FROM NEW.payroll_profile_id THEN
                        RAISE EXCEPTION
                            'payment payroll_profile_id (%) does not match payroll settlement % profile (%)',
                            NEW.payroll_profile_id, NEW.payroll_settlement_id, v_settlement_profile_id;
                    END IF;
                END IF;

                IF NOT EXISTS (
                    SELECT 1
                    FROM public.journal_lines jl
                    JOIN public.ledger_accounts la ON la.id = jl.account_id
                    WHERE jl.entry_id = NEW.journal_entry_id
                      AND jl.account_id = v_profile_account_id
                      AND jl.line_kind = 'payment'
                      AND la.kind = 'employee_ap'
                ) THEN
                    RAISE EXCEPTION
                        'employee_payment profile % ledger account must have a payment line on journal entry %',
                        NEW.payroll_profile_id, NEW.journal_entry_id;
                END IF;
            END IF;

        ELSE
            NULL;
    END CASE;

    RETURN NEW;
END;
$$;

-- ============================================================================
-- Single-source derived payroll balances
-- ============================================================================

CREATE VIEW public.ledger_payroll_settlement_balances AS
SELECT
    ps.id AS settlement_id,
    ps.payroll_profile_id,
    ps.net_total,
    CASE
        WHEN rev.id IS NOT NULL THEN 0::numeric(14,2)
        ELSE COALESCE(p.paid_total, 0)::numeric(14,2)
    END AS paid_total,
    CASE
        WHEN rev.id IS NOT NULL THEN 0::numeric(14,2)
        ELSE (ps.net_total - COALESCE(p.paid_total, 0))::numeric(14,2)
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

CREATE VIEW public.ledger_employee_balances AS
SELECT
    pp.id AS payroll_profile_id,
    pp.user_id,
    pp.ledger_account_id,
    COALESCE(l.accrued_total, 0)::numeric(14,2) AS accrued_total,
    COALESCE(l.paid_total, 0)::numeric(14,2) AS paid_total,
    COALESCE(a.allocated_total, 0)::numeric(14,2) AS allocated_total,
    (COALESCE(l.accrued_total, 0) - COALESCE(a.allocated_total, 0))::numeric(14,2) AS payable_balance,
    (COALESCE(l.paid_total, 0) - COALESCE(a.allocated_total, 0))::numeric(14,2) AS advance_credit,
    (COALESCE(l.accrued_total, 0) - COALESCE(l.paid_total, 0))::numeric(14,2) AS net_balance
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
