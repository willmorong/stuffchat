ALTER TABLE push_events ADD COLUMN failed_at TEXT;
CREATE INDEX idx_push_events_failed ON push_events(failed_at) WHERE failed_at IS NOT NULL;
CREATE INDEX idx_push_events_pending ON push_events(next_attempt_at)
    WHERE dispatched_at IS NULL AND failed_at IS NULL;
