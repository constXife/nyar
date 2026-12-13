use nyar_core::{AttentionLevel, Channel, EntityId, LiveCard, Message, WorkspaceMemberInfo};
use serde::{Deserialize, Serialize};

use crate::CardActionCallback;

/// Frames sent from client to the Gateway WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ClientFrame {
    Hello {
        token: String,
    },
    Resume {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<EntityId>,
        last_seq: u64,
    },
    Ping,
}

/// Frames sent from the Gateway WebSocket to client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ServerFrame {
    Ready {
        session_id: String,
    },
    Event {
        workspace_id: EntityId,
        seq: u64,
        payload: GatewayEvent,
    },
    ResyncRequired {
        workspace_id: EntityId,
        reason: String,
    },
    /// Native token streaming for LLM bots without spamming message updates.
    StreamDelta {
        message_id: EntityId,
        delta: String,
        done: bool,
    },
    Pong,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GatewayEvent {
    MessageCreated {
        message: Message,
    },
    CardUpserted {
        card: LiveCard,
        attention: AttentionLevel,
    },
    CardActionExecuted {
        callback: CardActionCallback,
    },
    ReactionToggled {
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        actor_key: String,
        emoji: String,
        added: bool,
    },
    MessageUpdated {
        message: Message,
    },
    MessageDeleted {
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    },
    ChannelCreated {
        channel: Channel,
    },
    ChannelDeleted {
        workspace_id: EntityId,
        channel_id: EntityId,
    },
    MemberProfileUpdated {
        workspace_id: EntityId,
        member: WorkspaceMemberInfo,
    },
}
