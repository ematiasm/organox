-- Keyset paging for the three ledger logs.
--
-- Each log is read newest-first and walked backwards with a cursor, so the
-- index must match the ORDER BY exactly: the entity, then `created_at DESC`,
-- then `id DESC` as the tiebreaker. Without the trailing `id` the planner
-- cannot use the index for the row-constructor comparison the cursor emits.
--
-- `wallet_movements_wallet_idx (wallet_id, created_at DESC)` becomes a strict
-- prefix of the new index and is dropped; the two account indexes are
-- ascending and therefore stay, they still serve the statement queries.
CREATE INDEX wallet_movements_wallet_created_id_idx
    ON wallet_movements (wallet_id, created_at DESC, id DESC);

DROP INDEX wallet_movements_wallet_idx;

CREATE INDEX customer_account_entries_customer_created_id_idx
    ON customer_account_entries (customer_id, created_at DESC, id DESC);

CREATE INDEX supplier_account_entries_supplier_created_id_idx
    ON supplier_account_entries (supplier_id, created_at DESC, id DESC);
