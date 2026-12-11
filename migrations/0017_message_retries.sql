ALTER TABLE messages ADD COLUMN client_message_id TEXT;
ALTER TABLE messages ADD COLUMN request_hash BLOB;
CREATE UNIQUE INDEX idx_message_retry ON messages(channel_id, user_id, client_message_id)
    WHERE client_message_id IS NOT NULL;
