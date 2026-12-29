-- Link a receipt's AR payment line to every debit note emitted atomically
-- while collecting it, so receipt detail views and PDFs show those price
-- adjustments even when the receipt allocated only part of the sale charge.

CREATE TABLE public.receipt_emitted_debit_notes (
    receipt_line_id uuid NOT NULL,
    debit_note_id uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT receipt_emitted_debit_notes_pkey PRIMARY KEY (receipt_line_id, debit_note_id),
    CONSTRAINT receipt_emitted_debit_notes_receipt_line_id_fkey
        FOREIGN KEY (receipt_line_id) REFERENCES public.journal_lines(id) ON DELETE RESTRICT,
    CONSTRAINT receipt_emitted_debit_notes_debit_note_id_fkey
        FOREIGN KEY (debit_note_id) REFERENCES public.debit_notes(id) ON DELETE RESTRICT
);

CREATE INDEX receipt_emitted_debit_notes_debit_note_id_idx
    ON public.receipt_emitted_debit_notes USING btree (debit_note_id);

CREATE TRIGGER receipt_emitted_debit_notes_no_update
    BEFORE DELETE OR UPDATE ON public.receipt_emitted_debit_notes
    FOR EACH ROW EXECUTE FUNCTION public.debit_notes_are_append_only();

CREATE FUNCTION public.assert_receipt_emitted_debit_note_consistent() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_line record;
    v_debit_note_customer_id uuid;
    v_debit_note_account_id uuid;
BEGIN
    SELECT jl.account_id, jl.line_kind, la.kind AS account_kind
    INTO v_line
    FROM public.journal_lines jl
    JOIN public.ledger_accounts la ON la.id = jl.account_id
    WHERE jl.id = NEW.receipt_line_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'receipt emitted debit note % references missing receipt line %',
            NEW.debit_note_id, NEW.receipt_line_id;
    END IF;

    IF v_line.line_kind <> 'payment' THEN
        RAISE EXCEPTION 'receipt emitted debit note % requires a payment receipt line (got %)',
            NEW.debit_note_id, v_line.line_kind;
    END IF;

    IF v_line.account_kind <> 'customer_ar' THEN
        RAISE EXCEPTION 'receipt emitted debit note % requires a customer_ar payment line (got %)',
            NEW.debit_note_id, v_line.account_kind;
    END IF;

    SELECT customer_id
    INTO v_debit_note_customer_id
    FROM public.debit_notes
    WHERE id = NEW.debit_note_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'receipt emitted debit note % does not exist', NEW.debit_note_id;
    END IF;

    SELECT ledger_account_id
    INTO v_debit_note_account_id
    FROM public.customers
    WHERE id = v_debit_note_customer_id;

    IF v_debit_note_account_id IS DISTINCT FROM v_line.account_id THEN
        RAISE EXCEPTION 'receipt emitted debit note % customer does not match receipt line account',
            NEW.debit_note_id;
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER receipt_emitted_debit_notes_consistent
    BEFORE INSERT ON public.receipt_emitted_debit_notes
    FOR EACH ROW EXECUTE FUNCTION public.assert_receipt_emitted_debit_note_consistent();
