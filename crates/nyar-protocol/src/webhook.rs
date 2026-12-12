use chrono::{DateTime, Utc};
use nyar_core::{ActorRef, CardAction, CardMetric, CardPhase, CardStatus, EntityId};
use serde::{Deserialize, Serialize};

/// Idempotent LiveCard upsert request (from CI/CD, bots, Alertmanager, Home Assistant, CLI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpsertCardRequest {
    pub entity_key: String,
    pub channel_id: EntityId,
    pub title: String,
    pub status: CardStatus,
    #[serde(default)]
    pub phases: Vec<CardPhase>,
    #[serde(default)]
    pub metrics: Vec<CardMetric>,
    #[serde(default)]
    pub actions: Vec<CardAction>,
    #[serde(default)]
    pub pinned: bool,
}

/// Online-only card action execution request with CAS `expected_version` protection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecuteCardActionRequest {
    pub action_id: String,
    /// Must match the current `LiveCard.version` to prevent double-clicks on stale state.
    pub expected_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
}

/// Signed callback payload emitted when an authorized actor clicks a `LiveCard` action button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardActionCallback {
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    pub entity_key: String,
    pub card_version: u64,
    pub action_id: String,
    pub execution_id: String,
    pub actor: ActorRef,
    pub executed_at: DateTime<Utc>,
}
