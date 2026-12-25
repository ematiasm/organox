-- Expenses module: add the `expense_payable` ledger account kind.
--
-- Kept in its own migration so PostgreSQL commits the new enum label before
-- 0006 uses it in constraints, seeds, views, and triggers.

ALTER TYPE public.ledger_account_kind ADD VALUE IF NOT EXISTS 'expense_payable';
