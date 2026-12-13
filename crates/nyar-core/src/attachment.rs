use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::EntityId;

/// Lifecycle status of a logical file attachment backed by content-addressed blob storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentStatus {
    Pending,
    Ready,
    Deleted,
}

impl AttachmentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Deleted => "deleted",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "ready" => Self::Ready,
            "deleted" => Self::Deleted,
            _ => Self::Pending,
        }
    }
}

/// Logical file metadata stored in the database (`attachments` table) pointing to a
/// content-addressed blob (`sha256`) in `BlobStorage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: EntityId,
    pub workspace_id: EntityId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<EntityId>,
    pub uploader_key: String,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub encrypted: bool,
    pub status: AttachmentStatus,
    pub created_at: DateTime<Utc>,
}
