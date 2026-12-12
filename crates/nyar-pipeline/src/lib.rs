use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use nyar_core::{AttentionLevel, CardStatus, EntityId, LiveCard};
use nyar_db::{CardStore, DbError};
use nyar_protocol::UpsertCardRequest;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PipelineError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("triage error: {0}")]
    Triage(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriageDecision {
    pub attention: AttentionLevel,
    pub reason: Option<String>,
}

/// Object-safe extension point for rule-based or LLM-powered alert/card triage.
#[async_trait]
pub trait TriageHook: Send + Sync {
    async fn evaluate(&self, card: &LiveCard) -> Result<TriageDecision, PipelineError>;
}

/// Default deterministic triage hook (used when no LLM provider is configured).
#[derive(Debug, Default, Clone)]
pub struct DefaultTriageHook;

#[async_trait]
impl TriageHook for DefaultTriageHook {
    async fn evaluate(&self, card: &LiveCard) -> Result<TriageDecision, PipelineError> {
        let attention = match card.status {
            CardStatus::Failed => AttentionLevel::WakeUp,
            CardStatus::Degraded => AttentionLevel::Normal,
            CardStatus::Pending | CardStatus::Running => AttentionLevel::Silent,
            CardStatus::Succeeded | CardStatus::Cancelled => AttentionLevel::Digest,
        };
        Ok(TriageDecision {
            attention,
            reason: None,
        })
    }
}

/// Core event & LiveCard ingestion pipeline.
#[derive(Clone)]
pub struct Pipeline {
    cards: Arc<dyn CardStore>,
    triage: Arc<dyn TriageHook>,
}

impl Pipeline {
    pub fn new(cards: Arc<dyn CardStore>) -> Self {
        Self {
            cards,
            triage: Arc::new(DefaultTriageHook),
        }
    }

    pub fn with_triage(cards: Arc<dyn CardStore>, triage: Arc<dyn TriageHook>) -> Self {
        Self { cards, triage }
    }

    pub fn cards(&self) -> &Arc<dyn CardStore> {
        &self.cards
    }

    pub async fn upsert_card(
        &self,
        workspace_id: EntityId,
        req: UpsertCardRequest,
    ) -> Result<(LiveCard, TriageDecision), PipelineError> {
        let now = Utc::now();
        let candidate = LiveCard {
            id: EntityId::now(),
            workspace_id,
            entity_key: req.entity_key,
            channel_id: req.channel_id,
            title: req.title,
            status: req.status,
            version: 1,
            phases: req.phases,
            metrics: req.metrics,
            actions: req.actions,
            pinned: req.pinned,
            created_at: now,
            updated_at: now,
        };

        let saved = self.cards.upsert_card(candidate).await?;
        let decision = self.triage.evaluate(&saved).await?;
        Ok((saved, decision))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nyar_core::{AttentionLevel, CardStatus, EntityId};
    use nyar_db::InMemoryStore;
    use nyar_protocol::UpsertCardRequest;

    use super::*;

    #[tokio::test]
    async fn upsert_card_is_idempotent_by_entity_key() {
        let store = Arc::new(InMemoryStore::default());
        let workspace_id = store.default_workspace_id();
        let pipeline = Pipeline::new(store);
        let channel_id = EntityId::now();

        let (first, d1) = pipeline
            .upsert_card(
                workspace_id,
                UpsertCardRequest {
                    entity_key: "deploy:api:v1".into(),
                    channel_id,
                    title: "API v1".into(),
                    status: CardStatus::Running,
                    phases: vec![],
                    metrics: vec![],
                    actions: vec![],
                    pinned: false,
                },
            )
            .await
            .expect("first upsert");

        let (second, d2) = pipeline
            .upsert_card(
                workspace_id,
                UpsertCardRequest {
                    entity_key: "deploy:api:v1".into(),
                    channel_id,
                    title: "API v1".into(),
                    status: CardStatus::Failed,
                    phases: vec![],
                    metrics: vec![],
                    actions: vec![],
                    pinned: true,
                },
            )
            .await
            .expect("second upsert");

        assert_eq!(first.id, second.id);
        assert_eq!(first.version, 1);
        assert_eq!(second.version, 2);
        assert_eq!(d1.attention, AttentionLevel::Silent);
        assert_eq!(d2.attention, AttentionLevel::WakeUp);
    }
}
