use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::EntityId;

/// Delivery priority decided by the alert/LLM triage pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionLevel {
    /// Stored for audit/history, no notification.
    Silent,
    /// Batched into periodic digest.
    Digest,
    /// Standard notification respecting DND/mute.
    Normal,
    /// Critical push bypassing DND.
    WakeUp,
}

/// Structured incoming event from Grafana, Alertmanager, Sentry, CI/CD, etc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertEvent {
    pub id: EntityId,
    pub source: String,
    pub entity_key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub received_at: DateTime<Utc>,
}
