-- Per-workspace member profile overrides (display name, workspace nickname, avatar blob).
ALTER TABLE workspace_members ADD COLUMN display_name TEXT;
ALTER TABLE workspace_members ADD COLUMN nickname TEXT;
ALTER TABLE workspace_members ADD COLUMN avatar_blob_sha256 TEXT;
