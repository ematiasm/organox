-- Stock adjustments module: extend `movement_reason` and declare the document
-- reason and item direction enums.
--
-- Kept in its own migration so PostgreSQL commits the new enum labels before
-- 0016 uses them in generated columns, constraints, tables, and triggers.

ALTER TYPE public.movement_reason ADD VALUE IF NOT EXISTS 'adjustment_out';
ALTER TYPE public.movement_reason ADD VALUE IF NOT EXISTS 'adjustment_reversal';
ALTER TYPE public.movement_reason ADD VALUE IF NOT EXISTS 'adjustment_out_reversal';
ALTER TYPE public.movement_reason ADD VALUE IF NOT EXISTS 'loss_reversal';

CREATE TYPE public.stock_adjustment_reason AS ENUM (
    'damage',
    'expiration',
    'loss',
    'count_correction'
);

CREATE TYPE public.stock_adjustment_direction AS ENUM (
    'in',
    'out'
);
