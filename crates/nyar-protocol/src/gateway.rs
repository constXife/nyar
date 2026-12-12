use nyar_core::{AttentionLevel, EntityId, LiveCard, Message};
use serde::{Deserialize, Serialize};

/// Frames sent from client to the Gateway WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ClientFrame {
    Hello { token: String },
    Resume { session_id: String, last_seq: u64 },
    Ping,
}

/// Frames sent from the Gateway WebSocket to client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ServerFrame {
    Ready {
        session_id: String,
    },
    Event {
        seq: u64,
        payload: GatewayEvent,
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
}
