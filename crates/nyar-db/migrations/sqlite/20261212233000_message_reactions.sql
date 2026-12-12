-- Persistent per-actor message reactions (toggle semantics: 1 emoji per actor per message).

CREATE TABLE IF NOT EXISTS message_reactions (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    actor_key TEXT NOT NULL,
    emoji TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (message_id, actor_key, emoji)
);

CREATE INDEX IF NOT EXISTS idx_message_reactions_ws_channel
    ON message_reactions(workspace_id, channel_id);
