-- Payroll module: add the `employee_ap` ledger account kind and `payroll`
-- journal entry type.
--
-- Kept in its own migration so PostgreSQL commits the new enum labels before
-- 0008 uses them in constraints, seeds, triggers, and views.

ALTER TYPE public.ledger_account_kind ADD VALUE IF NOT EXISTS 'employee_ap';
ALTER TYPE public.journal_entry_type ADD VALUE IF NOT EXISTS 'payroll';
