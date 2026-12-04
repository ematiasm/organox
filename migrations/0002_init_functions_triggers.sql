-- Baseline migration 2/4: functions first, then the triggers that use them.
--
-- Together with the other three numbered files this is the pre-production
-- baseline squashed from the previous 43 migrations: it reproduces exactly
-- the schema those migrations produced, taken from a `pg_dump --schema-only`
-- of a database built by applying all of them. From here on, applied
-- migrations are immutable: a schema change is a new migration, never an
-- edit to these baseline files.

--
-- Name: credit_notes_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.credit_notes_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a new credit note instead of rewriting history',
        TG_TABLE_NAME;
END;
$$;

--
-- Name: customer_account_allocations_are_receipts(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_allocations_are_receipts() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    receipt_customer uuid;
    receipt_kind     customer_account_entry_kind;
    sale_customer    uuid;
    sale_status      sale_status;
BEGIN
    SELECT customer_id, kind INTO receipt_customer, receipt_kind
        FROM customer_account_entries WHERE id = NEW.entry_id;

    IF receipt_kind IS NULL OR receipt_kind NOT IN ('receipt', 'credit_note_credit') THEN
        RAISE EXCEPTION 'only a receipt or credit note credit can be allocated to a sale, not %', receipt_kind;
    END IF;

    SELECT customer_id, status INTO sale_customer, sale_status
        FROM sales WHERE id = NEW.sale_id;

    IF sale_status IS DISTINCT FROM 'completed' THEN
        RAISE EXCEPTION 'only a completed sale can be paid from the account, not %', sale_status;
    END IF;

    IF sale_customer IS DISTINCT FROM receipt_customer THEN
        RAISE EXCEPTION 'a sale of another customer cannot be paid from this receipt';
    END IF;

    RETURN NEW;
END;
$$;

--
-- Name: customer_account_allocations_fit_receipt(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_allocations_fit_receipt() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    collected numeric(14, 2);
    allocated numeric(14, 2);
    refunded  numeric(14, 2);
BEGIN
    SELECT -amount INTO collected
        FROM customer_account_entries WHERE id = NEW.entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM customer_account_allocations WHERE entry_id = NEW.entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO refunded
        FROM customer_account_credit_refund_allocations
        WHERE receipt_entry_id = NEW.entry_id;

    IF allocated + refunded > collected THEN
        RAISE EXCEPTION 'allocations (%) plus refunds (%) exceed the money the receipt collected (%)',
            allocated, refunded, collected;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: customer_account_allocations_fit_the_sale(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_allocations_fit_the_sale() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    charged   numeric(14, 2);
    cancelled numeric(14, 2);
    allocated numeric(14, 2);
BEGIN
    SELECT COALESCE(SUM(amount), 0) INTO charged
        FROM customer_account_entries
        WHERE sale_id = NEW.sale_id AND kind = 'sale_charge';
    SELECT COALESCE(-SUM(amount), 0) INTO cancelled
        FROM customer_account_entries
        WHERE sale_id = NEW.sale_id AND kind = 'credit_note';
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM customer_account_allocations
        WHERE sale_id = NEW.sale_id;

    IF allocated > charged - cancelled THEN
        RAISE EXCEPTION 'allocations (%) exceed the outstanding (%) of the sale', allocated, charged - cancelled;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: customer_account_credit_note_fits_the_sale(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_credit_note_fits_the_sale() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    charged   numeric(14, 2);
    cancelled numeric(14, 2);
    allocated numeric(14, 2);
BEGIN
    SELECT COALESCE(SUM(amount), 0) INTO charged
        FROM customer_account_entries
        WHERE sale_id = NEW.sale_id AND kind = 'sale_charge';
    SELECT COALESCE(-SUM(amount), 0) INTO cancelled
        FROM customer_account_entries
        WHERE sale_id = NEW.sale_id AND kind = 'credit_note';
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM customer_account_allocations
        WHERE sale_id = NEW.sale_id;

    IF cancelled + allocated > charged THEN
        RAISE EXCEPTION 'credit note cancellation (%) plus allocations (%) exceed the sale charge (%)',
            cancelled, allocated, charged;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: customer_account_credit_refund_allocations_are_valid(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_credit_refund_allocations_are_valid() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    refund_customer  uuid;
    refund_kind      customer_account_entry_kind;
    receipt_customer uuid;
    receipt_kind     customer_account_entry_kind;
BEGIN
    SELECT customer_id, kind INTO refund_customer, refund_kind
        FROM customer_account_entries WHERE id = NEW.refund_entry_id;

    IF refund_kind IS DISTINCT FROM 'credit_refund' THEN
        RAISE EXCEPTION 'only a credit_refund entry can attribute refunded credit, not %', refund_kind;
    END IF;

    SELECT customer_id, kind INTO receipt_customer, receipt_kind
        FROM customer_account_entries WHERE id = NEW.receipt_entry_id;

    IF receipt_kind IS NULL OR receipt_kind NOT IN ('receipt', 'credit_note_credit') THEN
        RAISE EXCEPTION 'a credit_refund can only consume a receipt or credit_note_credit entry, not %', receipt_kind;
    END IF;

    IF refund_customer IS DISTINCT FROM receipt_customer THEN
        RAISE EXCEPTION 'a credit_refund cannot consume a receipt of another customer';
    END IF;

    RETURN NEW;
END;
$$;

--
-- Name: customer_account_credit_refund_allocations_fit_receipt(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_credit_refund_allocations_fit_receipt() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    collected numeric(14, 2);
    allocated numeric(14, 2);
    refunded  numeric(14, 2);
BEGIN
    SELECT -amount INTO collected
        FROM customer_account_entries WHERE id = NEW.receipt_entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM customer_account_allocations WHERE entry_id = NEW.receipt_entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO refunded
        FROM customer_account_credit_refund_allocations
        WHERE receipt_entry_id = NEW.receipt_entry_id;

    IF allocated + refunded > collected THEN
        RAISE EXCEPTION 'allocations (%) plus refunds (%) exceed the money the receipt collected (%)',
            allocated, refunded, collected;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: customer_account_credit_refund_allocations_fit_refund(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_credit_refund_allocations_fit_refund() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    refund_amount numeric(14, 2);
    attributed    numeric(14, 2);
BEGIN
    SELECT amount INTO refund_amount
        FROM customer_account_entries WHERE id = NEW.refund_entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO attributed
        FROM customer_account_credit_refund_allocations
        WHERE refund_entry_id = NEW.refund_entry_id;

    IF attributed > refund_amount THEN
        RAISE EXCEPTION 'refund attributions (%) exceed the credit_refund amount (%)',
            attributed, refund_amount;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: customer_account_credit_refund_is_attributed(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_account_credit_refund_is_attributed() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    attributed numeric(14, 2);
BEGIN
    SELECT COALESCE(SUM(amount), 0) INTO attributed
        FROM customer_account_credit_refund_allocations
        WHERE refund_entry_id = NEW.id;

    IF attributed <> NEW.amount THEN
        RAISE EXCEPTION 'credit_refund (%) must be fully attributed to receipts (attributed %)',
            NEW.amount, attributed;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: customer_accounts_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.customer_accounts_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a compensating entry instead of rewriting history', TG_TABLE_NAME;
END;
$$;

--
-- Name: purchase_items_closed_purchase_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.purchase_items_closed_purchase_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_status purchase_status;
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        SELECT status INTO v_status
        FROM purchases
        WHERE id = OLD.purchase_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'purchase_items of closed purchase % (status: %) are immutable: cannot %',
                OLD.purchase_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'INSERT' OR (TG_OP = 'UPDATE' AND NEW.purchase_id IS DISTINCT FROM OLD.purchase_id) THEN
        SELECT status INTO v_status
        FROM purchases
        WHERE id = NEW.purchase_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'purchase_items of closed purchase % (status: %) are immutable: cannot %',
                NEW.purchase_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--
-- Name: purchase_returns_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.purchase_returns_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a new return instead of rewriting history', TG_TABLE_NAME;
END;
$$;

--
-- Name: purchases_closed_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.purchases_closed_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF OLD.status <> 'draft' THEN
        RAISE EXCEPTION 'closed purchases are immutable: cannot % purchase % with status %',
            TG_OP, OLD.id, OLD.status;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--
-- Name: sale_items_closed_sale_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sale_items_closed_sale_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    v_status sale_status;
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        SELECT status INTO v_status
        FROM sales
        WHERE id = OLD.sale_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'sale_items of closed sale % (status: %) are immutable: cannot %',
                OLD.sale_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'INSERT' OR (TG_OP = 'UPDATE' AND NEW.sale_id IS DISTINCT FROM OLD.sale_id) THEN
        SELECT status INTO v_status
        FROM sales
        WHERE id = NEW.sale_id
        FOR SHARE;

        IF FOUND AND v_status <> 'draft' THEN
            RAISE EXCEPTION 'sale_items of closed sale % (status: %) are immutable: cannot %',
                NEW.sale_id, v_status, TG_OP;
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--
-- Name: sales_closed_are_immutable(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sales_closed_are_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF OLD.status <> 'draft' THEN
        RAISE EXCEPTION 'closed sales are immutable: cannot % sale % with status %',
            TG_OP, OLD.id, OLD.status;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

--
-- Name: set_updated_at(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.set_updated_at() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END;
$$;

--
-- Name: stock_movements_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.stock_movements_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'stock_movements is append-only: record an adjustment instead of rewriting history';
END;
$$;

--
-- Name: supplier_account_allocations_are_payments(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_allocations_are_payments() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    payment_supplier  uuid;
    payment_kind      supplier_account_entry_kind;
    purchase_supplier uuid;
    p_status          purchase_status;
BEGIN
    SELECT supplier_id, kind INTO payment_supplier, payment_kind
        FROM supplier_account_entries WHERE id = NEW.entry_id;

    IF payment_kind IS NULL OR payment_kind NOT IN ('payment', 'purchase_return_credit') THEN
        RAISE EXCEPTION 'only a payment or purchase return credit can be allocated to a purchase, not %', payment_kind;
    END IF;

    SELECT supplier_id, status INTO purchase_supplier, p_status
        FROM purchases WHERE id = NEW.purchase_id;

    IF p_status IS DISTINCT FROM 'completed' THEN
        RAISE EXCEPTION 'only a completed purchase can be paid from the account, not %', p_status;
    END IF;

    IF purchase_supplier IS DISTINCT FROM payment_supplier THEN
        RAISE EXCEPTION 'a purchase of another supplier cannot be paid from this payment';
    END IF;

    RETURN NEW;
END;
$$;

--
-- Name: supplier_account_allocations_fit_payment(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_allocations_fit_payment() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    paid      numeric(14, 2);
    allocated numeric(14, 2);
    refunded  numeric(14, 2);
BEGIN
    SELECT -amount INTO paid
        FROM supplier_account_entries WHERE id = NEW.entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM supplier_account_allocations WHERE entry_id = NEW.entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO refunded
        FROM supplier_account_credit_refund_allocations
        WHERE source_entry_id = NEW.entry_id;

    IF allocated + refunded > paid THEN
        RAISE EXCEPTION 'allocations (%) plus refunds (%) exceed the money paid (%)',
            allocated, refunded, paid;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: supplier_account_allocations_fit_the_purchase(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_allocations_fit_the_purchase() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    charged   numeric(14, 2);
    cancelled numeric(14, 2);
    allocated numeric(14, 2);
BEGIN
    SELECT COALESCE(SUM(amount), 0) INTO charged
        FROM supplier_account_entries
        WHERE purchase_id = NEW.purchase_id AND kind = 'purchase_charge';
    SELECT COALESCE(-SUM(amount), 0) INTO cancelled
        FROM supplier_account_entries
        WHERE purchase_id = NEW.purchase_id AND kind = 'purchase_return';
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM supplier_account_allocations
        WHERE purchase_id = NEW.purchase_id;

    IF allocated > charged - cancelled THEN
        RAISE EXCEPTION 'allocations (%) exceed the outstanding (%) of the purchase', allocated, charged - cancelled;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: supplier_account_credit_refund_allocations_are_valid(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_credit_refund_allocations_are_valid() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    refund_supplier uuid;
    refund_kind     supplier_account_entry_kind;
    source_supplier uuid;
    source_kind     supplier_account_entry_kind;
BEGIN
    SELECT supplier_id, kind INTO refund_supplier, refund_kind
        FROM supplier_account_entries WHERE id = NEW.refund_entry_id;

    IF refund_kind IS DISTINCT FROM 'credit_refund' THEN
        RAISE EXCEPTION 'only a credit_refund entry can attribute refunded credit, not %', refund_kind;
    END IF;

    SELECT supplier_id, kind INTO source_supplier, source_kind
        FROM supplier_account_entries WHERE id = NEW.source_entry_id;

    IF source_kind IS NULL OR source_kind NOT IN ('payment', 'purchase_return_credit') THEN
        RAISE EXCEPTION 'a credit_refund can only consume a payment or purchase_return_credit entry, not %', source_kind;
    END IF;

    IF refund_supplier IS DISTINCT FROM source_supplier THEN
        RAISE EXCEPTION 'a credit_refund cannot consume an entry of another supplier';
    END IF;

    RETURN NEW;
END;
$$;

--
-- Name: supplier_account_credit_refund_allocations_fit_refund(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_credit_refund_allocations_fit_refund() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    refund_amount numeric(14, 2);
    attributed    numeric(14, 2);
BEGIN
    SELECT amount INTO refund_amount
        FROM supplier_account_entries WHERE id = NEW.refund_entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO attributed
        FROM supplier_account_credit_refund_allocations
        WHERE refund_entry_id = NEW.refund_entry_id;

    IF attributed > refund_amount THEN
        RAISE EXCEPTION 'refund attributions (%) exceed the credit_refund amount (%)',
            attributed, refund_amount;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: supplier_account_credit_refund_allocations_fit_source(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_credit_refund_allocations_fit_source() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    paid      numeric(14, 2);
    allocated numeric(14, 2);
    refunded  numeric(14, 2);
BEGIN
    SELECT -amount INTO paid
        FROM supplier_account_entries WHERE id = NEW.source_entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM supplier_account_allocations WHERE entry_id = NEW.source_entry_id;
    SELECT COALESCE(SUM(amount), 0) INTO refunded
        FROM supplier_account_credit_refund_allocations
        WHERE source_entry_id = NEW.source_entry_id;

    IF allocated + refunded > paid THEN
        RAISE EXCEPTION 'allocations (%) plus refunds (%) exceed the money paid (%)',
            allocated, refunded, paid;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: supplier_account_credit_refund_is_attributed(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_credit_refund_is_attributed() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    attributed numeric(14, 2);
BEGIN
    SELECT COALESCE(SUM(amount), 0) INTO attributed
        FROM supplier_account_credit_refund_allocations
        WHERE refund_entry_id = NEW.id;

    IF attributed <> NEW.amount THEN
        RAISE EXCEPTION 'credit_refund (%) must be fully attributed to payments or return credits (attributed %)',
            NEW.amount, attributed;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: supplier_account_return_fits_the_purchase(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_account_return_fits_the_purchase() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
    charged   numeric(14, 2);
    cancelled numeric(14, 2);
    allocated numeric(14, 2);
BEGIN
    SELECT COALESCE(SUM(amount), 0) INTO charged
        FROM supplier_account_entries
        WHERE purchase_id = NEW.purchase_id AND kind = 'purchase_charge';
    SELECT COALESCE(-SUM(amount), 0) INTO cancelled
        FROM supplier_account_entries
        WHERE purchase_id = NEW.purchase_id AND kind = 'purchase_return';
    SELECT COALESCE(SUM(amount), 0) INTO allocated
        FROM supplier_account_allocations
        WHERE purchase_id = NEW.purchase_id;

    IF cancelled + allocated > charged THEN
        RAISE EXCEPTION 'return cancellation (%) plus allocations (%) exceed the purchase charge (%)',
            cancelled, allocated, charged;
    END IF;

    RETURN NULL;
END;
$$;

--
-- Name: supplier_accounts_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.supplier_accounts_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: record a compensating entry instead of rewriting history', TG_TABLE_NAME;
END;
$$;

--
-- Name: wallet_movements_are_append_only(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.wallet_movements_are_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'wallet_movements is append-only: record an adjustment instead of rewriting history';
END;
$$;

--
-- Name: credit_note_items credit_note_items_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER credit_note_items_no_update BEFORE DELETE OR UPDATE ON public.credit_note_items FOR EACH ROW EXECUTE FUNCTION public.credit_notes_are_append_only();

--
-- Name: credit_notes credit_notes_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER credit_notes_no_update BEFORE DELETE OR UPDATE ON public.credit_notes FOR EACH ROW EXECUTE FUNCTION public.credit_notes_are_append_only();

--
-- Name: customer_account_allocations customer_account_allocations_fit_receipt; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER customer_account_allocations_fit_receipt AFTER INSERT ON public.customer_account_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.customer_account_allocations_fit_receipt();

--
-- Name: customer_account_allocations customer_account_allocations_fit_the_sale; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER customer_account_allocations_fit_the_sale AFTER INSERT ON public.customer_account_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.customer_account_allocations_fit_the_sale();

--
-- Name: customer_account_allocations customer_account_allocations_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER customer_account_allocations_no_update BEFORE DELETE OR UPDATE ON public.customer_account_allocations FOR EACH ROW EXECUTE FUNCTION public.customer_accounts_are_append_only();

--
-- Name: customer_account_allocations customer_account_allocations_receipt_only; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER customer_account_allocations_receipt_only BEFORE INSERT ON public.customer_account_allocations FOR EACH ROW EXECUTE FUNCTION public.customer_account_allocations_are_receipts();

--
-- Name: customer_account_entries customer_account_credit_note_fits_the_sale; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER customer_account_credit_note_fits_the_sale AFTER INSERT ON public.customer_account_entries DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN ((new.kind = 'credit_note'::public.customer_account_entry_kind)) EXECUTE FUNCTION public.customer_account_credit_note_fits_the_sale();

--
-- Name: customer_account_credit_refund_allocations customer_account_credit_refund_allocations_fit_receipt; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER customer_account_credit_refund_allocations_fit_receipt AFTER INSERT ON public.customer_account_credit_refund_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.customer_account_credit_refund_allocations_fit_receipt();

--
-- Name: customer_account_credit_refund_allocations customer_account_credit_refund_allocations_fit_refund; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER customer_account_credit_refund_allocations_fit_refund AFTER INSERT ON public.customer_account_credit_refund_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.customer_account_credit_refund_allocations_fit_refund();

--
-- Name: customer_account_credit_refund_allocations customer_account_credit_refund_allocations_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER customer_account_credit_refund_allocations_no_update BEFORE DELETE OR UPDATE ON public.customer_account_credit_refund_allocations FOR EACH ROW EXECUTE FUNCTION public.customer_accounts_are_append_only();

--
-- Name: customer_account_credit_refund_allocations customer_account_credit_refund_allocations_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER customer_account_credit_refund_allocations_valid BEFORE INSERT ON public.customer_account_credit_refund_allocations FOR EACH ROW EXECUTE FUNCTION public.customer_account_credit_refund_allocations_are_valid();

--
-- Name: customer_account_entries customer_account_credit_refund_is_attributed; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER customer_account_credit_refund_is_attributed AFTER INSERT ON public.customer_account_entries DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN ((new.kind = 'credit_refund'::public.customer_account_entry_kind)) EXECUTE FUNCTION public.customer_account_credit_refund_is_attributed();

--
-- Name: customer_account_entries customer_account_entries_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER customer_account_entries_no_update BEFORE DELETE OR UPDATE ON public.customer_account_entries FOR EACH ROW EXECUTE FUNCTION public.customer_accounts_are_append_only();

--
-- Name: customers customers_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER customers_set_updated_at BEFORE UPDATE ON public.customers FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: payment_methods payment_methods_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER payment_methods_set_updated_at BEFORE UPDATE ON public.payment_methods FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: products products_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER products_set_updated_at BEFORE UPDATE ON public.products FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: purchase_items purchase_items_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_items_prevent_closed_mutation BEFORE INSERT OR DELETE OR UPDATE ON public.purchase_items FOR EACH ROW EXECUTE FUNCTION public.purchase_items_closed_purchase_are_immutable();

--
-- Name: purchase_return_items purchase_return_items_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_return_items_no_update BEFORE DELETE OR UPDATE ON public.purchase_return_items FOR EACH ROW EXECUTE FUNCTION public.purchase_returns_are_append_only();

--
-- Name: purchase_returns purchase_returns_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchase_returns_no_update BEFORE DELETE OR UPDATE ON public.purchase_returns FOR EACH ROW EXECUTE FUNCTION public.purchase_returns_are_append_only();

--
-- Name: purchases purchases_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchases_prevent_closed_mutation BEFORE DELETE OR UPDATE ON public.purchases FOR EACH ROW EXECUTE FUNCTION public.purchases_closed_are_immutable();

--
-- Name: purchases purchases_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER purchases_set_updated_at BEFORE UPDATE ON public.purchases FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: sale_items sale_items_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sale_items_prevent_closed_mutation BEFORE INSERT OR DELETE OR UPDATE ON public.sale_items FOR EACH ROW EXECUTE FUNCTION public.sale_items_closed_sale_are_immutable();

--
-- Name: sales sales_prevent_closed_mutation; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sales_prevent_closed_mutation BEFORE DELETE OR UPDATE ON public.sales FOR EACH ROW EXECUTE FUNCTION public.sales_closed_are_immutable();

--
-- Name: sales sales_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER sales_set_updated_at BEFORE UPDATE ON public.sales FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: stock_movements stock_movements_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER stock_movements_no_update BEFORE DELETE OR UPDATE ON public.stock_movements FOR EACH ROW EXECUTE FUNCTION public.stock_movements_are_append_only();

--
-- Name: supplier_account_allocations supplier_account_allocations_fit_payment; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER supplier_account_allocations_fit_payment AFTER INSERT ON public.supplier_account_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.supplier_account_allocations_fit_payment();

--
-- Name: supplier_account_allocations supplier_account_allocations_fit_the_purchase; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER supplier_account_allocations_fit_the_purchase AFTER INSERT ON public.supplier_account_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.supplier_account_allocations_fit_the_purchase();

--
-- Name: supplier_account_allocations supplier_account_allocations_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER supplier_account_allocations_no_update BEFORE DELETE OR UPDATE ON public.supplier_account_allocations FOR EACH ROW EXECUTE FUNCTION public.supplier_accounts_are_append_only();

--
-- Name: supplier_account_allocations supplier_account_allocations_payment_only; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER supplier_account_allocations_payment_only BEFORE INSERT ON public.supplier_account_allocations FOR EACH ROW EXECUTE FUNCTION public.supplier_account_allocations_are_payments();

--
-- Name: supplier_account_credit_refund_allocations supplier_account_credit_refund_allocations_fit_refund; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER supplier_account_credit_refund_allocations_fit_refund AFTER INSERT ON public.supplier_account_credit_refund_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.supplier_account_credit_refund_allocations_fit_refund();

--
-- Name: supplier_account_credit_refund_allocations supplier_account_credit_refund_allocations_fit_source; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER supplier_account_credit_refund_allocations_fit_source AFTER INSERT ON public.supplier_account_credit_refund_allocations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.supplier_account_credit_refund_allocations_fit_source();

--
-- Name: supplier_account_credit_refund_allocations supplier_account_credit_refund_allocations_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER supplier_account_credit_refund_allocations_no_update BEFORE DELETE OR UPDATE ON public.supplier_account_credit_refund_allocations FOR EACH ROW EXECUTE FUNCTION public.supplier_accounts_are_append_only();

--
-- Name: supplier_account_credit_refund_allocations supplier_account_credit_refund_allocations_valid; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER supplier_account_credit_refund_allocations_valid BEFORE INSERT ON public.supplier_account_credit_refund_allocations FOR EACH ROW EXECUTE FUNCTION public.supplier_account_credit_refund_allocations_are_valid();

--
-- Name: supplier_account_entries supplier_account_credit_refund_is_attributed; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER supplier_account_credit_refund_is_attributed AFTER INSERT ON public.supplier_account_entries DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN ((new.kind = 'credit_refund'::public.supplier_account_entry_kind)) EXECUTE FUNCTION public.supplier_account_credit_refund_is_attributed();

--
-- Name: supplier_account_entries supplier_account_entries_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER supplier_account_entries_no_update BEFORE DELETE OR UPDATE ON public.supplier_account_entries FOR EACH ROW EXECUTE FUNCTION public.supplier_accounts_are_append_only();

--
-- Name: supplier_account_entries supplier_account_return_fits_the_purchase; Type: TRIGGER; Schema: public; Owner: -
--

CREATE CONSTRAINT TRIGGER supplier_account_return_fits_the_purchase AFTER INSERT ON public.supplier_account_entries DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN ((new.kind = 'purchase_return'::public.supplier_account_entry_kind)) EXECUTE FUNCTION public.supplier_account_return_fits_the_purchase();

--
-- Name: suppliers suppliers_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER suppliers_set_updated_at BEFORE UPDATE ON public.suppliers FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: users users_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER users_set_updated_at BEFORE UPDATE ON public.users FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();

--
-- Name: wallet_movements wallet_movements_no_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER wallet_movements_no_update BEFORE DELETE OR UPDATE ON public.wallet_movements FOR EACH ROW EXECUTE FUNCTION public.wallet_movements_are_append_only();

--
-- Name: wallets wallets_set_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER wallets_set_updated_at BEFORE UPDATE ON public.wallets FOR EACH ROW EXECUTE FUNCTION public.set_updated_at();
