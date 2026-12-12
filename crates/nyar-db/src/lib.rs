use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use chrono::Utc;
use nyar_core::{Channel, ChannelKind, EntityId, LiveCard, Message};
use thiserror::Error;
use tokio::sync::RwLock;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("storage error: {0}")]
    Internal(String),
}

pub trait CardStore: Send + Sync {
    fn upsert_card(&self, card: LiveCard)
    -> impl Future<Output = Result<LiveCard, DbError>> + Send;

    fn get_card_by_key(
        &self,
        entity_key: &str,
    ) -> impl Future<Output = Result<Option<LiveCard>, DbError>> + Send;

    fn list_cards(&self) -> impl Future<Output = Result<Vec<LiveCard>, DbError>> + Send;
}

pub trait ChatStore: Send + Sync {
    fn create_channel(
        &self,
        channel: Channel,
    ) -> impl Future<Output = Result<Channel, DbError>> + Send;

    fn list_channels(&self) -> impl Future<Output = Result<Vec<Channel>, DbError>> + Send;

    fn get_channel(
        &self,
        channel_id: EntityId,
    ) -> impl Future<Output = Result<Option<Channel>, DbError>> + Send;

    fn append_message(
        &self,
        message: Message,
    ) -> impl Future<Output = Result<Message, DbError>> + Send;

    fn list_messages(
        &self,
        channel_id: EntityId,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<Message>, DbError>> + Send;
}

/// Lightweight in-memory store for Stage 1 prototyping and tests.
/// Will be joined by SQLite and Postgres backends.
#[derive(Debug, Clone)]
pub struct InMemoryStore {
    workspace_id: EntityId,
    cards: Arc<RwLock<HashMap<String, LiveCard>>>,
    channels: Arc<RwLock<Vec<Channel>>>,
    messages: Arc<RwLock<HashMap<EntityId, Vec<Message>>>>,
}

impl Default for InMemoryStore {
    fn default() -> Self {
        let workspace_id = EntityId::now();
        let general = Channel {
            id: EntityId::now(),
            workspace_id,
            name: "general".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: Utc::now(),
        };
        Self {
            workspace_id,
            cards: Arc::new(RwLock::new(HashMap::new())),
            channels: Arc::new(RwLock::new(vec![general])),
            messages: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

impl InMemoryStore {
    pub fn default_workspace_id(&self) -> EntityId {
        self.workspace_id
    }

    /// Pre-populated store for local UX preview (`NYAR_DEMO=1`).
    pub fn with_demo_data() -> Self {
        use nyar_core::{CardMetric, CardPhase, CardStatus, PhaseState};

        let workspace_id = EntityId::now();
        let now = Utc::now();

        let ch_general = Channel {
            id: EntityId::now(),
            workspace_id,
            name: "general".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: now,
        };
        let ch_alerts = Channel {
            id: EntityId::now(),
            workspace_id,
            name: "ops-alerts".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: now,
        };
        let ch_payments = Channel {
            id: EntityId::now(),
            workspace_id,
            name: "payments-dev".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: now,
        };
        let ch_rfc = Channel {
            id: EntityId::now(),
            workspace_id,
            name: "rfc-architecture".into(),
            kind: ChannelKind::Forum,
            encrypted: false,
            created_at: now,
        };

        let mut messages: HashMap<EntityId, Vec<Message>> = HashMap::new();
        messages.insert(
            ch_general.id,
            vec![
                Message {
                    id: EntityId::now(),
                    channel_id: ch_general.id,
                    thread_id: None,
                    author: "alice".into(),
                    body: "Starting payments v1.42 canary rollout now.".into(),
                    created_at: now,
                },
                Message {
                    id: EntityId::now(),
                    channel_id: ch_general.id,
                    thread_id: None,
                    author: "bob".into(),
                    body: "Watching Grafana latency & error rate.".into(),
                    created_at: now,
                },
            ],
        );
        messages.insert(
            ch_alerts.id,
            vec![Message {
                id: EntityId::now(),
                channel_id: ch_alerts.id,
                thread_id: None,
                author: "ops-agent".into(),
                body: "Suppressed 14 flapping CPU alerts (silent). Escalated INC-402 to #general."
                    .into(),
                created_at: now,
            }],
        );
        messages.insert(
            ch_payments.id,
            vec![Message {
                id: EntityId::now(),
                channel_id: ch_payments.id,
                thread_id: None,
                author: "alice".into(),
                body: "Checkout worker timeout PR #812 is ready for review.".into(),
                created_at: now,
            }],
        );
        messages.insert(
            ch_rfc.id,
            vec![Message {
                id: EntityId::now(),
                channel_id: ch_rfc.id,
                thread_id: None,
                author: "charlie".into(),
                body: "RFC-004: Hybrid E2EE with OpenMLS for DMs & private channels.".into(),
                created_at: now,
            }],
        );

        let mut cards = HashMap::new();
        cards.insert(
            "icm:INC-402".to_string(),
            LiveCard {
                id: EntityId::now(),
                entity_key: "icm:INC-402".into(),
                channel_id: ch_general.id,
                title: "Checkout 5xx spike (eu-west)".into(),
                status: CardStatus::Failed,
                phases: vec![
                    CardPhase {
                        key: "detected".into(),
                        label: "Detected".into(),
                        state: PhaseState::Done,
                        detail: None,
                    },
                    CardPhase {
                        key: "investigating".into(),
                        label: "Investigating".into(),
                        state: PhaseState::Failed,
                        detail: Some("5xx 4.2%".into()),
                    },
                    CardPhase {
                        key: "resolved".into(),
                        label: "Resolved".into(),
                        state: PhaseState::Pending,
                        detail: None,
                    },
                ],
                metrics: vec![
                    CardMetric {
                        label: "5xx".into(),
                        value: "4.2".into(),
                        unit: Some("%".into()),
                    },
                    CardMetric {
                        label: "p99".into(),
                        value: "840".into(),
                        unit: Some("ms".into()),
                    },
                ],
                actions: vec![],
                pinned: true,
                created_at: now,
                updated_at: now,
            },
        );
        cards.insert(
            "deploy:payments:v1.42".to_string(),
            LiveCard {
                id: EntityId::now(),
                entity_key: "deploy:payments:v1.42".into(),
                channel_id: ch_general.id,
                title: "Payments v1.42 Canary".into(),
                status: CardStatus::Running,
                phases: vec![
                    CardPhase {
                        key: "build".into(),
                        label: "Build".into(),
                        state: PhaseState::Done,
                        detail: None,
                    },
                    CardPhase {
                        key: "canary-50".into(),
                        label: "Canary 50%".into(),
                        state: PhaseState::Active,
                        detail: Some("err 0.01%".into()),
                    },
                    CardPhase {
                        key: "prod-100".into(),
                        label: "Prod 100%".into(),
                        state: PhaseState::Pending,
                        detail: None,
                    },
                ],
                metrics: vec![
                    CardMetric {
                        label: "p99".into(),
                        value: "118".into(),
                        unit: Some("ms".into()),
                    },
                    CardMetric {
                        label: "err".into(),
                        value: "0.01".into(),
                        unit: Some("%".into()),
                    },
                ],
                actions: vec![],
                pinned: true,
                created_at: now,
                updated_at: now,
            },
        );

        Self {
            workspace_id,
            cards: Arc::new(RwLock::new(cards)),
            channels: Arc::new(RwLock::new(vec![
                ch_general,
                ch_alerts,
                ch_payments,
                ch_rfc,
            ])),
            messages: Arc::new(RwLock::new(messages)),
        }
    }
}

impl CardStore for InMemoryStore {
    async fn upsert_card(&self, card: LiveCard) -> Result<LiveCard, DbError> {
        let mut guard = self.cards.write().await;
        let stored = match guard.get(&card.entity_key) {
            Some(existing) => LiveCard {
                id: existing.id,
                created_at: existing.created_at,
                ..card
            },
            None => card,
        };
        guard.insert(stored.entity_key.clone(), stored.clone());
        Ok(stored)
    }

    async fn get_card_by_key(&self, entity_key: &str) -> Result<Option<LiveCard>, DbError> {
        let guard = self.cards.read().await;
        Ok(guard.get(entity_key).cloned())
    }

    async fn list_cards(&self) -> Result<Vec<LiveCard>, DbError> {
        let guard = self.cards.read().await;
        let mut cards: Vec<_> = guard.values().cloned().collect();
        cards.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
        Ok(cards)
    }
}

impl ChatStore for InMemoryStore {
    async fn create_channel(&self, channel: Channel) -> Result<Channel, DbError> {
        let mut guard = self.channels.write().await;
        guard.push(channel.clone());
        Ok(channel)
    }

    async fn list_channels(&self) -> Result<Vec<Channel>, DbError> {
        let guard = self.channels.read().await;
        Ok(guard.clone())
    }

    async fn get_channel(&self, channel_id: EntityId) -> Result<Option<Channel>, DbError> {
        let guard = self.channels.read().await;
        Ok(guard.iter().find(|c| c.id == channel_id).cloned())
    }

    async fn append_message(&self, message: Message) -> Result<Message, DbError> {
        let exists = self
            .channels
            .read()
            .await
            .iter()
            .any(|c| c.id == message.channel_id);
        if !exists {
            return Err(DbError::NotFound(format!("channel {}", message.channel_id)));
        }

        let mut guard = self.messages.write().await;
        guard
            .entry(message.channel_id)
            .or_default()
            .push(message.clone());
        Ok(message)
    }

    async fn list_messages(
        &self,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError> {
        let guard = self.messages.read().await;
        let msgs = guard.get(&channel_id).cloned().unwrap_or_default();
        let start = msgs.len().saturating_sub(limit);
        Ok(msgs[start..].to_vec())
    }
}
