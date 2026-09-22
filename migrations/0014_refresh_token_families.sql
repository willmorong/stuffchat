ALTER TABLE refresh_tokens ADD COLUMN family_id TEXT;
UPDATE refresh_tokens SET family_id = id WHERE family_id IS NULL;
CREATE INDEX idx_refresh_family ON refresh_tokens(family_id);
