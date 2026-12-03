-- Align customer credit notes with supplier purchase returns (`surplus_mode`,
-- `credit_note_credit` entries, split per-note unique indexes, allocation and
-- credit-refund triggers) and add payload-verified `idempotency_hash` columns
-- to both account ledgers.

-- ============================================================================
-- Credit notes: persist operator-selected surplus_mode
-- ============================================================================

ALTER TABLE credit_notes
    ADD COLUMN surplus_mode credit_note_surplus_mode NOT NULL DEFAULT 'wallet_refund';

-- ============================================================================
-- Customer accounts: `credit_note_credit` and `idempotency_hash`
-- ============================================================================

ALTER TABLE customer_account_entries
    ADD COLUMN idempotency_hash text,
    ADD CONSTRAINT customer_account_entries_idempotency_hash_requires_key CHECK (
        idempotency_hash IS NULL
        OR (idempotency_key IS NOT NULL AND btrim(idempotency_hash) <> '')
    );

ALTER TABLE customer_account_entries
    DROP CONSTRAINT customer_account_entries_sign_matches_kind,
    DROP CONSTRAINT customer_account_entries_credit_note_link;

ALTER TABLE customer_account_entries
    ADD CONSTRAINT customer_account_entries_sign_matches_kind CHECK (
        (kind IN ('sale_charge', 'credit_refund') AND amount > 0)
        OR (kind IN ('receipt', 'credit_note', 'credit_note_credit') AND amount < 0)
    ),
    ADD CONSTRAINT customer_account_entries_credit_note_link CHECK (
        (kind IN ('credit_note', 'credit_note_credit')) = (credit_note_id IS NOT NULL)
    );

-- At most one debt cancellation and at most one credit surplus per credit note.
DROP INDEX customer_account_entries_one_entry_per_note;

CREATE UNIQUE INDEX customer_account_entries_one_entry_per_note
    ON customer_account_entries (credit_note_id)
    WHERE kind = 'credit_note';

CREATE UNIQUE INDEX customer_account_entries_one_credit_note_credit_per_note
    ON customer_account_entries (credit_note_id)
    WHERE kind = 'credit_note_credit';

-- Allow both `receipt` and `credit_note_credit` entries to be allocated to
-- completed sales of the same customer.
CREATE OR REPLACE FUNCTION customer_account_allocations_are_receipts() RETURNS trigger AS $$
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
$$ LANGUAGE plpgsql;

-- Allow `credit_refund` to consume unapplied credit from either a `receipt`
-- or a `credit_note_credit` entry of the same customer.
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

    IF receipt_kind IS NULL OR receipt_kind NOT IN ('receipt', 'credit_note_credit') THEN
        RAISE EXCEPTION 'a credit_refund can only consume a receipt or credit_note_credit entry, not %', receipt_kind;
    END IF;

    IF refund_customer IS DISTINCT FROM receipt_customer THEN
        RAISE EXCEPTION 'a credit_refund cannot consume a receipt of another customer';
    END IF;

    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- ============================================================================
-- Supplier accounts: `idempotency_hash`
-- ============================================================================

ALTER TABLE supplier_account_entries
    ADD COLUMN idempotency_hash text,
    ADD CONSTRAINT supplier_account_entries_idempotency_hash_requires_key CHECK (
        idempotency_hash IS NULL
        OR (idempotency_key IS NOT NULL AND btrim(idempotency_hash) <> '')
    );
