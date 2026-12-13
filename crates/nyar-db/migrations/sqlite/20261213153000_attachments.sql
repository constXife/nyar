-- Logical file attachment metadata separated from content-addressed blob storage.
CREATE TABLE IF NOT EXISTS attachments (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    channel_id TEXT,
    uploader_key TEXT NOT NULL,
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    encrypted INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_attachments_ws_sha256
    ON attachments (workspace_id, sha256, status);

CREATE INDEX IF NOT EXISTS idx_attachments_ws_filename
    ON attachments (workspace_id, status, filename);
