-- Add `credit_note_credit` to `customer_account_entry_kind` and introduce
-- `credit_note_surplus_mode` in a standalone enum migration so Postgres commits
-- the new enum values before `0042` references them in constraints, partial
-- indexes, and triggers.

ALTER TYPE customer_account_entry_kind ADD VALUE 'credit_note_credit';

CREATE TYPE credit_note_surplus_mode AS ENUM (
    'wallet_refund',
    'customer_credit'
);
