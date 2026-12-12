use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{ActorRef, EntityId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Text,
    Forum,
    Voice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: EntityId,
    pub slug: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub id: EntityId,
    pub workspace_id: EntityId,
    pub name: String,
    pub kind: ChannelKind,
    pub encrypted: bool,
    pub created_at: DateTime<Utc>,
}

/// Unified thread parent covering message replies, LiveCard war-rooms, and forum posts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ThreadParent {
    Message {
        message_id: EntityId,
    },
    LiveCard {
        card_id: EntityId,
    },
    ForumPost {
        title: String,
        #[serde(default)]
        tags: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: EntityId,
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    pub parent: ThreadParent,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
}

/// Typed message payload supporting both plaintext (ops channels) and future MLS E2EE channels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageContent {
    Plaintext { body: String },
    Encrypted { epoch: u64, ciphertext: Vec<u8> },
}

impl MessageContent {
    pub fn plaintext(body: impl Into<String>) -> Self {
        Self::Plaintext { body: body.into() }
    }

    pub fn as_plaintext(&self) -> Option<&str> {
        match self {
            Self::Plaintext { body } => Some(body),
            Self::Encrypted { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: EntityId,
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<EntityId>,
    pub author: ActorRef,
    pub content: MessageContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_nonce: Option<String>,
    pub created_at: DateTime<Utc>,
}
