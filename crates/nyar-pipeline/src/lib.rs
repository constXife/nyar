use std::future::Future;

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

/// Extension point for rule-based or LLM-powered alert/card triage.
pub trait TriageHook: Send + Sync {
    fn evaluate(
        &self,
        card: &LiveCard,
    ) -> impl Future<Output = Result<TriageDecision, PipelineError>> + Send;
}

/// Default deterministic triage hook (used when no LLM provider is configured).
#[derive(Debug, Default, Clone)]
pub struct DefaultTriageHook;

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
#[derive(Debug, Clone)]
pub struct Pipeline<S, T = DefaultTriageHook> {
    store: S,
    triage: T,
}

impl<S: CardStore> Pipeline<S, DefaultTriageHook> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            triage: DefaultTriageHook,
        }
    }
}

impl<S: CardStore, T: TriageHook> Pipeline<S, T> {
    pub fn with_triage(store: S, triage: T) -> Self {
        Self { store, triage }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub async fn upsert_card(
        &self,
        req: UpsertCardRequest,
    ) -> Result<(LiveCard, TriageDecision), PipelineError> {
        let now = Utc::now();
        let candidate = LiveCard {
            id: EntityId::now(),
            entity_key: req.entity_key,
            channel_id: req.channel_id,
            title: req.title,
            status: req.status,
            phases: req.phases,
            metrics: req.metrics,
            actions: req.actions,
            pinned: req.pinned,
            created_at: now,
            updated_at: now,
        };

        let saved = self.store.upsert_card(candidate).await?;
        let decision = self.triage.evaluate(&saved).await?;
        Ok((saved, decision))
    }
}

#[cfg(test)]
mod tests {
    use nyar_core::{AttentionLevel, CardStatus, EntityId};
    use nyar_db::InMemoryStore;
    use nyar_protocol::UpsertCardRequest;

    use super::*;

    #[tokio::test]
    async fn upsert_card_is_idempotent_by_entity_key() {
        let pipeline = Pipeline::new(InMemoryStore::default());
        let channel_id = EntityId::now();

        let (first, d1) = pipeline
            .upsert_card(UpsertCardRequest {
                entity_key: "deploy:api:v1".into(),
                channel_id,
                title: "API v1".into(),
                status: CardStatus::Running,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: true,
            })
            .await
            .unwrap();
        assert_eq!(d1.attention, AttentionLevel::Silent);

        let (second, d2) = pipeline
            .upsert_card(UpsertCardRequest {
                entity_key: "deploy:api:v1".into(),
                channel_id,
                title: "API v1".into(),
                status: CardStatus::Failed,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: true,
            })
            .await
            .unwrap();

        assert_eq!(first.id, second.id);
        assert_eq!(d2.attention, AttentionLevel::WakeUp);
    }
}
