use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use nyar_core::{AttentionLevel, CardStatus, EntityId, LiveCard};
use nyar_db::{CardStore, DbError};
use nyar_protocol::UpsertCardRequest;
use serde::{Deserialize, Serialize};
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

/// Fast, deterministic pre-triage rule evaluated in-process before invoking any LLM hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageRule {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<CardStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_contains: Option<String>,
    pub attention: AttentionLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl TriageRule {
    pub fn matches(&self, card: &LiveCard) -> bool {
        if let Some(ref prefix) = self.key_prefix
            && !card.entity_key.starts_with(prefix)
        {
            return false;
        }
        if let Some(status) = self.status
            && card.status != status
        {
            return false;
        }
        if let Some(ref needle) = self.title_contains
            && !card.title.to_lowercase().contains(&needle.to_lowercase())
        {
            return false;
        }
        true
    }
}

/// Deterministic rule chain that short-circuits before calling `next` (e.g. LLM triage).
#[derive(Clone)]
pub struct RuleTriageHook {
    rules: Vec<TriageRule>,
    next: Arc<dyn TriageHook>,
}

impl RuleTriageHook {
    pub fn new(rules: Vec<TriageRule>, next: Arc<dyn TriageHook>) -> Self {
        Self { rules, next }
    }
}

#[async_trait]
impl TriageHook for RuleTriageHook {
    async fn evaluate(&self, card: &LiveCard) -> Result<TriageDecision, PipelineError> {
        for rule in &self.rules {
            if rule.matches(card) {
                return Ok(TriageDecision {
                    attention: rule.attention,
                    reason: rule
                        .reason
                        .clone()
                        .or_else(|| Some(format!("rule:{}", rule.name))),
                });
            }
        }
        self.next.evaluate(card).await
    }
}

/// Resilience wrapper ensuring an external/LLM triage hook never blocks or drops critical alerts.
#[derive(Clone)]
pub struct TimeoutFallbackTriageHook {
    inner: Arc<dyn TriageHook>,
    fallback: Arc<dyn TriageHook>,
    timeout: Duration,
}

impl TimeoutFallbackTriageHook {
    pub fn new(
        inner: Arc<dyn TriageHook>,
        fallback: Arc<dyn TriageHook>,
        timeout: Duration,
    ) -> Self {
        Self {
            inner,
            fallback,
            timeout,
        }
    }
}

#[async_trait]
impl TriageHook for TimeoutFallbackTriageHook {
    async fn evaluate(&self, card: &LiveCard) -> Result<TriageDecision, PipelineError> {
        match tokio::time::timeout(self.timeout, self.inner.evaluate(card)).await {
            Ok(Ok(decision)) => Ok(decision),
            Ok(Err(_)) | Err(_) => self.fallback.evaluate(card).await,
        }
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
    use std::time::Duration;

    use nyar_core::{AttentionLevel, CardStatus, EntityId};
    use nyar_db::InMemoryStore;
    use nyar_protocol::UpsertCardRequest;

    use super::*;

    struct HangingTriageHook;

    #[async_trait]
    impl TriageHook for HangingTriageHook {
        async fn evaluate(&self, _card: &LiveCard) -> Result<TriageDecision, PipelineError> {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(TriageDecision {
                attention: AttentionLevel::Silent,
                reason: None,
            })
        }
    }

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

    #[tokio::test]
    async fn pre_triage_rules_short_circuit_and_timeout_falls_back() {
        let store = Arc::new(InMemoryStore::default());
        let ws_id = store.default_workspace_id();
        let ch_id = EntityId::now();

        let resilient = Arc::new(TimeoutFallbackTriageHook::new(
            Arc::new(HangingTriageHook),
            Arc::new(DefaultTriageHook),
            Duration::from_millis(25),
        ));
        let hook = Arc::new(RuleTriageHook::new(
            vec![TriageRule {
                name: "mute-staging".into(),
                key_prefix: Some("staging:".into()),
                status: None,
                title_contains: None,
                attention: AttentionLevel::Silent,
                reason: Some("staging alerts never wake".into()),
            }],
            resilient,
        ));

        let pipeline = Pipeline::with_triage(store, hook);

        // Rule short-circuits immediately (would otherwise time out or wake up).
        let (_, d_staging) = pipeline
            .upsert_card(
                ws_id,
                UpsertCardRequest {
                    entity_key: "staging:worker:oom".into(),
                    channel_id: ch_id,
                    title: "Staging worker OOM".into(),
                    status: CardStatus::Failed,
                    phases: vec![],
                    metrics: vec![],
                    actions: vec![],
                    pinned: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(d_staging.attention, AttentionLevel::Silent);
        assert_eq!(
            d_staging.reason.as_deref(),
            Some("staging alerts never wake")
        );

        // Production failure misses rule -> hits hanging LLM -> times out in 25ms -> falls back to WakeUp.
        let (_, d_prod) = pipeline
            .upsert_card(
                ws_id,
                UpsertCardRequest {
                    entity_key: "home:kitchen:leak".into(),
                    channel_id: ch_id,
                    title: "Kitchen water leak detected".into(),
                    status: CardStatus::Failed,
                    phases: vec![],
                    metrics: vec![],
                    actions: vec![],
                    pinned: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(d_prod.attention, AttentionLevel::WakeUp);
    }
}
