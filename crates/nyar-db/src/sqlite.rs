use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use nyar_core::{
    ActorRef, Attachment, AttachmentStatus, CardAction, CardMetric, CardPhase, CardStatus, Channel,
    ChannelKind, ChannelOverride, EntityId, LiveCard, Message, MessageContent, Permissions,
    ReadCursor, Role, SearchHit, SearchHitKind, SearchPage, SearchRequest, SearchSort, User,
    Workspace, WorkspaceEventRecord, card_matches_query, infer_card_app, message_matches_query,
};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};

use crate::traits::{
    AppTokenRecord, AttachmentStore, AuthStore, CardStore, ChatStore, DbError, EventLogStore,
    RbacStore, ReactionRecord, SearchStore, SessionRecord, WorkspaceInvite, WorkspaceMemberInfo,
    WorkspaceStore,
};

static SQLITE_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/sqlite");

/// Production-grade single-node SQLite store (WAL, FTS5, transactional event_log).
#[derive(Debug, Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    pub async fn connect(database_url: &str) -> Result<Self, DbError> {
        let options = SqliteConnectOptions::from_str(database_url)
            .map_err(|e| DbError::Internal(e.to_string()))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .map_err(|e| DbError::Internal(e.to_string()))?;

        SQLITE_MIGRATOR
            .run(&pool)
            .await
            .map_err(|e| DbError::Internal(format!("migration failed: {e}")))?;

        Ok(Self { pool })
    }

    pub async fn in_memory() -> Result<Self, DbError> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")
            .map_err(|e| DbError::Internal(e.to_string()))?
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(|e| DbError::Internal(e.to_string()))?;

        SQLITE_MIGRATOR
            .run(&pool)
            .await
            .map_err(|e| DbError::Internal(format!("migration failed: {e}")))?;

        Ok(Self { pool })
    }

    /// Ensures at least one default workspace + `#general` channel exists and returns its ID.
    pub async fn ensure_default_workspace(&self) -> Result<EntityId, DbError> {
        let existing = self.list_workspaces().await?;
        if let Some(ws) = existing.first() {
            return Ok(ws.id);
        }

        let now = Utc::now();
        let ws = self
            .create_workspace(Workspace {
                id: EntityId::now(),
                slug: "default".into(),
                name: "Default Workspace".into(),
                created_at: now,
            })
            .await?;

        self.create_channel(Channel {
            id: EntityId::now(),
            workspace_id: ws.id,
            name: "general".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: now,
        })
        .await?;

        Ok(ws.id)
    }
}

fn parse_id(raw: &str) -> Result<EntityId, DbError> {
    EntityId::from_str(raw).map_err(|e| DbError::Internal(format!("invalid id '{raw}': {e}")))
}

fn parse_dt(raw: &str) -> Result<DateTime<Utc>, DbError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| DbError::Internal(format!("invalid timestamp '{raw}': {e}")))
}

fn map_sqlx(err: sqlx::Error) -> DbError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.is_unique_violation()
    {
        return DbError::Conflict(db_err.message().to_string());
    }
    DbError::Internal(err.to_string())
}

fn parse_channel_kind(raw: &str) -> Result<ChannelKind, DbError> {
    match raw {
        "text" => Ok(ChannelKind::Text),
        "forum" => Ok(ChannelKind::Forum),
        "voice" => Ok(ChannelKind::Voice),
        other => Err(DbError::Internal(format!("unknown channel kind '{other}'"))),
    }
}

fn channel_kind_str(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Text => "text",
        ChannelKind::Forum => "forum",
        ChannelKind::Voice => "voice",
    }
}

fn parse_card_status(raw: &str) -> Result<CardStatus, DbError> {
    serde_json::from_str(&format!("\"{raw}\""))
        .map_err(|e| DbError::Internal(format!("unknown card status '{raw}': {e}")))
}

fn card_status_str(status: CardStatus) -> &'static str {
    match status {
        CardStatus::Pending => "pending",
        CardStatus::Running => "running",
        CardStatus::Degraded => "degraded",
        CardStatus::Succeeded => "succeeded",
        CardStatus::Failed => "failed",
        CardStatus::Cancelled => "cancelled",
    }
}

fn decode_session_row(r: &sqlx::sqlite::SqliteRow) -> Result<SessionRecord, DbError> {
    let created_at = parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?;
    let last_seen_raw: Option<String> = r.try_get("last_seen_at").map_err(map_sqlx)?;
    let revoked_raw: Option<String> = r.try_get("revoked_at").map_err(map_sqlx)?;
    Ok(SessionRecord {
        id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
        user_id: parse_id(&r.try_get::<String, _>("user_id").map_err(map_sqlx)?)?,
        token_hash: r.try_get("token_hash").map_err(map_sqlx)?,
        device_name: r.try_get("device_name").map_err(map_sqlx)?,
        user_agent: r.try_get("user_agent").map_err(map_sqlx)?,
        ip_address: r.try_get("ip_address").map_err(map_sqlx)?,
        location: r.try_get("location").map_err(map_sqlx)?,
        last_seen_at: last_seen_raw
            .as_deref()
            .map(parse_dt)
            .transpose()?
            .unwrap_or(created_at),
        expires_at: parse_dt(&r.try_get::<String, _>("expires_at").map_err(map_sqlx)?)?,
        revoked_at: revoked_raw.as_deref().map(parse_dt).transpose()?,
        created_at,
    })
}

fn decode_message_row(row: &sqlx::sqlite::SqliteRow) -> Result<Message, DbError> {
    let id_str: String = row.try_get("id").map_err(map_sqlx)?;
    let ws_str: String = row.try_get("workspace_id").map_err(map_sqlx)?;
    let ch_str: String = row.try_get("channel_id").map_err(map_sqlx)?;
    let thread_str: Option<String> = row.try_get("thread_id").map_err(map_sqlx)?;
    let author_json: String = row.try_get("author_json").map_err(map_sqlx)?;
    let content_json: String = row.try_get("content_json").map_err(map_sqlx)?;
    let client_nonce: Option<String> = row.try_get("client_nonce").map_err(map_sqlx)?;
    let created_str: String = row.try_get("created_at").map_err(map_sqlx)?;

    let author: ActorRef = serde_json::from_str(&author_json)
        .map_err(|e| DbError::Internal(format!("invalid author_json: {e}")))?;
    let content: MessageContent = serde_json::from_str(&content_json)
        .map_err(|e| DbError::Internal(format!("invalid content_json: {e}")))?;

    Ok(Message {
        id: parse_id(&id_str)?,
        workspace_id: parse_id(&ws_str)?,
        channel_id: parse_id(&ch_str)?,
        thread_id: thread_str.as_deref().map(parse_id).transpose()?,
        author,
        content,
        client_nonce,
        created_at: parse_dt(&created_str)?,
    })
}

fn decode_card_row(row: &sqlx::sqlite::SqliteRow) -> Result<LiveCard, DbError> {
    let id_str: String = row.try_get("id").map_err(map_sqlx)?;
    let ws_str: String = row.try_get("workspace_id").map_err(map_sqlx)?;
    let entity_key: String = row.try_get("entity_key").map_err(map_sqlx)?;
    let ch_str: String = row.try_get("channel_id").map_err(map_sqlx)?;
    let title: String = row.try_get("title").map_err(map_sqlx)?;
    let status_str: String = row.try_get("status").map_err(map_sqlx)?;
    let version: i64 = row.try_get("version").map_err(map_sqlx)?;
    let phases_json: String = row.try_get("phases_json").map_err(map_sqlx)?;
    let metrics_json: String = row.try_get("metrics_json").map_err(map_sqlx)?;
    let actions_json: String = row.try_get("actions_json").map_err(map_sqlx)?;
    let pinned: i64 = row.try_get("pinned").map_err(map_sqlx)?;
    let created_str: String = row.try_get("created_at").map_err(map_sqlx)?;
    let updated_str: String = row.try_get("updated_at").map_err(map_sqlx)?;

    let phases: Vec<CardPhase> = serde_json::from_str(&phases_json)
        .map_err(|e| DbError::Internal(format!("invalid phases_json: {e}")))?;
    let metrics: Vec<CardMetric> = serde_json::from_str(&metrics_json)
        .map_err(|e| DbError::Internal(format!("invalid metrics_json: {e}")))?;
    let actions: Vec<CardAction> = serde_json::from_str(&actions_json)
        .map_err(|e| DbError::Internal(format!("invalid actions_json: {e}")))?;

    Ok(LiveCard {
        id: parse_id(&id_str)?,
        workspace_id: parse_id(&ws_str)?,
        entity_key,
        channel_id: parse_id(&ch_str)?,
        title,
        status: parse_card_status(&status_str)?,
        version: version as u64,
        phases,
        metrics,
        actions,
        pinned: pinned != 0,
        created_at: parse_dt(&created_str)?,
        updated_at: parse_dt(&updated_str)?,
    })
}

#[async_trait]
impl WorkspaceStore for SqliteStore {
    async fn create_workspace(&self, workspace: Workspace) -> Result<Workspace, DbError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query("INSERT INTO workspaces (id, slug, name, created_at) VALUES (?1, ?2, ?3, ?4)")
            .bind(workspace.id.to_string())
            .bind(&workspace.slug)
            .bind(&workspace.name)
            .bind(workspace.created_at.to_rfc3339())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        sqlx::query("INSERT INTO workspace_seq (workspace_id, last_seq) VALUES (?1, 0)")
            .bind(workspace.id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(workspace)
    }

    async fn list_workspaces(&self) -> Result<Vec<Workspace>, DbError> {
        let rows = sqlx::query(
            "SELECT id, slug, name, created_at FROM workspaces ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|r| {
                Ok(Workspace {
                    id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                    slug: r.try_get("slug").map_err(map_sqlx)?,
                    name: r.try_get("name").map_err(map_sqlx)?,
                    created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
                })
            })
            .collect()
    }

    async fn get_workspace(&self, workspace_id: EntityId) -> Result<Option<Workspace>, DbError> {
        let row = sqlx::query("SELECT id, slug, name, created_at FROM workspaces WHERE id = ?1")
            .bind(workspace_id.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;

        row.map(|r| {
            Ok(Workspace {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                slug: r.try_get("slug").map_err(map_sqlx)?,
                name: r.try_get("name").map_err(map_sqlx)?,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            })
        })
        .transpose()
    }

    async fn get_workspace_by_slug(&self, slug: &str) -> Result<Option<Workspace>, DbError> {
        let row = sqlx::query("SELECT id, slug, name, created_at FROM workspaces WHERE slug = ?1")
            .bind(slug)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;

        row.map(|r| {
            Ok(Workspace {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                slug: r.try_get("slug").map_err(map_sqlx)?,
                name: r.try_get("name").map_err(map_sqlx)?,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            })
        })
        .transpose()
    }
}

#[async_trait]
impl ChatStore for SqliteStore {
    async fn create_channel(&self, channel: Channel) -> Result<Channel, DbError> {
        sqlx::query(
            "INSERT INTO channels (id, workspace_id, name, kind, encrypted, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .bind(channel.id.to_string())
        .bind(channel.workspace_id.to_string())
        .bind(&channel.name)
        .bind(channel_kind_str(channel.kind))
        .bind(i64::from(channel.encrypted))
        .bind(channel.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(channel)
    }

    async fn list_channels(&self, workspace_id: EntityId) -> Result<Vec<Channel>, DbError> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, name, kind, encrypted, created_at
             FROM channels WHERE workspace_id = ?1 ORDER BY created_at ASC",
        )
        .bind(workspace_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|r| {
                Ok(Channel {
                    id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                    workspace_id: parse_id(
                        &r.try_get::<String, _>("workspace_id").map_err(map_sqlx)?,
                    )?,
                    name: r.try_get("name").map_err(map_sqlx)?,
                    kind: parse_channel_kind(&r.try_get::<String, _>("kind").map_err(map_sqlx)?)?,
                    encrypted: r.try_get::<i64, _>("encrypted").map_err(map_sqlx)? != 0,
                    created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
                })
            })
            .collect()
    }

    async fn get_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Option<Channel>, DbError> {
        let row = sqlx::query(
            "SELECT id, workspace_id, name, kind, encrypted, created_at
             FROM channels WHERE workspace_id = ?1 AND id = ?2",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        row.map(|r| {
            Ok(Channel {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                workspace_id: parse_id(&r.try_get::<String, _>("workspace_id").map_err(map_sqlx)?)?,
                name: r.try_get("name").map_err(map_sqlx)?,
                kind: parse_channel_kind(&r.try_get::<String, _>("kind").map_err(map_sqlx)?)?,
                encrypted: r.try_get::<i64, _>("encrypted").map_err(map_sqlx)? != 0,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            })
        })
        .transpose()
    }

    async fn delete_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<bool, DbError> {
        let affected = sqlx::query("DELETE FROM channels WHERE workspace_id = ?1 AND id = ?2")
            .bind(workspace_id.to_string())
            .bind(channel_id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?
            .rows_affected();
        Ok(affected > 0)
    }

    async fn append_message(&self, message: Message) -> Result<Message, DbError> {
        let channel = self
            .get_channel(message.workspace_id, message.channel_id)
            .await?;
        if channel.is_none() {
            return Err(DbError::NotFound(format!("channel {}", message.channel_id)));
        }

        let author_key = message.author.actor_key();
        let author_name = message.author.display_name().to_string();

        if let Some(ref nonce) = message.client_nonce {
            let existing = sqlx::query(
                "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
                 FROM messages
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND author_key = ?3 AND client_nonce = ?4",
            )
            .bind(message.workspace_id.to_string())
            .bind(message.channel_id.to_string())
            .bind(&author_key)
            .bind(nonce)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;

            if let Some(row) = existing {
                return decode_message_row(&row);
            }
        }

        let author_json =
            serde_json::to_string(&message.author).map_err(|e| DbError::Internal(e.to_string()))?;
        let content_json = serde_json::to_string(&message.content)
            .map_err(|e| DbError::Internal(e.to_string()))?;
        let plaintext_body = message.content.as_plaintext().map(ToOwned::to_owned);

        if let Some(tid) = message.thread_id {
            let parent_json =
                serde_json::json!({ "type": "message", "message_id": tid }).to_string();
            sqlx::query(
                "INSERT OR IGNORE INTO threads (id, workspace_id, channel_id, parent_json, archived, created_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            )
            .bind(tid.to_string())
            .bind(message.workspace_id.to_string())
            .bind(message.channel_id.to_string())
            .bind(parent_json)
            .bind(message.created_at.to_rfc3339())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        }

        sqlx::query(
            "INSERT INTO messages
                (id, workspace_id, channel_id, thread_id, author_key, author_name, author_json, content_json, plaintext_body, client_nonce, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(message.id.to_string())
        .bind(message.workspace_id.to_string())
        .bind(message.channel_id.to_string())
        .bind(message.thread_id.map(|id| id.to_string()))
        .bind(&author_key)
        .bind(&author_name)
        .bind(&author_json)
        .bind(&content_json)
        .bind(&plaintext_body)
        .bind(&message.client_nonce)
        .bind(message.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(message)
    }

    async fn get_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    ) -> Result<Option<Message>, DbError> {
        let row = sqlx::query(
            "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
             FROM messages
             WHERE workspace_id = ?1 AND channel_id = ?2 AND id = ?3",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .bind(message_id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        row.as_ref().map(decode_message_row).transpose()
    }

    async fn update_message_content(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        content: MessageContent,
    ) -> Result<Option<Message>, DbError> {
        let content_json =
            serde_json::to_string(&content).map_err(|e| DbError::Internal(e.to_string()))?;
        let plaintext_body = content.as_plaintext().map(str::to_string);

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let affected = sqlx::query(
            "UPDATE messages SET content_json = ?1, plaintext_body = ?2
             WHERE workspace_id = ?3 AND channel_id = ?4 AND id = ?5",
        )
        .bind(&content_json)
        .bind(&plaintext_body)
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .bind(message_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if affected == 0 {
            tx.rollback().await.map_err(map_sqlx)?;
            return Ok(None);
        }

        // Refresh FTS5 row for plaintext edits.
        sqlx::query("DELETE FROM messages_fts WHERE message_id = ?1")
            .bind(message_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        let row = sqlx::query(
            "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
             FROM messages
             WHERE workspace_id = ?1 AND channel_id = ?2 AND id = ?3",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .bind(message_id.to_string())
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let updated = decode_message_row(&row)?;

        if let Some(body) = plaintext_body {
            sqlx::query(
                "INSERT INTO messages_fts(message_id, workspace_id, channel_id, author_name, body, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .bind(updated.id.to_string())
            .bind(updated.workspace_id.to_string())
            .bind(updated.channel_id.to_string())
            .bind(updated.author.display_name())
            .bind(body)
            .bind(updated.created_at.to_rfc3339())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(updated))
    }

    async fn delete_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    ) -> Result<bool, DbError> {
        let affected = sqlx::query(
            "DELETE FROM messages WHERE workspace_id = ?1 AND channel_id = ?2 AND id = ?3",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .bind(message_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(affected > 0)
    }

    async fn list_messages(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
             FROM (
                 SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
                 FROM messages
                 WHERE workspace_id = ?1 AND channel_id = ?2
                 ORDER BY id DESC
                 LIMIT ?3
             )
             ORDER BY id ASC",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter().map(decode_message_row).collect()
    }

    async fn list_messages_around(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        anchor_message_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError> {
        let limit = limit.max(1);
        let before_limit = (limit / 2) + 1;
        let after_limit = limit.saturating_sub(before_limit);
        let ws = workspace_id.to_string();
        let ch = channel_id.to_string();
        let anchor = anchor_message_id.to_string();

        let before_rows = sqlx::query(
            "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
             FROM (
                 SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
                 FROM messages
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND id <= ?3
                 ORDER BY id DESC
                 LIMIT ?4
             )
             ORDER BY id ASC",
        )
        .bind(&ws)
        .bind(&ch)
        .bind(&anchor)
        .bind(before_limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let after_rows = if after_limit > 0 {
            sqlx::query(
                "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
                 FROM messages
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND id > ?3
                 ORDER BY id ASC
                 LIMIT ?4",
            )
            .bind(&ws)
            .bind(&ch)
            .bind(&anchor)
            .bind(after_limit as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?
        } else {
            Vec::new()
        };

        let mut out: Vec<Message> = before_rows
            .iter()
            .chain(after_rows.iter())
            .map(decode_message_row)
            .collect::<Result<Vec<_>, _>>()?;

        if out.is_empty() {
            return self.list_messages(workspace_id, channel_id, limit).await;
        }
        out.sort_by_key(|a| a.id.to_string());
        Ok(out)
    }

    async fn toggle_reaction(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        actor_key: &str,
        emoji: &str,
    ) -> Result<bool, DbError> {
        let deleted = sqlx::query(
            "DELETE FROM message_reactions
             WHERE workspace_id = ?1 AND channel_id = ?2 AND message_id = ?3
               AND actor_key = ?4 AND emoji = ?5",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .bind(message_id.to_string())
        .bind(actor_key)
        .bind(emoji)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if deleted > 0 {
            return Ok(false);
        }

        sqlx::query(
            "INSERT INTO message_reactions (workspace_id, channel_id, message_id, actor_key, emoji, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .bind(message_id.to_string())
        .bind(actor_key)
        .bind(emoji)
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(true)
    }

    async fn list_channel_reactions(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Vec<ReactionRecord>, DbError> {
        let rows = sqlx::query(
            "SELECT message_id, actor_key, emoji
             FROM message_reactions
             WHERE workspace_id = ?1 AND channel_id = ?2
             ORDER BY created_at ASC",
        )
        .bind(workspace_id.to_string())
        .bind(channel_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.into_iter()
            .map(|r| {
                Ok(ReactionRecord {
                    message_id: parse_id(&r.try_get::<String, _>("message_id").map_err(map_sqlx)?)?,
                    actor_key: r.try_get("actor_key").map_err(map_sqlx)?,
                    emoji: r.try_get("emoji").map_err(map_sqlx)?,
                })
            })
            .collect()
    }
}

#[async_trait]
impl CardStore for SqliteStore {
    async fn upsert_card(&self, card: LiveCard) -> Result<LiveCard, DbError> {
        let phases_json =
            serde_json::to_string(&card.phases).map_err(|e| DbError::Internal(e.to_string()))?;
        let metrics_json =
            serde_json::to_string(&card.metrics).map_err(|e| DbError::Internal(e.to_string()))?;
        let actions_json =
            serde_json::to_string(&card.actions).map_err(|e| DbError::Internal(e.to_string()))?;

        let row = sqlx::query(
            "INSERT INTO live_cards
                (id, workspace_id, entity_key, channel_id, title, status, version, phases_json, metrics_json, actions_json, pinned, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(workspace_id, entity_key) DO UPDATE SET
                channel_id = excluded.channel_id,
                title = excluded.title,
                status = excluded.status,
                version = live_cards.version + 1,
                phases_json = excluded.phases_json,
                metrics_json = excluded.metrics_json,
                actions_json = excluded.actions_json,
                pinned = excluded.pinned,
                updated_at = excluded.updated_at
             RETURNING id, workspace_id, entity_key, channel_id, title, status, version, phases_json, metrics_json, actions_json, pinned, created_at, updated_at",
        )
        .bind(card.id.to_string())
        .bind(card.workspace_id.to_string())
        .bind(&card.entity_key)
        .bind(card.channel_id.to_string())
        .bind(&card.title)
        .bind(card_status_str(card.status))
        .bind(&phases_json)
        .bind(&metrics_json)
        .bind(&actions_json)
        .bind(i64::from(card.pinned))
        .bind(card.created_at.to_rfc3339())
        .bind(card.updated_at.to_rfc3339())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;

        decode_card_row(&row)
    }

    async fn get_card_by_key(
        &self,
        workspace_id: EntityId,
        entity_key: &str,
    ) -> Result<Option<LiveCard>, DbError> {
        let row = sqlx::query(
            "SELECT id, workspace_id, entity_key, channel_id, title, status, version, phases_json, metrics_json, actions_json, pinned, created_at, updated_at
             FROM live_cards WHERE workspace_id = ?1 AND entity_key = ?2",
        )
        .bind(workspace_id.to_string())
        .bind(entity_key)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        row.as_ref().map(decode_card_row).transpose()
    }

    async fn list_cards(&self, workspace_id: EntityId) -> Result<Vec<LiveCard>, DbError> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, entity_key, channel_id, title, status, version, phases_json, metrics_json, actions_json, pinned, created_at, updated_at
             FROM live_cards WHERE workspace_id = ?1 ORDER BY updated_at DESC",
        )
        .bind(workspace_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter().map(decode_card_row).collect()
    }
}

#[async_trait]
impl EventLogStore for SqliteStore {
    async fn append_workspace_event(
        &self,
        workspace_id: EntityId,
        event_type: &str,
        payload_json: String,
    ) -> Result<WorkspaceEventRecord, DbError> {
        let now = Utc::now();
        let ws_str = workspace_id.to_string();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let seq_row = sqlx::query(
            "UPDATE workspace_seq SET last_seq = last_seq + 1 WHERE workspace_id = ?1 RETURNING last_seq",
        )
        .bind(&ws_str)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let seq = match seq_row {
            Some(row) => row.try_get::<i64, _>("last_seq").map_err(map_sqlx)? as u64,
            None => {
                return Err(DbError::NotFound(format!("workspace {workspace_id}")));
            }
        };

        sqlx::query(
            "INSERT INTO workspace_events (workspace_id, seq, event_type, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(&ws_str)
        .bind(seq as i64)
        .bind(event_type)
        .bind(&payload_json)
        .bind(now.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;

        Ok(WorkspaceEventRecord {
            workspace_id,
            seq,
            event_type: event_type.to_string(),
            payload_json,
            created_at: now,
        })
    }

    async fn replay_workspace_events(
        &self,
        workspace_id: EntityId,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<WorkspaceEventRecord>, DbError> {
        let rows = sqlx::query(
            "SELECT workspace_id, seq, event_type, payload_json, created_at
             FROM workspace_events
             WHERE workspace_id = ?1 AND seq > ?2
             ORDER BY seq ASC
             LIMIT ?3",
        )
        .bind(workspace_id.to_string())
        .bind(after_seq as i64)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|r| {
                Ok(WorkspaceEventRecord {
                    workspace_id: parse_id(
                        &r.try_get::<String, _>("workspace_id").map_err(map_sqlx)?,
                    )?,
                    seq: r.try_get::<i64, _>("seq").map_err(map_sqlx)? as u64,
                    event_type: r.try_get("event_type").map_err(map_sqlx)?,
                    payload_json: r.try_get("payload_json").map_err(map_sqlx)?,
                    created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
                })
            })
            .collect()
    }

    async fn latest_workspace_seq(&self, workspace_id: EntityId) -> Result<u64, DbError> {
        let row = sqlx::query("SELECT last_seq FROM workspace_seq WHERE workspace_id = ?1")
            .bind(workspace_id.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;

        match row {
            Some(r) => Ok(r.try_get::<i64, _>("last_seq").map_err(map_sqlx)? as u64),
            None => Ok(0),
        }
    }

    async fn upsert_read_cursor(&self, cursor: ReadCursor) -> Result<ReadCursor, DbError> {
        sqlx::query(
            "INSERT INTO read_cursors (user_id, workspace_id, channel_id, last_read_seq, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id, workspace_id, channel_id) DO UPDATE SET
                last_read_seq = MAX(read_cursors.last_read_seq, excluded.last_read_seq),
                updated_at = excluded.updated_at",
        )
        .bind(cursor.user_id.to_string())
        .bind(cursor.workspace_id.to_string())
        .bind(cursor.channel_id.to_string())
        .bind(cursor.last_read_seq as i64)
        .bind(cursor.updated_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(cursor)
    }

    async fn list_read_cursors(
        &self,
        user_id: EntityId,
        workspace_id: EntityId,
    ) -> Result<Vec<ReadCursor>, DbError> {
        let rows = sqlx::query(
            "SELECT user_id, workspace_id, channel_id, last_read_seq, updated_at
             FROM read_cursors WHERE user_id = ?1 AND workspace_id = ?2",
        )
        .bind(user_id.to_string())
        .bind(workspace_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|r| {
                Ok(ReadCursor {
                    user_id: parse_id(&r.try_get::<String, _>("user_id").map_err(map_sqlx)?)?,
                    workspace_id: parse_id(
                        &r.try_get::<String, _>("workspace_id").map_err(map_sqlx)?,
                    )?,
                    channel_id: parse_id(&r.try_get::<String, _>("channel_id").map_err(map_sqlx)?)?,
                    last_read_seq: r.try_get::<i64, _>("last_read_seq").map_err(map_sqlx)? as u64,
                    updated_at: parse_dt(&r.try_get::<String, _>("updated_at").map_err(map_sqlx)?)?,
                })
            })
            .collect()
    }

    async fn prune_workspace_events_before(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError> {
        let res = sqlx::query("DELETE FROM workspace_events WHERE created_at < ?1")
            .bind(cutoff.to_rfc3339())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(res.rows_affected())
    }
}

#[async_trait]
impl SearchStore for SqliteStore {
    async fn search(
        &self,
        workspace_id: EntityId,
        request: &SearchRequest,
    ) -> Result<SearchPage, DbError> {
        let parsed = request.parsed();
        if parsed.is_empty() {
            return Ok(SearchPage {
                hits: Vec::new(),
                total: 0,
                offset: request.offset,
                limit: request.limit,
                has_more: false,
            });
        }
        let date_bounds = parsed
            .filters
            .date_bounds(Utc::now().date_naive())
            .map_err(|e| DbError::InvalidQuery(e.to_string()))?;

        let allowed: Option<HashSet<EntityId>> = request
            .allowed_channel_ids
            .as_ref()
            .map(|ids| ids.iter().copied().collect());

        let channels = self.list_channels(workspace_id).await?;
        let channel_names: HashMap<EntityId, String> = channels
            .into_iter()
            .filter(|ch| allowed.as_ref().is_none_or(|set| set.contains(&ch.id)))
            .map(|ch| (ch.id, ch.name))
            .collect();

        if channel_names.is_empty() {
            return Ok(SearchPage {
                hits: Vec::new(),
                total: 0,
                offset: request.offset,
                limit: request.limit,
                has_more: false,
            });
        }

        let mut hits = Vec::new();
        let ws = workspace_id.to_string();

        if parsed.filters.kind != Some(SearchHitKind::Card) {
            // Use FTS5 when free-text terms are present; fall back to direct scan for filter-only queries.
            let msg_rows = if !parsed.terms.is_empty() {
                let fts_query = parsed
                    .terms
                    .iter()
                    .map(|tok| format!("\"{}\"", tok.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(" ");
                let fts_rows = sqlx::query(
                    "SELECT m.id, m.workspace_id, m.channel_id, m.thread_id, m.author_json, m.content_json, m.client_nonce, m.created_at
                     FROM messages_fts f
                     JOIN messages m ON m.id = f.message_id
                     WHERE f.workspace_id = ?1 AND messages_fts MATCH ?2
                     ORDER BY m.created_at DESC
                     LIMIT 500",
                )
                .bind(&ws)
                .bind(&fts_query)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?;
                if fts_rows.is_empty() {
                    // Substring fallback for partial tokens (e.g. "pay" matching "payments", or symbols).
                    sqlx::query(
                        "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
                         FROM messages
                         WHERE workspace_id = ?1 AND plaintext_body IS NOT NULL
                         ORDER BY created_at DESC
                         LIMIT 500",
                    )
                    .bind(&ws)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(map_sqlx)?
                } else {
                    fts_rows
                }
            } else {
                sqlx::query(
                    "SELECT id, workspace_id, channel_id, thread_id, author_json, content_json, client_nonce, created_at
                     FROM messages
                     WHERE workspace_id = ?1 AND plaintext_body IS NOT NULL
                     ORDER BY created_at DESC
                     LIMIT 500",
                )
                .bind(&ws)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
            };

            for row in &msg_rows {
                let msg = decode_message_row(row)?;
                let Some(ch_name) = channel_names.get(&msg.channel_id) else {
                    continue;
                };
                if let Some(snippet) = message_matches_query(&msg, ch_name, &parsed, date_bounds) {
                    hits.push(SearchHit {
                        id: msg.id,
                        kind: SearchHitKind::Message,
                        workspace_id: msg.workspace_id,
                        channel_id: msg.channel_id,
                        channel_name: ch_name.clone(),
                        author_name: msg.author.display_name().to_string(),
                        author_is_app: msg.author.is_app(),
                        app_category: msg.author.app_category().map(ToString::to_string),
                        entity_key: None,
                        snippet,
                        created_at: msg.created_at,
                        from_local_cache: false,
                    });
                }
            }
        }

        if parsed.filters.kind != Some(SearchHitKind::Message) {
            let cards = self.list_cards(workspace_id).await?;
            for card in &cards {
                let Some(ch_name) = channel_names.get(&card.channel_id) else {
                    continue;
                };
                if let Some(snippet) = card_matches_query(card, ch_name, &parsed, date_bounds) {
                    let (app_name, cat) = infer_card_app(&card.entity_key);
                    hits.push(SearchHit {
                        id: card.id,
                        kind: SearchHitKind::Card,
                        workspace_id: card.workspace_id,
                        channel_id: card.channel_id,
                        channel_name: ch_name.clone(),
                        author_name: app_name.to_string(),
                        author_is_app: true,
                        app_category: cat.map(ToString::to_string),
                        entity_key: Some(card.entity_key.clone()),
                        snippet,
                        created_at: card.updated_at,
                        from_local_cache: false,
                    });
                }
            }
        }

        match request.sort {
            SearchSort::Newest => hits.sort_by_key(|a| std::cmp::Reverse(a.created_at)),
            SearchSort::Oldest => hits.sort_by_key(|a| a.created_at),
        }

        let total = hits.len();
        let limit = request.limit.clamp(1, 100);
        let offset = request.offset.min(total);
        let page_hits: Vec<SearchHit> = hits.into_iter().skip(offset).take(limit).collect();
        let has_more = offset + page_hits.len() < total;

        Ok(SearchPage {
            hits: page_hits,
            total,
            offset,
            limit,
            has_more,
        })
    }
}

#[async_trait]
impl AuthStore for SqliteStore {
    async fn create_local_user(&self, user: User, password_hash: String) -> Result<User, DbError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query(
            "INSERT INTO users (id, handle, display_name, created_at) VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(user.id.to_string())
        .bind(&user.handle)
        .bind(&user.display_name)
        .bind(user.created_at.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query("INSERT INTO user_seq (user_id, last_seq) VALUES (?1, 0)")
            .bind(user.id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO local_credentials (user_id, password_hash, updated_at) VALUES (?1, ?2, ?3)",
        )
        .bind(user.id.to_string())
        .bind(&password_hash)
        .bind(user.created_at.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO user_identities (id, user_id, workspace_id, provider_type, provider_id, external_subject, created_at)
             VALUES (?1, ?2, NULL, 'local_password', 'local', ?3, ?4)",
        )
        .bind(EntityId::now().to_string())
        .bind(user.id.to_string())
        .bind(&user.handle)
        .bind(user.created_at.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(user)
    }

    async fn find_or_create_external_user(
        &self,
        provider_type: &str,
        provider_id: &str,
        external_subject: &str,
        preferred_handle: &str,
        display_name: &str,
    ) -> Result<User, DbError> {
        let existing = sqlx::query(
            "SELECT u.id, u.handle, u.display_name, u.created_at
             FROM users u
             INNER JOIN user_identities i ON i.user_id = u.id
             WHERE i.provider_type = ?1 AND i.provider_id = ?2 AND i.external_subject = ?3",
        )
        .bind(provider_type)
        .bind(provider_id)
        .bind(external_subject)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if let Some(r) = existing {
            return Ok(User {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                handle: r.try_get("handle").map_err(map_sqlx)?,
                display_name: r.try_get("display_name").map_err(map_sqlx)?,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            });
        }

        let now = Utc::now();
        let user_id = EntityId::now();
        // Sanitize handle and append short unique suffix if already taken.
        let base: String = preferred_handle
            .to_lowercase()
            .chars()
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == '-')
            .take(24)
            .collect();
        let base = if base.len() >= 2 {
            base
        } else {
            "user".to_string()
        };
        let handle_taken: bool = sqlx::query("SELECT 1 FROM users WHERE handle = ?1")
            .bind(&base)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();
        let handle = if handle_taken {
            format!("{base}-{}", &user_id.to_string()[..6])
        } else {
            base
        };

        let user = User {
            id: user_id,
            handle,
            display_name: if display_name.trim().is_empty() {
                preferred_handle.to_string()
            } else {
                display_name.to_string()
            },
            created_at: now,
        };

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query(
            "INSERT INTO users (id, handle, display_name, created_at) VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(user.id.to_string())
        .bind(&user.handle)
        .bind(&user.display_name)
        .bind(user.created_at.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query("INSERT INTO user_seq (user_id, last_seq) VALUES (?1, 0)")
            .bind(user.id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        sqlx::query(
            "INSERT INTO user_identities (id, user_id, workspace_id, provider_type, provider_id, external_subject, created_at)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6)",
        )
        .bind(EntityId::now().to_string())
        .bind(user.id.to_string())
        .bind(provider_type)
        .bind(provider_id)
        .bind(external_subject)
        .bind(now.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(user)
    }

    async fn get_local_user_by_handle(
        &self,
        handle: &str,
    ) -> Result<Option<(User, String)>, DbError> {
        let row = sqlx::query(
            "SELECT u.id, u.handle, u.display_name, u.created_at, c.password_hash
             FROM users u
             INNER JOIN local_credentials c ON c.user_id = u.id
             WHERE u.handle = ?1",
        )
        .bind(handle)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        row.map(|r| {
            let user = User {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                handle: r.try_get("handle").map_err(map_sqlx)?,
                display_name: r.try_get("display_name").map_err(map_sqlx)?,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            };
            let hash: String = r.try_get("password_hash").map_err(map_sqlx)?;
            Ok((user, hash))
        })
        .transpose()
    }

    async fn get_user_by_id(&self, user_id: EntityId) -> Result<Option<User>, DbError> {
        let row =
            sqlx::query("SELECT id, handle, display_name, created_at FROM users WHERE id = ?1")
                .bind(user_id.to_string())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;

        row.map(|r| {
            Ok(User {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                handle: r.try_get("handle").map_err(map_sqlx)?,
                display_name: r.try_get("display_name").map_err(map_sqlx)?,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            })
        })
        .transpose()
    }

    async fn get_user_by_handle(&self, handle: &str) -> Result<Option<User>, DbError> {
        let row =
            sqlx::query("SELECT id, handle, display_name, created_at FROM users WHERE handle = ?1")
                .bind(handle)
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;

        row.map(|r| {
            Ok(User {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                handle: r.try_get("handle").map_err(map_sqlx)?,
                display_name: r.try_get("display_name").map_err(map_sqlx)?,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            })
        })
        .transpose()
    }

    async fn count_users(&self) -> Result<u64, DbError> {
        let row = sqlx::query("SELECT COUNT(*) AS cnt FROM users")
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(row.try_get::<i64, _>("cnt").map_err(map_sqlx)? as u64)
    }

    async fn create_session(&self, session: SessionRecord) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO sessions
                (id, user_id, token_hash, device_name, user_agent, ip_address, location, last_seen_at, expires_at, revoked_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(session.id.to_string())
        .bind(session.user_id.to_string())
        .bind(&session.token_hash)
        .bind(&session.device_name)
        .bind(&session.user_agent)
        .bind(&session.ip_address)
        .bind(&session.location)
        .bind(session.last_seen_at.to_rfc3339())
        .bind(session.expires_at.to_rfc3339())
        .bind(session.revoked_at.map(|d| d.to_rfc3339()))
        .bind(session.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn get_session_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<SessionRecord>, DbError> {
        let row = sqlx::query(
            "SELECT id, user_id, token_hash, device_name, user_agent, ip_address, location, last_seen_at, expires_at, revoked_at, created_at
             FROM sessions WHERE token_hash = ?1",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        row.as_ref().map(decode_session_row).transpose()
    }

    async fn revoke_session_by_hash(&self, token_hash: &str) -> Result<(), DbError> {
        sqlx::query("UPDATE sessions SET revoked_at = ?1 WHERE token_hash = ?2")
            .bind(Utc::now().to_rfc3339())
            .bind(token_hash)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(())
    }

    async fn list_user_sessions(&self, user_id: EntityId) -> Result<Vec<SessionRecord>, DbError> {
        let now_str = Utc::now().to_rfc3339();
        let rows = sqlx::query(
            "SELECT id, user_id, token_hash, device_name, user_agent, ip_address, location, last_seen_at, expires_at, revoked_at, created_at
             FROM sessions
             WHERE user_id = ?1 AND revoked_at IS NULL AND expires_at > ?2
             ORDER BY COALESCE(last_seen_at, created_at) DESC",
        )
        .bind(user_id.to_string())
        .bind(now_str)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter().map(decode_session_row).collect()
    }

    async fn revoke_session_by_id(
        &self,
        user_id: EntityId,
        session_id: EntityId,
    ) -> Result<bool, DbError> {
        let affected = sqlx::query(
            "UPDATE sessions SET revoked_at = ?1
             WHERE user_id = ?2 AND id = ?3 AND revoked_at IS NULL",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(user_id.to_string())
        .bind(session_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(affected > 0)
    }

    async fn revoke_other_sessions(
        &self,
        user_id: EntityId,
        keep_token_hash: &str,
    ) -> Result<u64, DbError> {
        let affected = sqlx::query(
            "UPDATE sessions SET revoked_at = ?1
             WHERE user_id = ?2 AND token_hash != ?3 AND revoked_at IS NULL",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(user_id.to_string())
        .bind(keep_token_hash)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(affected)
    }

    async fn touch_session_last_seen(
        &self,
        token_hash: &str,
        seen_at: DateTime<Utc>,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE sessions SET last_seen_at = ?1 WHERE token_hash = ?2")
            .bind(seen_at.to_rfc3339())
            .bind(token_hash)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(())
    }

    async fn create_app_token(&self, token: AppTokenRecord) -> Result<(), DbError> {
        let channels_json = token
            .allowed_channels
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| DbError::Internal(e.to_string()))?;

        sqlx::query(
            "INSERT INTO app_tokens
                (id, workspace_id, app_id, installation_id, name, token_hash, scopes, allowed_channels_json, expires_at, revoked_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(token.id.to_string())
        .bind(token.workspace_id.to_string())
        .bind(token.app_id.to_string())
        .bind(token.installation_id.to_string())
        .bind(&token.name)
        .bind(&token.token_hash)
        .bind(token.scopes as i64)
        .bind(&channels_json)
        .bind(token.expires_at.map(|d| d.to_rfc3339()))
        .bind(token.revoked_at.map(|d| d.to_rfc3339()))
        .bind(token.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn get_app_token_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<AppTokenRecord>, DbError> {
        let row = sqlx::query(
            "SELECT id, workspace_id, app_id, installation_id, name, token_hash, scopes, allowed_channels_json, expires_at, revoked_at, created_at
             FROM app_tokens WHERE token_hash = ?1",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        row.map(|r| {
            let channels_raw: Option<String> =
                r.try_get("allowed_channels_json").map_err(map_sqlx)?;
            let allowed_channels: Option<Vec<EntityId>> = channels_raw
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| DbError::Internal(e.to_string()))?;
            let expires_raw: Option<String> = r.try_get("expires_at").map_err(map_sqlx)?;
            let revoked_raw: Option<String> = r.try_get("revoked_at").map_err(map_sqlx)?;

            Ok(AppTokenRecord {
                id: parse_id(&r.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                workspace_id: parse_id(&r.try_get::<String, _>("workspace_id").map_err(map_sqlx)?)?,
                app_id: parse_id(&r.try_get::<String, _>("app_id").map_err(map_sqlx)?)?,
                installation_id: parse_id(
                    &r.try_get::<String, _>("installation_id")
                        .map_err(map_sqlx)?,
                )?,
                name: r.try_get("name").map_err(map_sqlx)?,
                token_hash: r.try_get("token_hash").map_err(map_sqlx)?,
                scopes: r.try_get::<i64, _>("scopes").map_err(map_sqlx)? as u64,
                allowed_channels,
                expires_at: expires_raw.as_deref().map(parse_dt).transpose()?,
                revoked_at: revoked_raw.as_deref().map(parse_dt).transpose()?,
                created_at: parse_dt(&r.try_get::<String, _>("created_at").map_err(map_sqlx)?)?,
            })
        })
        .transpose()
    }

    async fn revoke_app_token(
        &self,
        workspace_id: EntityId,
        token_id: EntityId,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE app_tokens SET revoked_at = ?1 WHERE workspace_id = ?2 AND id = ?3")
            .bind(Utc::now().to_rfc3339())
            .bind(workspace_id.to_string())
            .bind(token_id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(())
    }

    async fn prune_expired_sessions(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError> {
        let res = sqlx::query(
            "DELETE FROM sessions
             WHERE expires_at < ?1 OR (revoked_at IS NOT NULL AND revoked_at < ?1)",
        )
        .bind(cutoff.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(res.rows_affected())
    }
}

#[async_trait]
impl RbacStore for SqliteStore {
    async fn upsert_role(&self, role: Role) -> Result<Role, DbError> {
        sqlx::query(
            "INSERT INTO roles (id, workspace_id, name, permissions, mentionable, external_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(workspace_id, name) DO UPDATE SET
               permissions = excluded.permissions,
               mentionable = excluded.mentionable,
               external_id = excluded.external_id",
        )
        .bind(role.id.to_string())
        .bind(role.workspace_id.to_string())
        .bind(&role.name)
        .bind(role.permissions as i64)
        .bind(if role.mentionable { 1i64 } else { 0i64 })
        .bind(&role.external_id)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let row = sqlx::query(
            "SELECT id, workspace_id, name, permissions, mentionable, external_id
             FROM roles WHERE workspace_id = ?1 AND name = ?2",
        )
        .bind(role.workspace_id.to_string())
        .bind(&role.name)
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(Role {
            id: parse_id(&row.try_get::<String, _>("id").map_err(map_sqlx)?)?,
            workspace_id: parse_id(&row.try_get::<String, _>("workspace_id").map_err(map_sqlx)?)?,
            name: row.try_get("name").map_err(map_sqlx)?,
            permissions: row.try_get::<i64, _>("permissions").map_err(map_sqlx)? as u64,
            mentionable: row.try_get::<i64, _>("mentionable").map_err(map_sqlx)? != 0,
            external_id: row.try_get("external_id").map_err(map_sqlx)?,
        })
    }

    async fn list_roles(&self, workspace_id: EntityId) -> Result<Vec<Role>, DbError> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, name, permissions, mentionable, external_id
             FROM roles WHERE workspace_id = ?1 ORDER BY name ASC",
        )
        .bind(workspace_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.into_iter()
            .map(|row| {
                Ok(Role {
                    id: parse_id(&row.try_get::<String, _>("id").map_err(map_sqlx)?)?,
                    workspace_id: parse_id(
                        &row.try_get::<String, _>("workspace_id").map_err(map_sqlx)?,
                    )?,
                    name: row.try_get("name").map_err(map_sqlx)?,
                    permissions: row.try_get::<i64, _>("permissions").map_err(map_sqlx)? as u64,
                    mentionable: row.try_get::<i64, _>("mentionable").map_err(map_sqlx)? != 0,
                    external_id: row.try_get("external_id").map_err(map_sqlx)?,
                })
            })
            .collect()
    }

    async fn ensure_member(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<(), DbError> {
        sqlx::query(
            "INSERT OR IGNORE INTO workspace_members (workspace_id, user_id, status, external_id, joined_at)
             VALUES (?1, ?2, 'active', NULL, ?3)",
        )
        .bind(workspace_id.to_string())
        .bind(user_id.to_string())
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn count_members(&self, workspace_id: EntityId) -> Result<u64, DbError> {
        let row =
            sqlx::query("SELECT COUNT(*) AS cnt FROM workspace_members WHERE workspace_id = ?1")
                .bind(workspace_id.to_string())
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx)?;
        Ok(row.try_get::<i64, _>("cnt").map_err(map_sqlx)? as u64)
    }

    async fn assign_role(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        role_id: EntityId,
    ) -> Result<(), DbError> {
        self.ensure_member(workspace_id, user_id).await?;
        sqlx::query(
            "INSERT OR IGNORE INTO member_roles (workspace_id, user_id, role_id)
             VALUES (?1, ?2, ?3)",
        )
        .bind(workspace_id.to_string())
        .bind(user_id.to_string())
        .bind(role_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn revoke_role(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        role_id: EntityId,
    ) -> Result<(), DbError> {
        sqlx::query(
            "DELETE FROM member_roles WHERE workspace_id = ?1 AND user_id = ?2 AND role_id = ?3",
        )
        .bind(workspace_id.to_string())
        .bind(user_id.to_string())
        .bind(role_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn list_member_role_ids(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<Vec<EntityId>, DbError> {
        let rows = sqlx::query(
            "SELECT role_id FROM member_roles WHERE workspace_id = ?1 AND user_id = ?2",
        )
        .bind(workspace_id.to_string())
        .bind(user_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.into_iter()
            .map(|r| parse_id(&r.try_get::<String, _>("role_id").map_err(map_sqlx)?))
            .collect()
    }

    async fn upsert_channel_override(&self, ov: ChannelOverride) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO channel_overrides (channel_id, role_id, allow, deny)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(channel_id, role_id) DO UPDATE SET
               allow = excluded.allow,
               deny = excluded.deny",
        )
        .bind(ov.channel_id.to_string())
        .bind(ov.role_id.to_string())
        .bind(ov.allow as i64)
        .bind(ov.deny as i64)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    async fn list_channel_overrides(
        &self,
        channel_id: EntityId,
    ) -> Result<Vec<ChannelOverride>, DbError> {
        let rows = sqlx::query(
            "SELECT channel_id, role_id, allow, deny FROM channel_overrides WHERE channel_id = ?1",
        )
        .bind(channel_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.into_iter()
            .map(|row| {
                Ok(ChannelOverride {
                    channel_id: parse_id(
                        &row.try_get::<String, _>("channel_id").map_err(map_sqlx)?,
                    )?,
                    role_id: parse_id(&row.try_get::<String, _>("role_id").map_err(map_sqlx)?)?,
                    allow: row.try_get::<i64, _>("allow").map_err(map_sqlx)? as u64,
                    deny: row.try_get::<i64, _>("deny").map_err(map_sqlx)? as u64,
                })
            })
            .collect()
    }

    async fn ensure_default_roles(&self, workspace_id: EntityId) -> Result<(Role, Role), DbError> {
        let owner = self
            .upsert_role(Role {
                id: EntityId::now(),
                workspace_id,
                name: "owner".to_string(),
                permissions: Permissions::ADMIN,
                mentionable: false,
                external_id: None,
            })
            .await?;
        let member = self
            .upsert_role(Role {
                id: EntityId::now(),
                workspace_id,
                name: "member".to_string(),
                permissions: Permissions::DEFAULT_MEMBER,
                mentionable: false,
                external_id: None,
            })
            .await?;
        Ok((owner, member))
    }

    async fn list_workspace_members(
        &self,
        workspace_id: EntityId,
    ) -> Result<Vec<WorkspaceMemberInfo>, DbError> {
        let rows = sqlx::query(
            "SELECT u.id, u.handle,
                    COALESCE(NULLIF(wm.display_name, ''), u.display_name) AS display_name,
                    NULLIF(wm.nickname, '') AS nickname,
                    NULLIF(wm.avatar_blob_sha256, '') AS avatar_blob_sha256,
                    r.name AS role_name
             FROM workspace_members wm
             INNER JOIN users u ON u.id = wm.user_id
             LEFT JOIN member_roles mr ON mr.workspace_id = wm.workspace_id AND mr.user_id = wm.user_id
             LEFT JOIN roles r ON r.id = mr.role_id
             WHERE wm.workspace_id = ?1
             ORDER BY u.handle ASC, r.name ASC",
        )
        .bind(workspace_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut members: Vec<WorkspaceMemberInfo> = Vec::new();
        for row in rows {
            let user_id = parse_id(&row.try_get::<String, _>("id").map_err(map_sqlx)?)?;
            let handle: String = row.try_get("handle").map_err(map_sqlx)?;
            let display_name: String = row.try_get("display_name").map_err(map_sqlx)?;
            let nickname: Option<String> = row.try_get("nickname").map_err(map_sqlx)?;
            let avatar_blob_sha256: Option<String> =
                row.try_get("avatar_blob_sha256").map_err(map_sqlx)?;
            let role_name: Option<String> = row.try_get("role_name").map_err(map_sqlx)?;

            if let Some(last) = members.last_mut().filter(|m| m.user_id == user_id) {
                if let Some(rn) = role_name
                    && !last.roles.contains(&rn)
                {
                    last.roles.push(rn);
                }
            } else {
                members.push(WorkspaceMemberInfo {
                    user_id,
                    handle,
                    display_name,
                    nickname,
                    avatar_blob_sha256,
                    roles: role_name.into_iter().collect(),
                });
            }
        }
        Ok(members)
    }

    async fn update_member_profile(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        display_name: Option<Option<String>>,
        nickname: Option<Option<String>>,
        avatar_blob_sha256: Option<Option<String>>,
    ) -> Result<WorkspaceMemberInfo, DbError> {
        self.ensure_member(workspace_id, user_id).await?;

        let existing = sqlx::query(
            "SELECT display_name, nickname, avatar_blob_sha256
             FROM workspace_members
             WHERE workspace_id = ?1 AND user_id = ?2",
        )
        .bind(workspace_id.to_string())
        .bind(user_id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| DbError::NotFound(format!("workspace member {user_id}")))?;

        let cur_dn: Option<String> = existing.try_get("display_name").map_err(map_sqlx)?;
        let cur_nick: Option<String> = existing.try_get("nickname").map_err(map_sqlx)?;
        let cur_avatar: Option<String> =
            existing.try_get("avatar_blob_sha256").map_err(map_sqlx)?;

        let new_dn = display_name.unwrap_or(cur_dn);
        let new_nick = nickname.unwrap_or(cur_nick);
        let new_avatar = avatar_blob_sha256.unwrap_or(cur_avatar);

        sqlx::query(
            "UPDATE workspace_members
             SET display_name = ?1, nickname = ?2, avatar_blob_sha256 = ?3
             WHERE workspace_id = ?4 AND user_id = ?5",
        )
        .bind(&new_dn)
        .bind(&new_nick)
        .bind(&new_avatar)
        .bind(workspace_id.to_string())
        .bind(user_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let members = self.list_workspace_members(workspace_id).await?;
        members
            .into_iter()
            .find(|m| m.user_id == user_id)
            .ok_or_else(|| DbError::NotFound(format!("workspace member {user_id}")))
    }

    async fn remove_member(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query("DELETE FROM member_roles WHERE workspace_id = ?1 AND user_id = ?2")
            .bind(workspace_id.to_string())
            .bind(user_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let res =
            sqlx::query("DELETE FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2")
                .bind(workspace_id.to_string())
                .bind(user_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_workspace_invite(
        &self,
        invite: WorkspaceInvite,
    ) -> Result<WorkspaceInvite, DbError> {
        sqlx::query(
            "INSERT INTO workspace_invites (code, workspace_id, created_by, max_uses, uses, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(&invite.code)
        .bind(invite.workspace_id.to_string())
        .bind(&invite.created_by)
        .bind(invite.max_uses.map(i64::from))
        .bind(i64::from(invite.uses))
        .bind(invite.expires_at.map(|d| d.to_rfc3339()))
        .bind(invite.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(invite)
    }

    async fn consume_workspace_invite(
        &self,
        code: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkspaceInvite>, DbError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query(
            "SELECT code, workspace_id, created_by, max_uses, uses, expires_at, created_at
             FROM workspace_invites WHERE code = ?1",
        )
        .bind(code)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(row) = row else {
            return Ok(None);
        };
        let ws_str: String = row.try_get("workspace_id").map_err(map_sqlx)?;
        let max_uses: Option<i64> = row.try_get("max_uses").map_err(map_sqlx)?;
        let uses: i64 = row.try_get("uses").map_err(map_sqlx)?;
        let exp_str: Option<String> = row.try_get("expires_at").map_err(map_sqlx)?;
        let created_str: String = row.try_get("created_at").map_err(map_sqlx)?;

        let expires_at = exp_str.as_deref().map(parse_dt).transpose()?;
        if expires_at.is_some_and(|e| e <= now) {
            return Ok(None);
        }
        if max_uses.is_some_and(|m| uses >= m) {
            return Ok(None);
        }

        let new_uses = uses + 1;
        sqlx::query("UPDATE workspace_invites SET uses = ?1 WHERE code = ?2")
            .bind(new_uses)
            .bind(code)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        Ok(Some(WorkspaceInvite {
            code: row.try_get("code").map_err(map_sqlx)?,
            workspace_id: parse_id(&ws_str)?,
            created_by: row.try_get("created_by").map_err(map_sqlx)?,
            max_uses: max_uses.and_then(|v| u32::try_from(v).ok()),
            uses: u32::try_from(new_uses).unwrap_or(0),
            expires_at,
            created_at: parse_dt(&created_str)?,
        }))
    }
}

fn parse_attachment_row(row: &sqlx::sqlite::SqliteRow) -> Result<Attachment, DbError> {
    let id_str: String = row.try_get("id").map_err(map_sqlx)?;
    let ws_str: String = row.try_get("workspace_id").map_err(map_sqlx)?;
    let ch_str: Option<String> = row.try_get("channel_id").map_err(map_sqlx)?;
    let status_str: String = row.try_get("status").map_err(map_sqlx)?;
    let created_str: String = row.try_get("created_at").map_err(map_sqlx)?;
    let size_i64: i64 = row.try_get("size_bytes").map_err(map_sqlx)?;
    let encrypted_i64: i64 = row.try_get("encrypted").map_err(map_sqlx)?;

    Ok(Attachment {
        id: parse_id(&id_str)?,
        workspace_id: parse_id(&ws_str)?,
        channel_id: ch_str.as_deref().map(parse_id).transpose()?,
        uploader_key: row.try_get("uploader_key").map_err(map_sqlx)?,
        filename: row.try_get("filename").map_err(map_sqlx)?,
        mime_type: row.try_get("mime_type").map_err(map_sqlx)?,
        size_bytes: u64::try_from(size_i64).unwrap_or(0),
        sha256: row.try_get("sha256").map_err(map_sqlx)?,
        encrypted: encrypted_i64 != 0,
        status: AttachmentStatus::parse(&status_str),
        created_at: parse_dt(&created_str)?,
    })
}

#[async_trait]
impl AttachmentStore for SqliteStore {
    async fn create_attachment(&self, attachment: Attachment) -> Result<Attachment, DbError> {
        sqlx::query(
            "INSERT INTO attachments (id, workspace_id, channel_id, uploader_key, filename, mime_type, size_bytes, sha256, encrypted, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(attachment.id.to_string())
        .bind(attachment.workspace_id.to_string())
        .bind(attachment.channel_id.map(|id| id.to_string()))
        .bind(&attachment.uploader_key)
        .bind(&attachment.filename)
        .bind(&attachment.mime_type)
        .bind(i64::try_from(attachment.size_bytes).unwrap_or(i64::MAX))
        .bind(&attachment.sha256)
        .bind(if attachment.encrypted { 1i64 } else { 0i64 })
        .bind(attachment.status.as_str())
        .bind(attachment.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(attachment)
    }

    async fn get_attachment(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
    ) -> Result<Option<Attachment>, DbError> {
        let row = sqlx::query(
            "SELECT id, workspace_id, channel_id, uploader_key, filename, mime_type, size_bytes, sha256, encrypted, status, created_at
             FROM attachments
             WHERE workspace_id = ?1 AND id = ?2",
        )
        .bind(workspace_id.to_string())
        .bind(attachment_id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        row.as_ref().map(parse_attachment_row).transpose()
    }

    async fn mark_attachment_ready(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
        size_bytes: u64,
        sha256: String,
    ) -> Result<Attachment, DbError> {
        let res = sqlx::query(
            "UPDATE attachments
             SET status = 'ready', size_bytes = ?1, sha256 = ?2
             WHERE workspace_id = ?3 AND id = ?4",
        )
        .bind(i64::try_from(size_bytes).unwrap_or(i64::MAX))
        .bind(&sha256)
        .bind(workspace_id.to_string())
        .bind(attachment_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if res.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("attachment {attachment_id}")));
        }
        self.get_attachment(workspace_id, attachment_id)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("attachment {attachment_id}")))
    }

    async fn find_ready_attachment_by_sha256(
        &self,
        workspace_id: EntityId,
        sha256: &str,
    ) -> Result<Option<Attachment>, DbError> {
        let row = sqlx::query(
            "SELECT id, workspace_id, channel_id, uploader_key, filename, mime_type, size_bytes, sha256, encrypted, status, created_at
             FROM attachments
             WHERE workspace_id = ?1 AND sha256 = ?2 AND status = 'ready'
             ORDER BY created_at DESC
             LIMIT 1",
        )
        .bind(workspace_id.to_string())
        .bind(sha256)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        row.as_ref().map(parse_attachment_row).transpose()
    }

    async fn search_attachments(
        &self,
        workspace_id: EntityId,
        query: &str,
        allowed_channels: Option<&[EntityId]>,
        limit: usize,
    ) -> Result<Vec<Attachment>, DbError> {
        let pattern = format!("%{}%", query.trim().to_lowercase());
        let rows = sqlx::query(
            "SELECT id, workspace_id, channel_id, uploader_key, filename, mime_type, size_bytes, sha256, encrypted, status, created_at
             FROM attachments
             WHERE workspace_id = ?1 AND status = 'ready' AND lower(filename) LIKE ?2
             ORDER BY created_at DESC
             LIMIT ?3",
        )
        .bind(workspace_id.to_string())
        .bind(&pattern)
        .bind(i64::try_from(limit.clamp(1, 200).saturating_mul(2)).unwrap_or(200))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut out = Vec::new();
        for row in &rows {
            let att = parse_attachment_row(row)?;
            if let (Some(allowed), Some(ch_id)) = (allowed_channels, att.channel_id)
                && !allowed.contains(&ch_id)
            {
                continue;
            }
            out.push(att);
            if out.len() >= limit.clamp(1, 200) {
                break;
            }
        }
        Ok(out)
    }

    async fn delete_attachment(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
    ) -> Result<Option<Attachment>, DbError> {
        let Some(existing) = self.get_attachment(workspace_id, attachment_id).await? else {
            return Ok(None);
        };
        if existing.status == AttachmentStatus::Deleted {
            return Ok(None);
        }
        sqlx::query(
            "UPDATE attachments SET status = 'deleted'
             WHERE workspace_id = ?1 AND id = ?2",
        )
        .bind(workspace_id.to_string())
        .bind(attachment_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let mut deleted = existing;
        deleted.status = AttachmentStatus::Deleted;
        Ok(Some(deleted))
    }

    async fn prune_stale_pending_attachments(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError> {
        let res =
            sqlx::query("DELETE FROM attachments WHERE status = 'pending' AND created_at < ?1")
                .bind(cutoff.to_rfc3339())
                .execute(&self.pool)
                .await
                .map_err(map_sqlx)?;
        Ok(res.rows_affected())
    }
}
