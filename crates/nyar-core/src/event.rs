use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::EntityId;

/// Persisted event-log record for transactional outbox and Gateway `RESUME`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEventRecord {
    pub workspace_id: EntityId,
    pub seq: u64,
    pub event_type: String,
    pub payload_json: String,
    pub created_at: DateTime<Utc>,
}

/// Per-user read cursor synced across devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadCursor {
    pub user_id: EntityId,
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    pub last_read_seq: u64,
    pub updated_at: DateTime<Utc>,
}

/// Full-text search match returned by `SearchStore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub message_id: EntityId,
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    pub author_name: String,
    pub snippet: String,
    pub created_at: DateTime<Utc>,
}
