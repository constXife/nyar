use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use nyar_core::{
    ActorRef, Attachment, AttachmentStatus, CardMetric, CardPhase, CardStatus, Channel,
    ChannelKind, ChannelOverride, EntityId, LiveCard, Message, MessageContent, Permissions,
    PhaseState, ReadCursor, Role, SearchHit, SearchHitKind, SearchPage, SearchRequest, SearchSort,
    User, Workspace, WorkspaceEventRecord, card_matches_query, infer_card_app,
    message_matches_query,
};
use tokio::sync::RwLock;

use crate::traits::{
    AppTokenRecord, AttachmentStore, AuthStore, CardStore, ChatStore, DbError, EventLogStore,
    RbacStore, ReactionRecord, SearchStore, SessionRecord, WorkspaceInvite, WorkspaceMemberInfo,
    WorkspaceStore,
};

type MessageMap = HashMap<(EntityId, EntityId), Vec<Message>>;
type CursorMap = HashMap<(EntityId, EntityId, EntityId), ReadCursor>;
type IdentityMap = HashMap<(String, String, String), EntityId>;
type MemberRoleMap = HashMap<(EntityId, EntityId), HashSet<EntityId>>;
type OverrideMap = HashMap<(EntityId, EntityId), ChannelOverride>;
type ReactionMap = HashMap<(EntityId, EntityId), Vec<ReactionRecord>>;

#[derive(Debug, Clone, Default)]
struct MemberProfileOverride {
    display_name: Option<String>,
    nickname: Option<String>,
    avatar_blob_sha256: Option<String>,
}

type MemberMap = HashMap<(EntityId, EntityId), MemberProfileOverride>;

/// Lightweight in-memory store for unit tests and local UX demo (`NYAR_DEMO=1`).
#[derive(Debug, Clone)]
pub struct InMemoryStore {
    default_workspace_id: EntityId,
    workspaces: Arc<RwLock<Vec<Workspace>>>,
    cards: Arc<RwLock<HashMap<(EntityId, String), LiveCard>>>,
    channels: Arc<RwLock<Vec<Channel>>>,
    messages: Arc<RwLock<MessageMap>>,
    events: Arc<RwLock<HashMap<EntityId, Vec<WorkspaceEventRecord>>>>,
    cursors: Arc<RwLock<CursorMap>>,
    users: Arc<RwLock<HashMap<EntityId, (User, String)>>>,
    identities: Arc<RwLock<IdentityMap>>,
    sessions: Arc<RwLock<HashMap<String, SessionRecord>>>,
    app_tokens: Arc<RwLock<HashMap<String, AppTokenRecord>>>,
    roles: Arc<RwLock<HashMap<(EntityId, String), Role>>>,
    members: Arc<RwLock<MemberMap>>,
    member_roles: Arc<RwLock<MemberRoleMap>>,
    channel_overrides: Arc<RwLock<OverrideMap>>,
    reactions: Arc<RwLock<ReactionMap>>,
    attachments: Arc<RwLock<HashMap<(EntityId, EntityId), Attachment>>>,
    invites: Arc<RwLock<HashMap<String, WorkspaceInvite>>>,
}

impl Default for InMemoryStore {
    fn default() -> Self {
        let now = Utc::now();
        let workspace_id = EntityId::now();
        let ws = Workspace {
            id: workspace_id,
            slug: "default".into(),
            name: "Default Workspace".into(),
            created_at: now,
        };
        let general = Channel {
            id: EntityId::now(),
            workspace_id,
            name: "general".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: now,
        };
        Self {
            default_workspace_id: workspace_id,
            workspaces: Arc::new(RwLock::new(vec![ws])),
            cards: Arc::new(RwLock::new(HashMap::new())),
            channels: Arc::new(RwLock::new(vec![general])),
            messages: Arc::new(RwLock::new(HashMap::new())),
            events: Arc::new(RwLock::new(HashMap::new())),
            cursors: Arc::new(RwLock::new(HashMap::new())),
            users: Arc::new(RwLock::new(HashMap::new())),
            identities: Arc::new(RwLock::new(HashMap::new())),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            app_tokens: Arc::new(RwLock::new(HashMap::new())),
            roles: Arc::new(RwLock::new(HashMap::new())),
            members: Arc::new(RwLock::new(HashMap::new())),
            member_roles: Arc::new(RwLock::new(HashMap::new())),
            channel_overrides: Arc::new(RwLock::new(HashMap::new())),
            reactions: Arc::new(RwLock::new(HashMap::new())),
            attachments: Arc::new(RwLock::new(HashMap::new())),
            invites: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

impl InMemoryStore {
    pub fn default_workspace_id(&self) -> EntityId {
        self.default_workspace_id
    }

    /// Pre-populated store for local UX preview (`NYAR_DEMO=1`).
    pub fn with_demo_data() -> Self {
        let workspace_id = EntityId::now();
        let now = Utc::now();

        let ws = Workspace {
            id: workspace_id,
            slug: "acme-core".into(),
            name: "Acme Core".into(),
            created_at: now,
        };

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

        let mut messages: HashMap<(EntityId, EntityId), Vec<Message>> = HashMap::new();
        messages.insert(
            (workspace_id, ch_general.id),
            vec![
                Message {
                    id: EntityId::now(),
                    workspace_id,
                    channel_id: ch_general.id,
                    thread_id: None,
                    author: ActorRef::ephemeral_user("alice"),
                    content: MessageContent::plaintext(
                        "Starting payments v1.42 canary rollout now.",
                    ),
                    client_nonce: None,
                    created_at: now,
                },
                Message {
                    id: EntityId::now(),
                    workspace_id,
                    channel_id: ch_general.id,
                    thread_id: None,
                    author: ActorRef::ephemeral_user("bob"),
                    content: MessageContent::plaintext("Watching Grafana latency & error rate."),
                    client_nonce: None,
                    created_at: now,
                },
            ],
        );
        messages.insert(
            (workspace_id, ch_alerts.id),
            vec![Message {
                id: EntityId::now(),
                workspace_id,
                channel_id: ch_alerts.id,
                thread_id: None,
                author: ActorRef::ephemeral_user("ops-agent"),
                content: MessageContent::plaintext(
                    "Suppressed 14 flapping CPU alerts (silent). Escalated INC-402 to #general.",
                ),
                client_nonce: None,
                created_at: now,
            }],
        );
        messages.insert(
            (workspace_id, ch_payments.id),
            vec![Message {
                id: EntityId::now(),
                workspace_id,
                channel_id: ch_payments.id,
                thread_id: None,
                author: ActorRef::ephemeral_user("alice"),
                content: MessageContent::plaintext(
                    "Checkout worker timeout PR #812 is ready for review.",
                ),
                client_nonce: None,
                created_at: now,
            }],
        );
        messages.insert(
            (workspace_id, ch_rfc.id),
            vec![Message {
                id: EntityId::now(),
                workspace_id,
                channel_id: ch_rfc.id,
                thread_id: None,
                author: ActorRef::ephemeral_user("charlie"),
                content: MessageContent::plaintext(
                    "RFC-004: Hybrid E2EE with OpenMLS for DMs & private channels.",
                ),
                client_nonce: None,
                created_at: now,
            }],
        );

        let mut cards = HashMap::new();
        cards.insert(
            (workspace_id, "icm:INC-402".to_string()),
            LiveCard {
                id: EntityId::now(),
                workspace_id,
                entity_key: "icm:INC-402".into(),
                channel_id: ch_general.id,
                title: "Checkout 5xx spike (eu-west)".into(),
                status: CardStatus::Failed,
                version: 1,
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
            (workspace_id, "deploy:payments:v1.42".to_string()),
            LiveCard {
                id: EntityId::now(),
                workspace_id,
                entity_key: "deploy:payments:v1.42".into(),
                channel_id: ch_general.id,
                title: "Payments v1.42 Canary".into(),
                status: CardStatus::Running,
                version: 1,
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
            default_workspace_id: workspace_id,
            workspaces: Arc::new(RwLock::new(vec![ws])),
            cards: Arc::new(RwLock::new(cards)),
            channels: Arc::new(RwLock::new(vec![
                ch_general,
                ch_alerts,
                ch_payments,
                ch_rfc,
            ])),
            messages: Arc::new(RwLock::new(messages)),
            events: Arc::new(RwLock::new(HashMap::new())),
            cursors: Arc::new(RwLock::new(HashMap::new())),
            users: Arc::new(RwLock::new(HashMap::new())),
            identities: Arc::new(RwLock::new(HashMap::new())),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            app_tokens: Arc::new(RwLock::new(HashMap::new())),
            roles: Arc::new(RwLock::new(HashMap::new())),
            members: Arc::new(RwLock::new(HashMap::new())),
            member_roles: Arc::new(RwLock::new(HashMap::new())),
            channel_overrides: Arc::new(RwLock::new(HashMap::new())),
            reactions: Arc::new(RwLock::new(HashMap::new())),
            attachments: Arc::new(RwLock::new(HashMap::new())),
            invites: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

#[async_trait]
impl WorkspaceStore for InMemoryStore {
    async fn create_workspace(&self, workspace: Workspace) -> Result<Workspace, DbError> {
        let mut guard = self.workspaces.write().await;
        if guard.iter().any(|w| w.slug == workspace.slug) {
            return Err(DbError::Conflict(format!(
                "workspace slug '{}' already exists",
                workspace.slug
            )));
        }
        guard.push(workspace.clone());
        Ok(workspace)
    }

    async fn list_workspaces(&self) -> Result<Vec<Workspace>, DbError> {
        Ok(self.workspaces.read().await.clone())
    }

    async fn get_workspace(&self, workspace_id: EntityId) -> Result<Option<Workspace>, DbError> {
        Ok(self
            .workspaces
            .read()
            .await
            .iter()
            .find(|w| w.id == workspace_id)
            .cloned())
    }

    async fn get_workspace_by_slug(&self, slug: &str) -> Result<Option<Workspace>, DbError> {
        Ok(self
            .workspaces
            .read()
            .await
            .iter()
            .find(|w| w.slug == slug)
            .cloned())
    }
}

#[async_trait]
impl CardStore for InMemoryStore {
    async fn upsert_card(&self, card: LiveCard) -> Result<LiveCard, DbError> {
        let mut guard = self.cards.write().await;
        let key = (card.workspace_id, card.entity_key.clone());
        let stored = match guard.get(&key) {
            Some(existing) => LiveCard {
                id: existing.id,
                created_at: existing.created_at,
                version: existing.version + 1,
                ..card
            },
            None => LiveCard { version: 1, ..card },
        };
        guard.insert(key, stored.clone());
        Ok(stored)
    }

    async fn get_card_by_key(
        &self,
        workspace_id: EntityId,
        entity_key: &str,
    ) -> Result<Option<LiveCard>, DbError> {
        let guard = self.cards.read().await;
        Ok(guard.get(&(workspace_id, entity_key.to_string())).cloned())
    }

    async fn list_cards(&self, workspace_id: EntityId) -> Result<Vec<LiveCard>, DbError> {
        let guard = self.cards.read().await;
        let mut cards: Vec<_> = guard
            .iter()
            .filter(|((ws_id, _), _)| *ws_id == workspace_id)
            .map(|(_, c)| c.clone())
            .collect();
        cards.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
        Ok(cards)
    }
}

#[async_trait]
impl ChatStore for InMemoryStore {
    async fn create_channel(&self, channel: Channel) -> Result<Channel, DbError> {
        let mut guard = self.channels.write().await;
        if guard
            .iter()
            .any(|c| c.workspace_id == channel.workspace_id && c.name == channel.name)
        {
            return Err(DbError::Conflict(format!(
                "channel '{}' already exists",
                channel.name
            )));
        }
        guard.push(channel.clone());
        Ok(channel)
    }

    async fn list_channels(&self, workspace_id: EntityId) -> Result<Vec<Channel>, DbError> {
        let guard = self.channels.read().await;
        Ok(guard
            .iter()
            .filter(|c| c.workspace_id == workspace_id)
            .cloned()
            .collect())
    }

    async fn get_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Option<Channel>, DbError> {
        let guard = self.channels.read().await;
        Ok(guard
            .iter()
            .find(|c| c.workspace_id == workspace_id && c.id == channel_id)
            .cloned())
    }

    async fn delete_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<bool, DbError> {
        let mut chs = self.channels.write().await;
        let before = chs.len();
        chs.retain(|c| !(c.workspace_id == workspace_id && c.id == channel_id));
        if chs.len() == before {
            return Ok(false);
        }
        self.messages
            .write()
            .await
            .remove(&(workspace_id, channel_id));
        self.reactions
            .write()
            .await
            .remove(&(workspace_id, channel_id));
        Ok(true)
    }

    async fn append_message(&self, message: Message) -> Result<Message, DbError> {
        let exists = self
            .channels
            .read()
            .await
            .iter()
            .any(|c| c.workspace_id == message.workspace_id && c.id == message.channel_id);
        if !exists {
            return Err(DbError::NotFound(format!("channel {}", message.channel_id)));
        }

        let mut guard = self.messages.write().await;
        let bucket = guard
            .entry((message.workspace_id, message.channel_id))
            .or_default();

        if let Some(ref nonce) = message.client_nonce {
            let actor_key = message.author.actor_key();
            if let Some(existing) = bucket.iter().find(|m| {
                m.client_nonce.as_deref() == Some(nonce.as_str())
                    && m.author.actor_key() == actor_key
            }) {
                return Ok(existing.clone());
            }
        }

        bucket.push(message.clone());
        Ok(message)
    }

    async fn get_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    ) -> Result<Option<Message>, DbError> {
        let guard = self.messages.read().await;
        Ok(guard
            .get(&(workspace_id, channel_id))
            .and_then(|msgs| msgs.iter().find(|m| m.id == message_id).cloned()))
    }

    async fn update_message_content(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        content: MessageContent,
    ) -> Result<Option<Message>, DbError> {
        let mut guard = self.messages.write().await;
        let Some(msgs) = guard.get_mut(&(workspace_id, channel_id)) else {
            return Ok(None);
        };
        let Some(msg) = msgs.iter_mut().find(|m| m.id == message_id) else {
            return Ok(None);
        };
        msg.content = content;
        Ok(Some(msg.clone()))
    }

    async fn delete_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    ) -> Result<bool, DbError> {
        let mut guard = self.messages.write().await;
        let Some(msgs) = guard.get_mut(&(workspace_id, channel_id)) else {
            return Ok(false);
        };
        let before = msgs.len();
        msgs.retain(|m| m.id != message_id);
        if msgs.len() == before {
            return Ok(false);
        }
        if let Some(reacts) = self
            .reactions
            .write()
            .await
            .get_mut(&(workspace_id, channel_id))
        {
            reacts.retain(|r| r.message_id != message_id);
        }
        Ok(true)
    }

    async fn list_messages(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError> {
        let guard = self.messages.read().await;
        let msgs = guard
            .get(&(workspace_id, channel_id))
            .cloned()
            .unwrap_or_default();
        let start = msgs.len().saturating_sub(limit);
        Ok(msgs[start..].to_vec())
    }

    async fn list_messages_around(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        anchor_message_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, DbError> {
        let guard = self.messages.read().await;
        let msgs = guard
            .get(&(workspace_id, channel_id))
            .cloned()
            .unwrap_or_default();
        if msgs.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.max(1);
        let Some(pos) = msgs.iter().position(|m| m.id == anchor_message_id) else {
            let start = msgs.len().saturating_sub(limit);
            return Ok(msgs[start..].to_vec());
        };
        let half = limit / 2;
        let mut start = pos.saturating_sub(half);
        let end = (start + limit).min(msgs.len());
        if end - start < limit {
            start = end.saturating_sub(limit);
        }
        Ok(msgs[start..end].to_vec())
    }

    async fn toggle_reaction(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        actor_key: &str,
        emoji: &str,
    ) -> Result<bool, DbError> {
        let mut guard = self.reactions.write().await;
        let bucket = guard.entry((workspace_id, channel_id)).or_default();
        if let Some(pos) = bucket.iter().position(|r| {
            r.message_id == message_id && r.actor_key == actor_key && r.emoji == emoji
        }) {
            bucket.remove(pos);
            return Ok(false);
        }
        bucket.push(ReactionRecord {
            message_id,
            actor_key: actor_key.to_string(),
            emoji: emoji.to_string(),
        });
        Ok(true)
    }

    async fn list_channel_reactions(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Vec<ReactionRecord>, DbError> {
        Ok(self
            .reactions
            .read()
            .await
            .get(&(workspace_id, channel_id))
            .cloned()
            .unwrap_or_default())
    }
}

#[async_trait]
impl EventLogStore for InMemoryStore {
    async fn append_workspace_event(
        &self,
        workspace_id: EntityId,
        event_type: &str,
        payload_json: String,
    ) -> Result<WorkspaceEventRecord, DbError> {
        let mut guard = self.events.write().await;
        let bucket = guard.entry(workspace_id).or_default();
        let seq = bucket.len() as u64 + 1;
        let rec = WorkspaceEventRecord {
            workspace_id,
            seq,
            event_type: event_type.to_string(),
            payload_json,
            created_at: Utc::now(),
        };
        bucket.push(rec.clone());
        Ok(rec)
    }

    async fn replay_workspace_events(
        &self,
        workspace_id: EntityId,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<WorkspaceEventRecord>, DbError> {
        let guard = self.events.read().await;
        Ok(guard
            .get(&workspace_id)
            .map(|events| {
                events
                    .iter()
                    .filter(|e| e.seq > after_seq)
                    .take(limit)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn latest_workspace_seq(&self, workspace_id: EntityId) -> Result<u64, DbError> {
        let guard = self.events.read().await;
        Ok(guard
            .get(&workspace_id)
            .and_then(|v| v.last())
            .map_or(0, |e| e.seq))
    }

    async fn upsert_read_cursor(&self, cursor: ReadCursor) -> Result<ReadCursor, DbError> {
        let mut guard = self.cursors.write().await;
        let key = (cursor.user_id, cursor.workspace_id, cursor.channel_id);
        let merged = match guard.get(&key) {
            Some(prev) => ReadCursor {
                last_read_seq: prev.last_read_seq.max(cursor.last_read_seq),
                ..cursor
            },
            None => cursor,
        };
        guard.insert(key, merged.clone());
        Ok(merged)
    }

    async fn list_read_cursors(
        &self,
        user_id: EntityId,
        workspace_id: EntityId,
    ) -> Result<Vec<ReadCursor>, DbError> {
        let guard = self.cursors.read().await;
        Ok(guard
            .values()
            .filter(|c| c.user_id == user_id && c.workspace_id == workspace_id)
            .cloned()
            .collect())
    }

    async fn prune_workspace_events_before(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError> {
        let mut guard = self.events.write().await;
        let mut removed = 0u64;
        for list in guard.values_mut() {
            let before = list.len();
            list.retain(|e| e.created_at >= cutoff);
            removed += (before - list.len()) as u64;
        }
        Ok(removed)
    }
}

#[async_trait]
impl SearchStore for InMemoryStore {
    async fn search(
        &self,
        workspace_id: EntityId,
        request: &SearchRequest,
    ) -> Result<SearchPage, DbError> {
        let parsed = request.parsed();
        if parsed.is_empty() {
            return Ok(SearchPage {
                hits: Vec::new(),
                total: 0,
                offset: request.offset,
                limit: request.limit,
                has_more: false,
            });
        }
        let date_bounds = parsed
            .filters
            .date_bounds(Utc::now().date_naive())
            .map_err(|e| DbError::InvalidQuery(e.to_string()))?;

        let allowed: Option<HashSet<EntityId>> = request
            .allowed_channel_ids
            .as_ref()
            .map(|ids| ids.iter().copied().collect());

        let channel_names: HashMap<EntityId, String> = {
            let ch_guard = self.channels.read().await;
            ch_guard
                .iter()
                .filter(|ch| {
                    ch.workspace_id == workspace_id
                        && allowed.as_ref().is_none_or(|set| set.contains(&ch.id))
                })
                .map(|ch| (ch.id, ch.name.clone()))
                .collect()
        };

        let mut hits = Vec::new();

        if parsed.filters.kind != Some(SearchHitKind::Card) {
            let guard = self.messages.read().await;
            for ((ws_id, ch_id), msgs) in guard.iter() {
                if *ws_id != workspace_id {
                    continue;
                }
                let Some(ch_name) = channel_names.get(ch_id) else {
                    continue;
                };
                for m in msgs {
                    if let Some(snippet) = message_matches_query(m, ch_name, &parsed, date_bounds) {
                        hits.push(SearchHit {
                            id: m.id,
                            kind: SearchHitKind::Message,
                            workspace_id: m.workspace_id,
                            channel_id: m.channel_id,
                            channel_name: ch_name.clone(),
                            author_name: m.author.display_name().to_string(),
                            author_is_app: m.author.is_app(),
                            app_category: m.author.app_category().map(ToString::to_string),
                            entity_key: None,
                            snippet,
                            created_at: m.created_at,
                            from_local_cache: false,
                        });
                    }
                }
            }
        }

        if parsed.filters.kind != Some(SearchHitKind::Message) {
            let cards_guard = self.cards.read().await;
            for ((ws_id, _), card) in cards_guard.iter() {
                if *ws_id != workspace_id {
                    continue;
                }
                let Some(ch_name) = channel_names.get(&card.channel_id) else {
                    continue;
                };
                if let Some(snippet) = card_matches_query(card, ch_name, &parsed, date_bounds) {
                    let (app_name, cat) = infer_card_app(&card.entity_key);
                    hits.push(SearchHit {
                        id: card.id,
                        kind: SearchHitKind::Card,
                        workspace_id: card.workspace_id,
                        channel_id: card.channel_id,
                        channel_name: ch_name.clone(),
                        author_name: app_name.to_string(),
                        author_is_app: true,
                        app_category: cat.map(ToString::to_string),
                        entity_key: Some(card.entity_key.clone()),
                        snippet,
                        created_at: card.updated_at,
                        from_local_cache: false,
                    });
                }
            }
        }

        match request.sort {
            SearchSort::Newest => hits.sort_by_key(|a| std::cmp::Reverse(a.created_at)),
            SearchSort::Oldest => hits.sort_by_key(|a| a.created_at),
        }

        let total = hits.len();
        let limit = request.limit.clamp(1, 100);
        let offset = request.offset.min(total);
        let page_hits: Vec<SearchHit> = hits.into_iter().skip(offset).take(limit).collect();
        let has_more = offset + page_hits.len() < total;

        Ok(SearchPage {
            hits: page_hits,
            total,
            offset,
            limit,
            has_more,
        })
    }
}

#[async_trait]
impl AuthStore for InMemoryStore {
    async fn create_local_user(&self, user: User, password_hash: String) -> Result<User, DbError> {
        let mut guard = self.users.write().await;
        if guard.values().any(|(u, _)| u.handle == user.handle) {
            return Err(DbError::Conflict(format!(
                "handle '{}' already exists",
                user.handle
            )));
        }
        guard.insert(user.id, (user.clone(), password_hash));
        Ok(user)
    }

    async fn find_or_create_external_user(
        &self,
        provider_type: &str,
        provider_id: &str,
        external_subject: &str,
        preferred_handle: &str,
        display_name: &str,
    ) -> Result<User, DbError> {
        let key = (
            provider_type.to_string(),
            provider_id.to_string(),
            external_subject.to_string(),
        );
        if let Some(&uid) = self.identities.read().await.get(&key)
            && let Some((u, _)) = self.users.read().await.get(&uid)
        {
            return Ok(u.clone());
        }
        let user = User {
            id: EntityId::now(),
            handle: preferred_handle.to_lowercase(),
            display_name: display_name.to_string(),
            created_at: Utc::now(),
        };
        self.users
            .write()
            .await
            .insert(user.id, (user.clone(), String::new()));
        self.identities.write().await.insert(key, user.id);
        Ok(user)
    }

    async fn get_local_user_by_handle(
        &self,
        handle: &str,
    ) -> Result<Option<(User, String)>, DbError> {
        let guard = self.users.read().await;
        Ok(guard.values().find(|(u, _)| u.handle == handle).cloned())
    }

    async fn get_user_by_id(&self, user_id: EntityId) -> Result<Option<User>, DbError> {
        let guard = self.users.read().await;
        Ok(guard.get(&user_id).map(|(u, _)| u.clone()))
    }

    async fn get_user_by_handle(&self, handle: &str) -> Result<Option<User>, DbError> {
        let guard = self.users.read().await;
        Ok(guard
            .values()
            .find(|(u, _)| u.handle == handle)
            .map(|(u, _)| u.clone()))
    }

    async fn count_users(&self) -> Result<u64, DbError> {
        Ok(self.users.read().await.len() as u64)
    }

    async fn create_session(&self, session: SessionRecord) -> Result<(), DbError> {
        self.sessions
            .write()
            .await
            .insert(session.token_hash.clone(), session);
        Ok(())
    }

    async fn get_session_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<SessionRecord>, DbError> {
        Ok(self.sessions.read().await.get(token_hash).cloned())
    }

    async fn revoke_session_by_hash(&self, token_hash: &str) -> Result<(), DbError> {
        if let Some(sess) = self.sessions.write().await.get_mut(token_hash) {
            sess.revoked_at = Some(Utc::now());
        }
        Ok(())
    }

    async fn list_user_sessions(&self, user_id: EntityId) -> Result<Vec<SessionRecord>, DbError> {
        let now = Utc::now();
        let mut list: Vec<SessionRecord> = self
            .sessions
            .read()
            .await
            .values()
            .filter(|s| s.user_id == user_id && s.revoked_at.is_none() && s.expires_at > now)
            .cloned()
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.last_seen_at));
        Ok(list)
    }

    async fn revoke_session_by_id(
        &self,
        user_id: EntityId,
        session_id: EntityId,
    ) -> Result<bool, DbError> {
        let mut guard = self.sessions.write().await;
        for sess in guard.values_mut() {
            if sess.user_id == user_id && sess.id == session_id && sess.revoked_at.is_none() {
                sess.revoked_at = Some(Utc::now());
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn revoke_other_sessions(
        &self,
        user_id: EntityId,
        keep_token_hash: &str,
    ) -> Result<u64, DbError> {
        let mut guard = self.sessions.write().await;
        let now = Utc::now();
        let mut count = 0u64;
        for sess in guard.values_mut() {
            if sess.user_id == user_id
                && sess.token_hash != keep_token_hash
                && sess.revoked_at.is_none()
            {
                sess.revoked_at = Some(now);
                count += 1;
            }
        }
        Ok(count)
    }

    async fn touch_session_last_seen(
        &self,
        token_hash: &str,
        seen_at: chrono::DateTime<Utc>,
    ) -> Result<(), DbError> {
        if let Some(sess) = self.sessions.write().await.get_mut(token_hash) {
            sess.last_seen_at = seen_at;
        }
        Ok(())
    }

    async fn create_app_token(&self, token: AppTokenRecord) -> Result<(), DbError> {
        self.app_tokens
            .write()
            .await
            .insert(token.token_hash.clone(), token);
        Ok(())
    }

    async fn get_app_token_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<AppTokenRecord>, DbError> {
        Ok(self.app_tokens.read().await.get(token_hash).cloned())
    }

    async fn revoke_app_token(
        &self,
        workspace_id: EntityId,
        token_id: EntityId,
    ) -> Result<(), DbError> {
        let mut guard = self.app_tokens.write().await;
        for tok in guard.values_mut() {
            if tok.workspace_id == workspace_id && tok.id == token_id {
                tok.revoked_at = Some(Utc::now());
            }
        }
        Ok(())
    }

    async fn prune_expired_sessions(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError> {
        let mut guard = self.sessions.write().await;
        let before = guard.len();
        guard.retain(|_, s| {
            let expired_old = s.expires_at < cutoff;
            let revoked_old = s.revoked_at.is_some_and(|r| r < cutoff);
            !(expired_old || revoked_old)
        });
        Ok((before - guard.len()) as u64)
    }
}

#[async_trait]
impl RbacStore for InMemoryStore {
    async fn upsert_role(&self, role: Role) -> Result<Role, DbError> {
        let mut guard = self.roles.write().await;
        let key = (role.workspace_id, role.name.clone());
        let saved = match guard.get(&key) {
            Some(existing) => Role {
                id: existing.id,
                ..role
            },
            None => role,
        };
        guard.insert(key, saved.clone());
        Ok(saved)
    }

    async fn list_roles(&self, workspace_id: EntityId) -> Result<Vec<Role>, DbError> {
        let mut roles: Vec<Role> = self
            .roles
            .read()
            .await
            .values()
            .filter(|r| r.workspace_id == workspace_id)
            .cloned()
            .collect();
        roles.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(roles)
    }

    async fn ensure_member(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<(), DbError> {
        self.members
            .write()
            .await
            .entry((workspace_id, user_id))
            .or_default();
        Ok(())
    }

    async fn count_members(&self, workspace_id: EntityId) -> Result<u64, DbError> {
        let guard = self.members.read().await;
        Ok(guard.keys().filter(|(ws, _)| *ws == workspace_id).count() as u64)
    }

    async fn assign_role(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        role_id: EntityId,
    ) -> Result<(), DbError> {
        self.ensure_member(workspace_id, user_id).await?;
        self.member_roles
            .write()
            .await
            .entry((workspace_id, user_id))
            .or_default()
            .insert(role_id);
        Ok(())
    }

    async fn revoke_role(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        role_id: EntityId,
    ) -> Result<(), DbError> {
        if let Some(set) = self
            .member_roles
            .write()
            .await
            .get_mut(&(workspace_id, user_id))
        {
            set.remove(&role_id);
        }
        Ok(())
    }

    async fn list_member_role_ids(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<Vec<EntityId>, DbError> {
        Ok(self
            .member_roles
            .read()
            .await
            .get(&(workspace_id, user_id))
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default())
    }

    async fn upsert_channel_override(&self, ov: ChannelOverride) -> Result<(), DbError> {
        self.channel_overrides
            .write()
            .await
            .insert((ov.channel_id, ov.role_id), ov);
        Ok(())
    }

    async fn list_channel_overrides(
        &self,
        channel_id: EntityId,
    ) -> Result<Vec<ChannelOverride>, DbError> {
        Ok(self
            .channel_overrides
            .read()
            .await
            .values()
            .filter(|ov| ov.channel_id == channel_id)
            .cloned()
            .collect())
    }

    async fn ensure_default_roles(&self, workspace_id: EntityId) -> Result<(Role, Role), DbError> {
        let owner = self
            .upsert_role(Role {
                id: EntityId::now(),
                workspace_id,
                name: "owner".to_string(),
                permissions: Permissions::ADMIN,
                mentionable: false,
                external_id: None,
            })
            .await?;
        let member = self
            .upsert_role(Role {
                id: EntityId::now(),
                workspace_id,
                name: "member".to_string(),
                permissions: Permissions::DEFAULT_MEMBER,
                mentionable: false,
                external_id: None,
            })
            .await?;
        Ok((owner, member))
    }

    async fn list_workspace_members(
        &self,
        workspace_id: EntityId,
    ) -> Result<Vec<WorkspaceMemberInfo>, DbError> {
        let members = self.members.read().await;
        let users = self.users.read().await;
        let member_roles = self.member_roles.read().await;
        let roles = self.roles.read().await;

        let mut out = Vec::new();
        for (&(ws_id, user_id), profile) in members.iter() {
            if ws_id != workspace_id {
                continue;
            }
            let Some((user, _)) = users.get(&user_id) else {
                continue;
            };
            let role_ids = member_roles
                .get(&(workspace_id, user_id))
                .cloned()
                .unwrap_or_default();
            let mut role_names: Vec<String> = roles
                .values()
                .filter(|r| r.workspace_id == workspace_id && role_ids.contains(&r.id))
                .map(|r| r.name.clone())
                .collect();
            role_names.sort();
            let display_name = profile
                .display_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| user.display_name.clone());
            out.push(WorkspaceMemberInfo {
                user_id: user.id,
                handle: user.handle.clone(),
                display_name,
                nickname: profile.nickname.clone().filter(|s| !s.is_empty()),
                avatar_blob_sha256: profile.avatar_blob_sha256.clone().filter(|s| !s.is_empty()),
                roles: role_names,
            });
        }
        out.sort_by(|a, b| a.handle.cmp(&b.handle));
        Ok(out)
    }

    async fn update_member_profile(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
        display_name: Option<Option<String>>,
        nickname: Option<Option<String>>,
        avatar_blob_sha256: Option<Option<String>>,
    ) -> Result<WorkspaceMemberInfo, DbError> {
        {
            let mut members = self.members.write().await;
            let entry = members.entry((workspace_id, user_id)).or_default();
            if let Some(dn) = display_name {
                entry.display_name = dn;
            }
            if let Some(nick) = nickname {
                entry.nickname = nick;
            }
            if let Some(avatar) = avatar_blob_sha256 {
                entry.avatar_blob_sha256 = avatar;
            }
        }
        let members = self.list_workspace_members(workspace_id).await?;
        members
            .into_iter()
            .find(|m| m.user_id == user_id)
            .ok_or_else(|| DbError::NotFound(format!("workspace member {user_id}")))
    }

    async fn remove_member(
        &self,
        workspace_id: EntityId,
        user_id: EntityId,
    ) -> Result<bool, DbError> {
        self.member_roles
            .write()
            .await
            .remove(&(workspace_id, user_id));
        let removed = self
            .members
            .write()
            .await
            .remove(&(workspace_id, user_id))
            .is_some();
        Ok(removed)
    }

    async fn create_workspace_invite(
        &self,
        invite: WorkspaceInvite,
    ) -> Result<WorkspaceInvite, DbError> {
        self.invites
            .write()
            .await
            .insert(invite.code.clone(), invite.clone());
        Ok(invite)
    }

    async fn consume_workspace_invite(
        &self,
        code: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkspaceInvite>, DbError> {
        let mut guard = self.invites.write().await;
        let Some(inv) = guard.get_mut(code) else {
            return Ok(None);
        };
        if inv.expires_at.is_some_and(|exp| exp <= now) {
            return Ok(None);
        }
        if inv.max_uses.is_some_and(|max| inv.uses >= max) {
            return Ok(None);
        }
        inv.uses += 1;
        Ok(Some(inv.clone()))
    }
}

#[async_trait]
impl AttachmentStore for InMemoryStore {
    async fn create_attachment(&self, attachment: Attachment) -> Result<Attachment, DbError> {
        self.attachments
            .write()
            .await
            .insert((attachment.workspace_id, attachment.id), attachment.clone());
        Ok(attachment)
    }

    async fn get_attachment(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
    ) -> Result<Option<Attachment>, DbError> {
        Ok(self
            .attachments
            .read()
            .await
            .get(&(workspace_id, attachment_id))
            .cloned())
    }

    async fn mark_attachment_ready(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
        size_bytes: u64,
        sha256: String,
    ) -> Result<Attachment, DbError> {
        let mut guard = self.attachments.write().await;
        let att = guard
            .get_mut(&(workspace_id, attachment_id))
            .ok_or_else(|| DbError::NotFound(format!("attachment {attachment_id}")))?;
        att.size_bytes = size_bytes;
        att.sha256 = sha256;
        att.status = AttachmentStatus::Ready;
        Ok(att.clone())
    }

    async fn find_ready_attachment_by_sha256(
        &self,
        workspace_id: EntityId,
        sha256: &str,
    ) -> Result<Option<Attachment>, DbError> {
        Ok(self
            .attachments
            .read()
            .await
            .values()
            .find(|a| {
                a.workspace_id == workspace_id
                    && a.status == AttachmentStatus::Ready
                    && a.sha256 == sha256
            })
            .cloned())
    }

    async fn search_attachments(
        &self,
        workspace_id: EntityId,
        query: &str,
        allowed_channels: Option<&[EntityId]>,
        limit: usize,
    ) -> Result<Vec<Attachment>, DbError> {
        let needle = query.trim().to_lowercase();
        let mut items: Vec<Attachment> = self
            .attachments
            .read()
            .await
            .values()
            .filter(|a| a.workspace_id == workspace_id && a.status == AttachmentStatus::Ready)
            .filter(|a| needle.is_empty() || a.filename.to_lowercase().contains(&needle))
            .filter(|a| match (allowed_channels, a.channel_id) {
                (Some(allowed), Some(ch_id)) => allowed.contains(&ch_id),
                _ => true,
            })
            .cloned()
            .collect();
        items.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        items.truncate(limit.clamp(1, 200));
        Ok(items)
    }

    async fn delete_attachment(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
    ) -> Result<Option<Attachment>, DbError> {
        let mut guard = self.attachments.write().await;
        let Some(att) = guard.get_mut(&(workspace_id, attachment_id)) else {
            return Ok(None);
        };
        if att.status == AttachmentStatus::Deleted {
            return Ok(None);
        }
        att.status = AttachmentStatus::Deleted;
        Ok(Some(att.clone()))
    }

    async fn prune_stale_pending_attachments(&self, cutoff: DateTime<Utc>) -> Result<u64, DbError> {
        let mut guard = self.attachments.write().await;
        let before = guard.len();
        guard.retain(|_, a| !(a.status == AttachmentStatus::Pending && a.created_at < cutoff));
        Ok((before - guard.len()) as u64)
    }
}
