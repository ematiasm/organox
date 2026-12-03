-- Remove manual account adjustments (`adjustment_in`, `adjustment_out`) from
-- both `customer_account_entries` and `supplier_account_entries`.
--
-- Pre-production clean reset: drops triggers, partial indexes, and constraints
-- referencing `kind`, narrows both entry-kind enums, restores indexes,
-- constraints, and triggers, and refreshes PL/pgSQL functions so they bind to
-- the new enum type OIDs. Stock and wallet adjustments stay untouched.

-- ============================================================================
-- Customer accounts: drop adjustment_in / adjustment_out
-- ============================================================================

DROP TRIGGER customer_account_credit_note_fits_the_sale ON customer_account_entries;
DROP TRIGGER customer_account_credit_refund_is_attributed ON customer_account_entries;
DROP INDEX customer_account_entries_one_charge_per_sale;

ALTER TABLE customer_account_entries
    DROP CONSTRAINT customer_account_entries_sign_matches_kind,
    DROP CONSTRAINT customer_account_entries_sale_link,
    DROP CONSTRAINT customer_account_entries_credit_note_link,
    DROP CONSTRAINT customer_account_entries_wallet_link,
    DROP CONSTRAINT customer_account_entries_adjustment_note;

ALTER TYPE customer_account_entry_kind RENAME TO customer_account_entry_kind_old;

CREATE TYPE customer_account_entry_kind AS ENUM (
    'sale_charge',
    'receipt',
    'credit_note',
    'credit_refund'
);

ALTER TABLE customer_account_entries
    ALTER COLUMN kind TYPE customer_account_entry_kind
    USING kind::text::customer_account_entry_kind;

ALTER TABLE customer_account_entries
    ADD CONSTRAINT customer_account_entries_sign_matches_kind CHECK (
        (kind IN ('sale_charge', 'credit_refund') AND amount > 0)
        OR (kind IN ('receipt', 'credit_note') AND amount < 0)
    ),
    ADD CONSTRAINT customer_account_entries_sale_link CHECK (
        (kind IN ('sale_charge', 'credit_note')) = (sale_id IS NOT NULL)
    ),
    ADD CONSTRAINT customer_account_entries_credit_note_link CHECK (
        (kind = 'credit_note') = (credit_note_id IS NOT NULL)
    ),
    ADD CONSTRAINT customer_account_entries_wallet_link CHECK (
        (kind IN ('receipt', 'credit_refund')) = (wallet_movement_id IS NOT NULL)
    );

CREATE UNIQUE INDEX customer_account_entries_one_charge_per_sale
    ON customer_account_entries (sale_id) WHERE kind = 'sale_charge';

CREATE CONSTRAINT TRIGGER customer_account_credit_note_fits_the_sale
    AFTER INSERT ON customer_account_entries
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    WHEN (NEW.kind = 'credit_note')
    EXECUTE FUNCTION customer_account_credit_note_fits_the_sale();

CREATE CONSTRAINT TRIGGER customer_account_credit_refund_is_attributed
    AFTER INSERT ON customer_account_entries
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    WHEN (NEW.kind = 'credit_refund')
    EXECUTE FUNCTION customer_account_credit_refund_is_attributed();

CREATE OR REPLACE FUNCTION customer_account_allocations_are_receipts() RETURNS trigger AS $$
DECLARE
    receipt_customer uuid;
    receipt_kind     customer_account_entry_kind;
    sale_customer    uuid;
    sale_status      sale_status;
BEGIN
    SELECT customer_id, kind INTO receipt_customer, receipt_kind
        FROM customer_account_entries WHERE id = NEW.entry_id;

    IF receipt_kind IS DISTINCT FROM 'receipt' THEN
        RAISE EXCEPTION 'only a receipt can be allocated to a sale, not %', receipt_kind;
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
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION customer_account_credit_refund_allocations_are_valid() RETURNS trigger AS $$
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

    IF receipt_kind IS DISTINCT FROM 'receipt' THEN
        RAISE EXCEPTION 'a credit_refund can only consume a receipt entry, not %', receipt_kind;
    END IF;

    IF refund_customer IS DISTINCT FROM receipt_customer THEN
        RAISE EXCEPTION 'a credit_refund cannot consume a receipt of another customer';
    END IF;

    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TYPE customer_account_entry_kind_old;

-- ============================================================================
-- Supplier accounts: drop adjustment_in / adjustment_out
-- ============================================================================

DROP TRIGGER supplier_account_return_fits_the_purchase ON supplier_account_entries;
DROP TRIGGER supplier_account_credit_refund_is_attributed ON supplier_account_entries;
DROP INDEX supplier_account_entries_one_charge_per_purchase;
DROP INDEX supplier_account_entries_one_return_cancel_per_return;
DROP INDEX supplier_account_entries_one_return_credit_per_return;

ALTER TABLE supplier_account_entries
    DROP CONSTRAINT supplier_account_entries_sign_matches_kind,
    DROP CONSTRAINT supplier_account_entries_purchase_link,
    DROP CONSTRAINT supplier_account_entries_purchase_return_link,
    DROP CONSTRAINT supplier_account_entries_wallet_link,
    DROP CONSTRAINT supplier_account_entries_adjustment_note;

ALTER TYPE supplier_account_entry_kind RENAME TO supplier_account_entry_kind_old;

CREATE TYPE supplier_account_entry_kind AS ENUM (
    'purchase_charge',
    'payment',
    'purchase_return',
    'purchase_return_credit',
    'credit_refund'
);

ALTER TABLE supplier_account_entries
    ALTER COLUMN kind TYPE supplier_account_entry_kind
    USING kind::text::supplier_account_entry_kind;

ALTER TABLE supplier_account_entries
    ADD CONSTRAINT supplier_account_entries_sign_matches_kind CHECK (
        (kind IN ('purchase_charge', 'credit_refund') AND amount > 0)
        OR (kind IN ('payment', 'purchase_return', 'purchase_return_credit') AND amount < 0)
    ),
    ADD CONSTRAINT supplier_account_entries_purchase_link CHECK (
        (kind IN ('purchase_charge', 'purchase_return')) = (purchase_id IS NOT NULL)
    ),
    ADD CONSTRAINT supplier_account_entries_purchase_return_link CHECK (
        (kind IN ('purchase_return', 'purchase_return_credit')) = (purchase_return_id IS NOT NULL)
    ),
    ADD CONSTRAINT supplier_account_entries_wallet_link CHECK (
        (kind IN ('payment', 'credit_refund')) = (wallet_movement_id IS NOT NULL)
    );

CREATE UNIQUE INDEX supplier_account_entries_one_charge_per_purchase
    ON supplier_account_entries (purchase_id) WHERE kind = 'purchase_charge';

CREATE UNIQUE INDEX supplier_account_entries_one_return_cancel_per_return
    ON supplier_account_entries (purchase_return_id)
    WHERE kind = 'purchase_return';

CREATE UNIQUE INDEX supplier_account_entries_one_return_credit_per_return
    ON supplier_account_entries (purchase_return_id)
    WHERE kind = 'purchase_return_credit';

CREATE CONSTRAINT TRIGGER supplier_account_return_fits_the_purchase
    AFTER INSERT ON supplier_account_entries
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    WHEN (NEW.kind = 'purchase_return')
    EXECUTE FUNCTION supplier_account_return_fits_the_purchase();

CREATE CONSTRAINT TRIGGER supplier_account_credit_refund_is_attributed
    AFTER INSERT ON supplier_account_entries
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    WHEN (NEW.kind = 'credit_refund')
    EXECUTE FUNCTION supplier_account_credit_refund_is_attributed();

CREATE OR REPLACE FUNCTION supplier_account_allocations_are_payments() RETURNS trigger AS $$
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
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION supplier_account_credit_refund_allocations_are_valid() RETURNS trigger AS $$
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
$$ LANGUAGE plpgsql;

DROP TYPE supplier_account_entry_kind_old;
