ALTER TABLE accounts ADD COLUMN active boolean NOT NULL;
ALTER TABLE accounts ALTER COLUMN age TYPE bigint USING age::bigint;
ALTER TABLE orders ADD CONSTRAINT fk_user FOREIGN KEY (user_id) REFERENCES users(id);
