CREATE INDEX CONCURRENTLY idx_orders_created ON orders (created_at);
ALTER TABLE orders ADD COLUMN note text DEFAULT '';
