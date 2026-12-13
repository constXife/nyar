use async_trait::async_trait;
use chrono::{DateTime, Utc};
use nyar_core::{
    Attachment, Channel, ChannelOverride, EntityId, LiveCard, Message, MessageContent, ReadCursor,
    Role, SearchPage, SearchRequest, User, Workspace, WorkspaceEventRecord,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid query: {0}")]
    InvalidQuery(String),
    #[error("storage error: {0}")]
    Internal(String),
}

#[async_trait]
pub trait WorkspaceStore: Send + Sync {
    async fn create_workspace(&self, workspace: Workspace) -> Result<Workspace, DbError>;
    async fn list_workspaces(&self) -> Result<Vec<Workspace>, DbError>;
    async fn get_workspace(&self, workspace_id: EntityId) -> Result<Option<Workspace>, DbError>;
    async fn get_workspace_by_slug(&self, slug: &str) -> Result<Option<Workspace>, DbError>;
}

/// Raw persisted reaction row (`(message_id, actor_key, emoji)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionRecord {
    pub message_id: EntityId,
    pub actor_key: String,
    pub emoji: String,
}

#[async_trait]
pub trait ChatStore: Send + Sync {
    async fn create_channel(&self, channel: Channel) -> Result<Channel, DbError>;
    async fn list_channels(&self, workspace_id: EntityId) -> Result<Vec<Channel>, DbError>;
    async fn get_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Option<Channel>, DbError>;

    async fn delete_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<bool, DbError>;

    /// Appends a message idempotently: if `client_nonce` already exists for
    /// `(workspace_id, channel_id, author_key)`, returns the existing message.
    async fn append_message(&self, message: Message) -> Result<Message, DbError>;

    async fn get_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    ) -> Result<Option<Message>, DbError>;

    async fn update_message_content(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        content: MessageContent,
    ) -> Result<Option<Message>, DbError>;

    async fn delete_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    ) -> Result<bool, DbError>;

    async fn list_messages(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError>;

    /// Loads a context window of messages centered around `anchor_message_id` (ordered oldest-to-newest).
    async fn list_messages_around(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        anchor_message_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError>;

    /// Toggles a single emoji reaction for `(message_id, actor_key)`.
    /// Returns `true` if added, `false` if removed.
    async fn toggle_reaction(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        actor_key: &str,
        emoji: &str,
    ) -> Result<bool, DbError>;

    async fn list_channel_reactions(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Vec<ReactionRecord>, DbError>;
}

#[async_trait]
pub trait CardStore: Send + Sync {
    /// Upserts a LiveCard idempotently by `(workspace_id, entity_key)`, incrementing `version`.
    async fn upsert_card(&self, card: LiveCard) -> Result<LiveCard, DbError>;

    async fn get_card_by_key(
        &self,
        workspace_id: EntityId,
        entity_key: &str,
    ) -> Result<Option<LiveCard>, DbError>;

    async fn list_cards(&self, workspace_id: EntityId) -> Result<Vec<LiveCard>, DbError>;
}

#[async_trait]
pub trait EventLogStore: Send + Sync {
    async fn append_workspace_event(
        &self,
        workspace_id: EntityId,
        event_type: &str,
        payload_json: String,
    ) -> Result<WorkspaceEventRecord, DbError>;

    async fn replay_workspace_events(
        &self,
        workspace_id: EntityId,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<WorkspaceEventRecord>, DbError>;

    async fn latest_workspace_seq(&self, workspace_id: EntityId) -> Result<u64, DbError>;

    async fn upsert_read_cursor(&self, cursor: ReadCursor) -> Result<ReadCursor, DbError>;

    async fn list_read_cursors(
        &self,
        user_id: EntityId,
        workspace_id: EntityId,
    ) -> Result<Vec<ReadCursor>, DbError>;

    /// Removes `workspace_events` older than `cutoff` (retention GC).
    async fn prune_workspace_events_before(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError>;
}

#[async_trait]
pub trait SearchStore: Send + Sync {
    async fn search(
        &self,
        workspace_id: EntityId,
        request: &SearchRequest,
    ) -> Result<SearchPage, DbError>;
}

/// Persisted user session (stores only `token_hash`, never the raw bearer token).
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub id: EntityId,
    pub user_id: EntityId,
    pub token_hash: String,
    pub device_name: Option<String>,
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
    pub location: Option<String>,
    pub last_seen_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Persisted App/workload API token (stores only `token_hash`, never the raw bearer token).
#[derive(Debug, Clone)]
pub struct AppTokenRecord {
    pub id: EntityId,
    pub workspace_id: EntityId,
    pub app_id: EntityId,
    pub installation_id: EntityId,
    pub name: String,
    pub token_hash: String,
    pub scopes: u64,
    pub allowed_channels: Option<Vec<EntityId>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait AuthStore: Send + Sync {
    async fn create_local_user(&self, user: User, password_hash: String) -> Result<User, DbError>;

    async fn find_or_create_external_user(
        &self,
        provider_type: &str,
        provider_id: &str,
        external_subject: &str,
        preferred_handle: &str,
        display_name: &str,
    ) -> Result<User, DbError>;

    async fn get_local_user_by_handle(
        &self,
        handle: &str,
    ) -> Result<Option<(User, String)>, DbError>;

    async fn get_user_by_id(&self, user_id: EntityId) -> Result<Option<User>, DbError>;

    async fn get_user_by_handle(&self, handle: &str) -> Result<Option<User>, DbError>;

    async fn count_users(&self) -> Result<u64, DbError>;

    async fn create_session(&self, session: SessionRecord) -> Result<(), DbError>;

    async fn get_session_by_hash(&self, token_hash: &str)
    -> Result<Option<SessionRecord>, DbError>;

    async fn revoke_session_by_hash(&self, token_hash: &str) -> Result<(), DbError>;

    async fn list_user_sessions(&self, user_id: EntityId) -> Result<Vec<SessionRecord>, DbError>;

    async fn revoke_session_by_id(
        &self,
        user_id: EntityId,
        session_id: EntityId,
    ) -> Result<bool, DbError>;

    async fn revoke_other_sessions(
        &self,
        user_id: EntityId,
        keep_token_hash: &str,
    ) -> Result<u64, DbError>;

    async fn touch_session_last_seen(
        &self,
        token_hash: &str,
        seen_at: DateTime<Utc>,
    ) -> Result<(), DbError>;

    async fn create_app_token(&self, token: AppTokenRecord) -> Result<(), DbError>;

    async fn get_app_token_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<AppTokenRecord>, DbError>;

    async fn revoke_app_token(
        &self,
        workspace_id: EntityId,
        token_id: EntityId,
    ) -> Result<(), DbError>;

    /// Removes expired or revoked sessions older than `cutoff` (retention GC).
    async fn prune_expired_sessions(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError>;
}

pub use nyar_core::WorkspaceMemberInfo;

/// Metadata store for logical file attachments (`attachments` table).
/// Separates searchable per-upload metadata (filename, channel permissions, lifecycle status)
/// from content-addressed physical bytes in `BlobStorage`.
#[async_trait]
pub trait AttachmentStore: Send + Sync {
    async fn create_attachment(&self, attachment: Attachment) -> Result<Attachment, DbError>;

    async fn get_attachment(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
    ) -> Result<Option<Attachment>, DbError>;

    async fn mark_attachment_ready(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
        size_bytes: u64,
        sha256: String,
    ) -> Result<Attachment, DbError>;

    async fn find_ready_attachment_by_sha256(
        &self,
        workspace_id: EntityId,
        sha256: &str,
    ) -> Result<Option<Attachment>, DbError>;

    async fn search_attachments(
        &self,
        workspace_id: EntityId,
        query: &str,
        allowed_channels: Option<&[EntityId]>,
        limit: usize,
    ) -> Result<Vec<Attachment>, DbError>;

    /// Marks an attachment as deleted and returns the previous record if it existed.
    async fn delete_attachment(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
    ) -> Result<Option<Attachment>, DbError>;

    /// Removes stale `pending` attachment records older than `cutoff`.
    async fn prune_stale_pending_attachments(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError>;
}

/// Shareable invite code for joining a workspace.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceInvite {
    pub code: String,
    pub workspace_id: EntityId,
    pub created_by: String,
    pub max_uses: Option<u32>,
    pub uses: u32,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait RbacStore: Send + Sync {
    async fn upsert_role(&self, role: Role) -> Result<Role, DbError>;

    async fn list_roles(&self, workspace_id: EntityId) -> Result<Vec<Role>, DbError>;

    async fn ensure_member(&self, workspace_id: EntityId, user_id: EntityId)
    -> Result<(), DbError>;

    async fn count_members(&self, workspace_id: EntityId) -> Result<u64, DbError>;

    async fn assign_role(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        role_id: EntityId,
    ) -> Result<(), DbError>;

    async fn revoke_role(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        role_id: EntityId,
    ) -> Result<(), DbError>;

    async fn list_member_role_ids(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<Vec<EntityId>, DbError>;

    async fn upsert_channel_override(&self, ov: ChannelOverride) -> Result<(), DbError>;

    async fn list_channel_overrides(
        &self,
        channel_id: EntityId,
    ) -> Result<Vec<ChannelOverride>, DbError>;

    /// Ensures default `owner` (`Permissions::ADMIN`) and `member` (`Permissions::DEFAULT_MEMBER`)
    /// roles exist for a workspace, returning `(owner_role, member_role)`.
    async fn ensure_default_roles(&self, workspace_id: EntityId) -> Result<(Role, Role), DbError>;

    async fn list_workspace_members(
        &self,
        workspace_id: EntityId,
    ) -> Result<Vec<WorkspaceMemberInfo>, DbError>;

    /// Updates per-workspace profile overrides for a member.
    /// Outer `Option`: `None` keeps current value; `Some(None)` clears override; `Some(Some(v))` sets override.
    async fn update_member_profile(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        display_name: Option<Option<String>>,
        nickname: Option<Option<String>>,
        avatar_blob_sha256: Option<Option<String>>,
    ) -> Result<WorkspaceMemberInfo, DbError>;

    /// Removes a user's membership and role assignments from a workspace.
    async fn remove_member(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<bool, DbError>;

    async fn create_workspace_invite(
        &self,
        invite: WorkspaceInvite,
    ) -> Result<WorkspaceInvite, DbError>;

    /// Validates and atomically increments usage count of an invite code.
    async fn consume_workspace_invite(
        &self,
        code: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkspaceInvite>, DbError>;
}
