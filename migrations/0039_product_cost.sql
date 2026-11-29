-- Product cost, one per catalog item.
--
-- The sale price stays in `products.price` and the markup percent is NOT a
-- column: it is computed from `(price, cost)` when the product is read. Storing
-- a third number would let the three disagree after any partial update, and a
-- stored percent could never be cleared through PATCH, whose `COALESCE($n, col)`
-- cannot write NULL.
--
-- `cost` is nullable because the catalog predates the column and a service
-- quoted per job may have none. It is owned by the operator and NEVER written
-- from a purchase: `purchase_items.unit_cost` keeps what each purchase actually
-- paid, and the API exposes the latest one so the UI can warn when the manual
-- cost drifts from it.

ALTER TABLE products
    ADD COLUMN cost numeric(12, 2);

ALTER TABLE products
    ADD CONSTRAINT products_cost_not_negative CHECK (cost IS NULL OR cost >= 0);

COMMENT ON COLUMN products.cost IS
    'Manual unit cost. The sale price keeps its ratio to this value; the markup percent is derived, never stored.';
