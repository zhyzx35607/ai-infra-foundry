CREATE TABLE accounts (id BIGINT PRIMARY KEY);
ALTER TABLE accounts ADD COLUMN nickname TEXT;
CREATE INDEX accounts_nickname_idx ON accounts (nickname);
