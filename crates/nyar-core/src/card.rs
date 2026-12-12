use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::EntityId;

/// Overall status of a LiveCard process (deploy, ICM, agent run, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardStatus {
    Pending,
    Running,
    Degraded,
    Succeeded,
    Failed,
    Cancelled,
}

/// State of an individual phase inside a Stepper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseState {
    Pending,
    Active,
    Done,
    Warning,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardPhase {
    pub key: String,
    pub label: String,
    pub state: PhaseState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardMetric {
    pub label: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub require_confirm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_role: Option<String>,
}

/// Stateful, idempotently updated card representing an active process or incident.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveCard {
    pub id: EntityId,
    pub workspace_id: EntityId,
    /// Idempotent business key scoped per workspace, e.g. `deploy:payments:v1.42` or `icm:INC-402`.
    pub entity_key: String,
    pub channel_id: EntityId,
    pub title: String,
    pub status: CardStatus,
    /// Monotonic version incremented on every upsert (used for CAS on card actions).
    pub version: u64,
    #[serde(default)]
    pub phases: Vec<CardPhase>,
    #[serde(default)]
    pub metrics: Vec<CardMetric>,
    #[serde(default)]
    pub actions: Vec<CardAction>,
    #[serde(default)]
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
