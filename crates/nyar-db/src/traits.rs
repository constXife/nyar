use async_trait::async_trait;
use nyar_core::{
    Channel, EntityId, LiveCard, Message, ReadCursor, SearchHit, Workspace, WorkspaceEventRecord,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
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

#[async_trait]
pub trait ChatStore: Send + Sync {
    async fn create_channel(&self, channel: Channel) -> Result<Channel, DbError>;
    async fn list_channels(&self, workspace_id: EntityId) -> Result<Vec<Channel>, DbError>;
    async fn get_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Option<Channel>, DbError>;

    /// Appends a message idempotently: if `client_nonce` already exists for
    /// `(workspace_id, channel_id, author_key)`, returns the existing message.
    async fn append_message(&self, message: Message) -> Result<Message, DbError>;

    async fn list_messages(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError>;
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
}

#[async_trait]
pub trait SearchStore: Send + Sync {
    async fn search_messages(
        &self,
        workspace_id: EntityId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, DbError>;
}
