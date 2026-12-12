use nyar_core::{CardAction, CardMetric, CardPhase, CardStatus, EntityId};
use serde::{Deserialize, Serialize};

/// Idempotent LiveCard upsert request (from CI/CD, bots, Alertmanager, CLI).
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
