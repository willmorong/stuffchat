CREATE TABLE bot_commands (
  bot_user_id TEXT NOT NULL,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  usage TEXT,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (bot_user_id, name),
  FOREIGN KEY (bot_user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE INDEX idx_bot_commands_bot ON bot_commands(bot_user_id);
