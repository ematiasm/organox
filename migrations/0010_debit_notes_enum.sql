-- Debit notes module: add the `debit_note` journal entry type and the
-- `price_credit` journal line kind.
--
-- Kept in its own migration so PostgreSQL commits the new enum labels before
-- 0011 uses them in constraints, tables, triggers, and views.

ALTER TYPE public.journal_entry_type ADD VALUE IF NOT EXISTS 'debit_note';
ALTER TYPE public.journal_line_kind ADD VALUE IF NOT EXISTS 'price_credit';
