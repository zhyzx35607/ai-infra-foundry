CREATE TABLE accounts (id INT, email TEXT);
CREATE INDEX accounts_email_idx ON accounts (email);
ALTER TABLE accounts DROP COLUMN email;
