-- Workspace invite links/codes with optional expiration and max-uses cap.
CREATE TABLE IF NOT EXISTS workspace_invites (
    code TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    created_by TEXT NOT NULL,
    max_uses INTEGER,
    uses INTEGER NOT NULL DEFAULT 0,
    expires_at TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_workspace_invites_ws
    ON workspace_invites (workspace_id);
