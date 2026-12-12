use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use nyar_core::{Channel, EntityId, LiveCard, Message, SearchHit};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LocalCacheError {
    #[error("invalid encryption key (expected 64 hex chars for 256-bit SQLCipher key)")]
    InvalidKey,
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Workspace-level client cache policy pushed by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WorkspaceCachePolicy {
    /// Encrypted SQLCipher database on disk (default for OSS / Team / Pro).
    Persistent,
    /// Encrypted SQLCipher database on disk; shredded if session goes unverified past `ttl_hours`.
    PersistentWithTtl { ttl_hours: u64 },
    /// Pure `:memory:` SQLite in RAM; zero bytes written to disk (strict Enterprise DLP).
    InMemoryOnly,
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sync_meta (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS channels (
    id TEXT PRIMARY KEY NOT NULL,
    json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY NOT NULL,
    channel_id TEXT NOT NULL,
    author_name TEXT NOT NULL,
    plaintext_body TEXT,
    json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_local_messages_channel_id
    ON messages(channel_id, id);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    message_id UNINDEXED,
    channel_id UNINDEXED,
    author_name UNINDEXED,
    body,
    created_at UNINDEXED
);

CREATE TRIGGER IF NOT EXISTS trg_local_messages_fts_insert
AFTER INSERT ON messages
WHEN NEW.plaintext_body IS NOT NULL
BEGIN
    INSERT INTO messages_fts(message_id, channel_id, author_name, body, created_at)
    VALUES (NEW.id, NEW.channel_id, NEW.author_name, NEW.plaintext_body, NEW.created_at);
END;

CREATE TRIGGER IF NOT EXISTS trg_local_messages_fts_delete
AFTER DELETE ON messages
WHEN OLD.plaintext_body IS NOT NULL
BEGIN
    DELETE FROM messages_fts WHERE message_id = OLD.id;
END;

CREATE TABLE IF NOT EXISTS live_cards (
    entity_key TEXT PRIMARY KEY NOT NULL,
    channel_id TEXT NOT NULL,
    json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

/// Isolated, per-workspace local SQLite/SQLCipher cache with local FTS5 search.
pub struct WorkspaceLocalCache {
    workspace_id: EntityId,
    policy: WorkspaceCachePolicy,
    db_path: Option<PathBuf>,
    conn: Connection,
}

impl WorkspaceLocalCache {
    /// Opens a workspace-scoped local cache according to `policy`.
    /// For persistent modes, `key_hex` must be a 64-char hex string (256-bit AES key).
    pub fn open(
        workspace_id: EntityId,
        policy: WorkspaceCachePolicy,
        db_path: Option<PathBuf>,
        key_hex: Option<&str>,
    ) -> Result<Self, LocalCacheError> {
        let (conn, active_path) = match policy {
            WorkspaceCachePolicy::InMemoryOnly => (Connection::open_in_memory()?, None),
            WorkspaceCachePolicy::Persistent | WorkspaceCachePolicy::PersistentWithTtl { .. } => {
                let path = db_path.ok_or_else(|| {
                    LocalCacheError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "db_path is required for persistent cache policy",
                    ))
                })?;
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let raw_key = key_hex.ok_or(LocalCacheError::InvalidKey)?.trim();
                if raw_key.len() != 64 || !raw_key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(LocalCacheError::InvalidKey);
                }

                let conn = Connection::open(&path)?;
                conn.pragma_update(None, "key", format!("x'{raw_key}'"))?;
                // Verify the key immediately by touching sqlite_master.
                let _: i64 =
                    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
                conn.pragma_update(None, "journal_mode", "WAL")?;
                conn.pragma_update(None, "synchronous", "NORMAL")?;
                (conn, Some(path))
            }
        };

        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA_SQL)?;

        let cache = Self {
            workspace_id,
            policy,
            db_path: active_path,
            conn,
        };
        if cache.get_meta("last_verified_at")?.is_none() {
            cache.touch_verified(Utc::now())?;
        }
        Ok(cache)
    }

    pub fn workspace_id(&self) -> EntityId {
        self.workspace_id
    }

    pub fn policy(&self) -> WorkspaceCachePolicy {
        self.policy
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    fn get_meta(&self, key: &str) -> Result<Option<String>, LocalCacheError> {
        let val = self
            .conn
            .query_row(
                "SELECT value FROM sync_meta WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<(), LocalCacheError> {
        self.conn.execute(
            "INSERT INTO sync_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn last_seq(&self) -> Result<u64, LocalCacheError> {
        Ok(self
            .get_meta("last_workspace_seq")?
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0))
    }

    pub fn set_last_seq(&self, seq: u64) -> Result<(), LocalCacheError> {
        let prev = self.last_seq()?;
        if seq > prev {
            self.set_meta("last_workspace_seq", &seq.to_string())?;
        }
        Ok(())
    }

    pub fn touch_verified(&self, now: DateTime<Utc>) -> Result<(), LocalCacheError> {
        self.set_meta("last_verified_at", &now.to_rfc3339())
    }

    pub fn is_ttl_expired(&self, now: DateTime<Utc>) -> Result<bool, LocalCacheError> {
        let WorkspaceCachePolicy::PersistentWithTtl { ttl_hours } = self.policy else {
            return Ok(false);
        };
        let Some(raw) = self.get_meta("last_verified_at")? else {
            return Ok(false);
        };
        let Ok(last) = DateTime::parse_from_rfc3339(&raw) else {
            return Ok(true);
        };
        Ok(now.signed_duration_since(last.with_timezone(&Utc)) > Duration::hours(ttl_hours as i64))
    }

    /// Removes the local database file and its WAL/SHM companions from disk.
    pub fn crypto_shred(db_path: &Path) -> Result<(), LocalCacheError> {
        for suffix in ["", "-wal", "-shm"] {
            let candidate = if suffix.is_empty() {
                db_path.to_path_buf()
            } else {
                PathBuf::from(format!("{}{suffix}", db_path.display()))
            };
            match std::fs::remove_file(&candidate) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(LocalCacheError::Io(err)),
            }
        }
        Ok(())
    }

    pub fn upsert_channels(&self, channels: &[Channel]) -> Result<(), LocalCacheError> {
        let mut stmt = self.conn.prepare(
            "INSERT INTO channels (id, json) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET json = excluded.json",
        )?;
        for ch in channels {
            stmt.execute(params![ch.id.to_string(), serde_json::to_string(ch)?])?;
        }
        Ok(())
    }

    pub fn list_channels(&self) -> Result<Vec<Channel>, LocalCacheError> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM channels ORDER BY id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn upsert_message(&self, msg: &Message) -> Result<(), LocalCacheError> {
        let json = serde_json::to_string(msg)?;
        let plaintext = msg.content.as_plaintext();
        self.conn.execute(
            "INSERT OR REPLACE INTO messages (id, channel_id, author_name, plaintext_body, json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                msg.id.to_string(),
                msg.channel_id.to_string(),
                msg.author.display_name(),
                plaintext,
                json,
                msg.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn upsert_messages(&self, messages: &[Message]) -> Result<(), LocalCacheError> {
        for m in messages {
            self.upsert_message(m)?;
        }
        Ok(())
    }

    pub fn list_messages(
        &self,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, LocalCacheError> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM (
                 SELECT id, json FROM messages WHERE channel_id = ?1 ORDER BY id DESC LIMIT ?2
             ) ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![channel_id.to_string(), limit as i64], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn upsert_card(&self, card: &LiveCard) -> Result<(), LocalCacheError> {
        self.conn.execute(
            "INSERT INTO live_cards (entity_key, channel_id, json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(entity_key) DO UPDATE SET
                channel_id = excluded.channel_id,
                json = excluded.json,
                updated_at = excluded.updated_at",
            params![
                &card.entity_key,
                card.channel_id.to_string(),
                serde_json::to_string(card)?,
                card.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_cards(&self) -> Result<Vec<LiveCard>, LocalCacheError> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM live_cards ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// Local offline-first FTS5 search (works in airplane mode and over decrypted E2EE messages).
    pub fn search_local(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, LocalCacheError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let fts_query = trimmed
            .split_whitespace()
            .map(|tok| format!("\"{}\"", tok.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" ");

        let mut stmt = self.conn.prepare(
            "SELECT message_id, channel_id, author_name, body, created_at
             FROM messages_fts
             WHERE messages_fts MATCH ?1
             ORDER BY rank
             LIMIT ?2",
        )?;
        let ws_id = self.workspace_id;
        let rows = stmt.query_map(params![fts_query, limit as i64], |r| {
            let msg_id_str: String = r.get(0)?;
            let ch_id_str: String = r.get(1)?;
            let author_name: String = r.get(2)?;
            let snippet: String = r.get(3)?;
            let created_str: String = r.get(4)?;
            Ok((msg_id_str, ch_id_str, author_name, snippet, created_str))
        })?;

        let mut hits = Vec::new();
        for row in rows {
            let (msg_id_str, ch_id_str, author_name, snippet, created_str) = row?;
            let Ok(message_id) = EntityId::from_str(&msg_id_str) else {
                continue;
            };
            let Ok(channel_id) = EntityId::from_str(&ch_id_str) else {
                continue;
            };
            let Ok(created_at) = DateTime::parse_from_rfc3339(&created_str) else {
                continue;
            };
            hits.push(SearchHit {
                message_id,
                workspace_id: ws_id,
                channel_id,
                author_name,
                snippet,
                created_at: created_at.with_timezone(&Utc),
            });
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use nyar_core::{ActorRef, ChannelKind, MessageContent};

    use super::*;

    const TEST_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const WRONG_KEY: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    #[test]
    fn encrypted_disk_db_hides_plaintext_and_rejects_wrong_key() {
        let dir = std::env::temp_dir().join(format!("nyar-sqlcipher-test-{}", EntityId::now()));
        let db_path = dir.join("ws.db");
        let ws_id = EntityId::now();
        let ch_id = EntityId::now();

        {
            let cache = WorkspaceLocalCache::open(
                ws_id,
                WorkspaceCachePolicy::Persistent,
                Some(db_path.clone()),
                Some(TEST_KEY),
            )
            .expect("open encrypted cache");

            cache
                .upsert_channels(&[Channel {
                    id: ch_id,
                    workspace_id: ws_id,
                    name: "secret-ops".into(),
                    kind: ChannelKind::Text,
                    encrypted: true,
                    created_at: Utc::now(),
                }])
                .unwrap();

            cache
                .upsert_message(&Message {
                    id: EntityId::now(),
                    workspace_id: ws_id,
                    channel_id: ch_id,
                    thread_id: None,
                    author: ActorRef::ephemeral_user("alice"),
                    content: MessageContent::plaintext("super-secret-incident-999"),
                    client_nonce: None,
                    created_at: Utc::now(),
                })
                .unwrap();
            cache.set_last_seq(42).unwrap();
        }

        // Verify raw file bytes on disk do NOT contain the plaintext string.
        let raw_bytes = std::fs::read(&db_path).expect("read db file");
        let needle = b"super-secret-incident-999";
        assert!(
            !raw_bytes.windows(needle.len()).any(|w| w == needle),
            "plaintext leaked into unencrypted SQLite file!"
        );

        // Wrong key must be rejected.
        let bad = WorkspaceLocalCache::open(
            ws_id,
            WorkspaceCachePolicy::Persistent,
            Some(db_path.clone()),
            Some(WRONG_KEY),
        );
        assert!(bad.is_err());

        // Correct key decrypts data, seq, and FTS5 index.
        let reopened = WorkspaceLocalCache::open(
            ws_id,
            WorkspaceCachePolicy::Persistent,
            Some(db_path.clone()),
            Some(TEST_KEY),
        )
        .expect("reopen with right key");
        assert_eq!(reopened.last_seq().unwrap(), 42);
        let hits = reopened.search_local("incident-999", 10).unwrap();
        assert_eq!(hits.len(), 1);
        drop(reopened);

        WorkspaceLocalCache::crypto_shred(&db_path).unwrap();
        assert!(!db_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_memory_only_policy_writes_zero_files_to_disk() {
        let dir = std::env::temp_dir().join(format!("nyar-inmem-test-{}", EntityId::now()));
        let db_path = dir.join("should-not-exist.db");
        let ws_id = EntityId::now();
        let ch_id = EntityId::now();

        let cache = WorkspaceLocalCache::open(
            ws_id,
            WorkspaceCachePolicy::InMemoryOnly,
            Some(db_path.clone()),
            None,
        )
        .expect("open in-memory cache");

        cache
            .upsert_message(&Message {
                id: EntityId::now(),
                workspace_id: ws_id,
                channel_id: ch_id,
                thread_id: None,
                author: ActorRef::ephemeral_user("bob"),
                content: MessageContent::plaintext("ram-only-compliance-msg"),
                client_nonce: None,
                created_at: Utc::now(),
            })
            .unwrap();

        assert_eq!(cache.search_local("compliance", 10).unwrap().len(), 1);
        assert!(!db_path.exists());
        assert!(!dir.exists());
    }

    #[test]
    fn ttl_policy_detects_expired_session() {
        let dir = std::env::temp_dir().join(format!("nyar-ttl-test-{}", EntityId::now()));
        let db_path = dir.join("ttl.db");
        let ws_id = EntityId::now();

        let cache = WorkspaceLocalCache::open(
            ws_id,
            WorkspaceCachePolicy::PersistentWithTtl { ttl_hours: 8 },
            Some(db_path.clone()),
            Some(TEST_KEY),
        )
        .unwrap();

        let now = Utc::now();
        cache.touch_verified(now).unwrap();
        assert!(!cache.is_ttl_expired(now + Duration::hours(4)).unwrap());
        assert!(cache.is_ttl_expired(now + Duration::hours(9)).unwrap());
        drop(cache);

        WorkspaceLocalCache::crypto_shred(&db_path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
