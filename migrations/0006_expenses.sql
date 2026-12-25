-- Expenses module: payable control account, categories, immutable expense
-- documents, optional supplier link, ledger/payments wiring, and the
-- single-source expense balance view.

-- ============================================================================
-- Control account: expenses_payable
-- ============================================================================

ALTER TABLE ONLY public.ledger_accounts
    DROP CONSTRAINT ledger_accounts_normal_side_matches_kind;

ALTER TABLE ONLY public.ledger_accounts
    ADD CONSTRAINT ledger_accounts_normal_side_matches_kind CHECK (
        (kind IN ('wallet', 'customer_ar', 'purchases', 'expense') AND normal_side = 'debit')
        OR (kind IN ('supplier_ap', 'revenue', 'adjustment', 'expense_payable') AND normal_side = 'credit')
    );

ALTER TABLE ONLY public.ledger_accounts
    DROP CONSTRAINT ledger_accounts_system_code_required;

ALTER TABLE ONLY public.ledger_accounts
    ADD CONSTRAINT ledger_accounts_system_code_required CHECK (
        (kind IN ('revenue', 'purchases', 'expense', 'adjustment', 'expense_payable')
            AND code IS NOT NULL AND btrim(code) <> '')
        OR (kind IN ('wallet', 'customer_ar', 'supplier_ap') AND code IS NULL)
    );

INSERT INTO public.ledger_accounts (id, code, kind, normal_side) VALUES
    ('00000000-0000-4000-8000-000000000005', 'expenses_payable', 'expense_payable', 'credit')
ON CONFLICT DO NOTHING;

-- ============================================================================
-- Expense categories catalog
-- ============================================================================

CREATE TABLE public.expense_categories (
    id uuid NOT NULL,
    name text NOT NULL,
    is_active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT expense_categories_pkey PRIMARY KEY (id),
    CONSTRAINT expense_categories_name_not_blank CHECK (btrim(name) <> ''::text)
);

CREATE UNIQUE INDEX expense_categories_name_lower_unique
    ON public.expense_categories USING btree (lower(btrim(name)));

CREATE TRIGGER expense_categories_set_updated_at
    BEFORE UPDATE ON public.expense_categories
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

INSERT INTO public.expense_categories (id, name) VALUES
    ('00000000-0000-4000-8000-000000000101', 'Utilities'),
    ('00000000-0000-4000-8000-000000000102', 'Rent'),
    ('00000000-0000-4000-8000-000000000103', 'Maintenance'),
    ('00000000-0000-4000-8000-000000000104', 'Taxes & Fees'),
    ('00000000-0000-4000-8000-000000000105', 'Freight & Shipping'),
    ('00000000-0000-4000-8000-000000000106', 'Supplies'),
    ('00000000-0000-4000-8000-000000000107', 'Miscellaneous')
ON CONFLICT DO NOTHING;

-- ============================================================================
-- Expenses documents
-- ============================================================================

CREATE SEQUENCE public.expenses_doc_number_seq
    AS bigint
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

CREATE TABLE public.expenses (
    id uuid NOT NULL,
    doc_number bigint DEFAULT nextval('public.expenses_doc_number_seq'::regclass) NOT NULL,
    category_id uuid NOT NULL,
    supplier_id uuid,
    payee_name text NOT NULL,
    document_type text NOT NULL,
    external_reference text,
    description text NOT NULL,
    note text,
    expense_date date NOT NULL,
    due_date date,
    total numeric(14,2) NOT NULL,
    idempotency_key text,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT expenses_pkey PRIMARY KEY (id),
    CONSTRAINT expenses_doc_number_unique UNIQUE (doc_number),
    CONSTRAINT expenses_doc_number_positive CHECK (doc_number > 0),
    CONSTRAINT expenses_document_type_valid CHECK (document_type = ANY (ARRAY[
        'invoice'::text,
        'receipt'::text,
        'ticket'::text,
        'tax_bill'::text,
        'other'::text
    ])),
    CONSTRAINT expenses_payee_name_not_blank CHECK (btrim(payee_name) <> ''::text),
    CONSTRAINT expenses_external_reference_not_blank CHECK (
        (external_reference IS NULL) OR (btrim(external_reference) <> ''::text)
    ),
    CONSTRAINT expenses_description_not_blank CHECK (btrim(description) <> ''::text),
    CONSTRAINT expenses_note_not_blank CHECK (
        (note IS NULL) OR (btrim(note) <> ''::text)
    ),
    CONSTRAINT expenses_total_positive CHECK (total > (0)::numeric),
    CONSTRAINT expenses_idempotency_key_not_blank CHECK (
        (idempotency_key IS NULL) OR (btrim(idempotency_key) <> ''::text)
    )
);

ALTER SEQUENCE public.expenses_doc_number_seq
    OWNED BY public.expenses.doc_number;

ALTER TABLE ONLY public.expenses
    ADD CONSTRAINT expenses_category_id_fkey
    FOREIGN KEY (category_id) REFERENCES public.expense_categories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.expenses
    ADD CONSTRAINT expenses_supplier_id_fkey
    FOREIGN KEY (supplier_id) REFERENCES public.suppliers(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.expenses
    ADD CONSTRAINT expenses_created_by_fkey
    FOREIGN KEY (created_by) REFERENCES public.users(id) ON DELETE RESTRICT;

CREATE UNIQUE INDEX expenses_idempotency_key_unique
    ON public.expenses USING btree (idempotency_key)
    WHERE (idempotency_key IS NOT NULL);

CREATE INDEX expenses_date_id_idx
    ON public.expenses USING btree (expense_date DESC, id DESC);

CREATE INDEX expenses_category_id_idx
    ON public.expenses USING btree (category_id);

CREATE INDEX expenses_supplier_id_idx
    ON public.expenses USING btree (supplier_id)
    WHERE (supplier_id IS NOT NULL);

CREATE INDEX expenses_due_date_idx
    ON public.expenses USING btree (due_date)
    WHERE (due_date IS NOT NULL);

CREATE TRIGGER expenses_set_updated_at
    BEFORE UPDATE ON public.expenses
    FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

CREATE FUNCTION public.expenses_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'expenses are immutable: cannot delete expense document %', OLD.id;
    END IF;

    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.doc_number IS DISTINCT FROM OLD.doc_number
       OR NEW.category_id IS DISTINCT FROM OLD.category_id
       OR NEW.supplier_id IS DISTINCT FROM OLD.supplier_id
       OR NEW.payee_name IS DISTINCT FROM OLD.payee_name
       OR NEW.document_type IS DISTINCT FROM OLD.document_type
       OR NEW.description IS DISTINCT FROM OLD.description
       OR NEW.expense_date IS DISTINCT FROM OLD.expense_date
       OR NEW.total IS DISTINCT FROM OLD.total
       OR NEW.idempotency_key IS DISTINCT FROM OLD.idempotency_key
       OR NEW.created_by IS DISTINCT FROM OLD.created_by
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION
            'expenses are immutable: only due_date, external_reference, note, and updated_at may change on expense %',
            OLD.id;
    END IF;

    NEW.updated_at := now();
    RETURN NEW;
END;
$$;

CREATE TRIGGER expenses_prevent_delete_or_immutable_update
    BEFORE UPDATE OR DELETE ON public.expenses
    FOR EACH ROW EXECUTE FUNCTION public.expenses_are_immutable();

-- ============================================================================
-- Journal entries: expense link
-- ============================================================================

ALTER TABLE ONLY public.journal_entries
    ADD COLUMN expense_id uuid;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_expense_id_fkey
    FOREIGN KEY (expense_id) REFERENCES public.expenses(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.journal_entries
    DROP CONSTRAINT journal_entries_single_source;

ALTER TABLE ONLY public.journal_entries
    ADD CONSTRAINT journal_entries_single_source CHECK (
        num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) <= 1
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
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0
        )
        OR (
            entry_type = 'payment'
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0
        )
        OR (
            entry_type IN ('receipt', 'credit_refund', 'wallet_adjustment', 'reversal')
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0
        )
    );

CREATE UNIQUE INDEX journal_entries_one_per_expense
    ON public.journal_entries USING btree (expense_id)
    WHERE (expense_id IS NOT NULL AND entry_type = 'expense');

CREATE INDEX journal_entries_expense_id_idx
    ON public.journal_entries USING btree (expense_id)
    WHERE (expense_id IS NOT NULL);

-- ============================================================================
-- Payments: expense payment kind and link
-- ============================================================================

ALTER TABLE ONLY public.payments
    ADD COLUMN expense_id uuid;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_expense_id_fkey
    FOREIGN KEY (expense_id) REFERENCES public.expenses(id) ON DELETE RESTRICT;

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
        'expense_payment'::text
    ]));

ALTER TABLE ONLY public.payments
    DROP CONSTRAINT payments_single_document;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_single_document CHECK (
        num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) <= 1
    );

ALTER TABLE ONLY public.payments
    DROP CONSTRAINT payments_shape_matches_kind;

ALTER TABLE ONLY public.payments
    ADD CONSTRAINT payments_shape_matches_kind CHECK (
        (kind = 'sale_payment'::text AND direction = 'inflow'::text
            AND supplier_id IS NULL AND sale_id IS NOT NULL AND expense_id IS NULL)
        OR (kind = 'purchase_payment'::text AND direction = 'outflow'::text
            AND supplier_id IS NOT NULL AND purchase_id IS NOT NULL AND expense_id IS NULL)
        OR (kind = 'customer_receipt'::text AND direction = 'inflow'::text
            AND customer_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0)
        OR (kind = 'supplier_payment'::text AND direction = 'outflow'::text
            AND supplier_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0)
        OR (kind = 'credit_note_refund'::text AND direction = 'outflow'::text
            AND supplier_id IS NULL AND credit_note_id IS NOT NULL AND expense_id IS NULL)
        OR (kind = 'purchase_return_refund'::text AND direction = 'inflow'::text
            AND supplier_id IS NOT NULL AND purchase_return_id IS NOT NULL AND expense_id IS NULL)
        OR (kind = 'customer_credit_refund'::text AND direction = 'outflow'::text
            AND customer_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0)
        OR (kind = 'supplier_credit_refund'::text AND direction = 'inflow'::text
            AND supplier_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id) = 0)
        OR (kind = 'expense_payment'::text AND direction = 'outflow'::text
            AND customer_id IS NULL AND supplier_id IS NULL AND expense_id IS NOT NULL
            AND num_nonnulls(sale_id, purchase_id, credit_note_id, purchase_return_id) = 0)
    );

CREATE INDEX payments_expense_id_idx
    ON public.payments USING btree (expense_id)
    WHERE (expense_id IS NOT NULL);

-- ============================================================================
-- Ledger validation functions
-- ============================================================================

CREATE OR REPLACE FUNCTION public.journal_entries_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_target_entry_type public.journal_entry_type;
    v_target_expense_id uuid;
BEGIN
    IF NEW.entry_type = 'reversal' AND NEW.reverses_entry_id IS NOT NULL THEN
        SELECT entry_type, expense_id
        INTO v_target_entry_type, v_target_expense_id
        FROM public.journal_entries
        WHERE id = NEW.reverses_entry_id;

        IF FOUND AND v_target_entry_type = 'reversal' THEN
            RAISE EXCEPTION 'reversal entry % cannot reverse another reversal entry %',
                NEW.id, NEW.reverses_entry_id;
        END IF;

        IF FOUND
           AND v_target_entry_type = 'expense'
           AND v_target_expense_id IS NOT NULL
           AND EXISTS (
               SELECT 1
               FROM public.ledger_allocations a
               JOIN public.journal_lines tgt ON tgt.id = a.target_line_id
               JOIN public.journal_lines src ON src.id = a.source_line_id
               JOIN public.ledger_accounts la ON la.id = tgt.account_id
               WHERE tgt.entry_id = NEW.reverses_entry_id
                 AND tgt.line_kind = 'charge'
                 AND la.kind = 'expense_payable'
                 AND NOT EXISTS (
                     SELECT 1
                     FROM public.journal_entries rev
                     WHERE rev.reverses_entry_id = src.entry_id
                 )
           ) THEN
            RAISE EXCEPTION
                'cannot reverse expense accrual entry % while active expense payment allocations exist',
                NEW.reverses_entry_id;
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION public.journal_lines_validate_before_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_entry_type public.journal_entry_type;
    v_reverses_entry_id uuid;
    v_expense_id uuid;
    v_acct_kind public.ledger_account_kind;
    v_cp record;
    v_cp_entry_id uuid;
    v_pm_wallet_account_id uuid;
BEGIN
    SELECT entry_type, reverses_entry_id, expense_id
    INTO v_entry_type, v_reverses_entry_id, v_expense_id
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
    IF v_src.account_kind NOT IN ('customer_ar', 'supplier_ap', 'expense_payable') THEN
        RAISE EXCEPTION
            'ledger_allocations only apply to customer_ar, supplier_ap, and expense_payable accounts';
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
        ELSE NULL
    END;

    -- Let single-row CHECK constraints report standard 23514 violations first.
    IF v_expected_entry_type IS NULL
       OR NEW.direction NOT IN ('inflow', 'outflow')
       OR NEW.total <= 0
       OR NEW.doc_number <= 0
       OR num_nonnulls(NEW.customer_id, NEW.supplier_id) > 1
       OR num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) > 1
       OR NOT (
           (NEW.kind = 'sale_payment' AND NEW.direction = 'inflow' AND NEW.supplier_id IS NULL AND NEW.sale_id IS NOT NULL AND NEW.expense_id IS NULL)
           OR (NEW.kind = 'purchase_payment' AND NEW.direction = 'outflow' AND NEW.supplier_id IS NOT NULL AND NEW.purchase_id IS NOT NULL AND NEW.expense_id IS NULL)
           OR (NEW.kind = 'customer_receipt' AND NEW.direction = 'inflow' AND NEW.customer_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0)
           OR (NEW.kind = 'supplier_payment' AND NEW.direction = 'outflow' AND NEW.supplier_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0)
           OR (NEW.kind = 'credit_note_refund' AND NEW.direction = 'outflow' AND NEW.supplier_id IS NULL AND NEW.credit_note_id IS NOT NULL AND NEW.expense_id IS NULL)
           OR (NEW.kind = 'purchase_return_refund' AND NEW.direction = 'inflow' AND NEW.supplier_id IS NOT NULL AND NEW.purchase_return_id IS NOT NULL AND NEW.expense_id IS NULL)
           OR (NEW.kind = 'customer_credit_refund' AND NEW.direction = 'outflow' AND NEW.customer_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0)
           OR (NEW.kind = 'supplier_credit_refund' AND NEW.direction = 'inflow' AND NEW.supplier_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id, NEW.expense_id) = 0)
           OR (NEW.kind = 'expense_payment' AND NEW.direction = 'outflow' AND NEW.customer_id IS NULL AND NEW.supplier_id IS NULL AND NEW.expense_id IS NOT NULL AND num_nonnulls(NEW.sale_id, NEW.purchase_id, NEW.credit_note_id, NEW.purchase_return_id) = 0)
       ) THEN
        RETURN NEW;
    END IF;

    SELECT entry_type, sale_id, purchase_id, credit_note_id, purchase_return_id, expense_id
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
       OR NEW.expense_id IS DISTINCT FROM v_entry.expense_id THEN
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

        ELSE
            NULL;
    END CASE;

    RETURN NEW;
END;
$$;

-- ============================================================================
-- Single-source derived expense balances
-- ============================================================================

CREATE VIEW public.ledger_expense_balances AS
SELECT
    e.id AS expense_id,
    je.id AS accrual_entry_id,
    charge.charge_line_id AS charge_line_id,
    e.total,
    (rev.id IS NOT NULL) AS is_voided,
    COALESCE(p.paid_total, 0)::numeric(14,2) AS paid_total,
    CASE
        WHEN rev.id IS NOT NULL THEN 0::numeric(14,2)
        ELSE (e.total - COALESCE(p.paid_total, 0))::numeric(14,2)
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
