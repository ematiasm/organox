-- Index cleanup for the account and sales hot paths (#165).
--
-- Drops five redundant indexes and adds three missing ones. Every statement
-- carries `IF EXISTS` / `IF NOT EXISTS` as appropriate, so the file is safe
-- to re-run on a fresh database and on one migrated past this point.
--
-- The three item-line indexes are strict leading-prefix subsets of UNIQUE
-- constraints on their tables: `sale_items (sale_id)` is a leading prefix of
-- `sale_items_unique_product (sale_id, product_id)`, and the purchase and
-- purchase-return equivalents likewise. Postgres serves any lookup on the
-- leading column from the constraint's own index, so the standalone copies
-- only doubled the write cost of every item insert.
--
-- The two ledger entry indexes are NOT a prefix of anything, and are dropped
-- anyway. `customer_account_entries_customer_idx (customer_id, created_at)`
-- and `supplier_account_entries_supplier_idx (supplier_id, created_at)` are
-- ascending on the second column, while the covering `0037` keyset indexes are
-- `(entity_id, created_at DESC, id DESC)`. They are still redundant: the
-- statement queries pin the leading column with `entity_id = $1` equality, so
-- a backward scan of the covering index yields `created_at ASC, id ASC` with
-- no sort, and the covering index additionally orders by `id`, which the
-- dropped ones cannot. This supersedes the note in
-- `0037_ledger_keyset_indexes.sql` that deliberately kept the two ascending
-- indexes because they "still serve the statement queries" — the covering
-- index serves those same queries by backward scan, so nothing loses an
-- ordering it had. That file is history and stays untouched.
--
-- The added indexes serve queries that previously had to sort or over-scan:
-- * `sales_completed_at_id_idx` — the completed-sales listing filters
--   `status = 'completed'` and orders `completed_at DESC, id DESC`; the
--   partial predicate keeps drafts and cancelled sales out of the index.
-- * the two `*_kind_created_id_idx` — the per-kind ledger logs (e.g.
--   `kind = 'receipt'`) filter on entity and kind and page keyset-style over
--   `created_at DESC, id DESC`; before this index every kind filter scanned
--   the whole account history ordered by `created_at`.

DROP INDEX IF EXISTS sale_items_sale_id_idx;
DROP INDEX IF EXISTS purchase_items_purchase_id_idx;
DROP INDEX IF EXISTS purchase_return_items_return_idx;
DROP INDEX IF EXISTS customer_account_entries_customer_idx;
DROP INDEX IF EXISTS supplier_account_entries_supplier_idx;

CREATE INDEX IF NOT EXISTS sales_completed_at_id_idx
    ON sales (completed_at DESC, id DESC)
    WHERE status = 'completed';

CREATE INDEX IF NOT EXISTS customer_account_entries_customer_kind_created_id_idx
    ON customer_account_entries (customer_id, kind, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS supplier_account_entries_supplier_kind_created_id_idx
    ON supplier_account_entries (supplier_id, kind, created_at DESC, id DESC);
