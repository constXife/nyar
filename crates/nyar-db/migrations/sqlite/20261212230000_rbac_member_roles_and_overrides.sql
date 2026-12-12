-- Persistent RBAC role assignments and per-channel permission overrides.

CREATE TABLE IF NOT EXISTS member_roles (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role_id TEXT NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    PRIMARY KEY (workspace_id, user_id, role_id)
);

CREATE INDEX IF NOT EXISTS idx_member_roles_ws_user
    ON member_roles(workspace_id, user_id);

CREATE TABLE IF NOT EXISTS channel_overrides (
    channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    role_id TEXT NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    allow INTEGER NOT NULL DEFAULT 0,
    deny INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (channel_id, role_id)
);
