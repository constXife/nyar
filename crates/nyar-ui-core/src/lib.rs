pub mod search;
pub mod theme;

use std::collections::HashMap;

use nyar_core::{AttentionLevel, CardStatus, Channel, EntityId, LiveCard, Message, PhaseState};
use nyar_protocol::GatewayEvent;
pub use search::{
    CommandId, CommandSpec, FilterKey, FilterMenuLevel, HighlightSpan, PaletteAction,
    PaletteContext, PaletteItem, PaletteMode, apply_filter_to_query, available_commands,
    build_palette_items, detect_typed_filter_prefix, highlight_segments,
};
pub use theme::{Rgba, ThemeTokens, Tone, ToneColors, card_tone, phase_tone};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Disconnected(String),
}

#[derive(Debug, Clone)]
pub struct CardEntry {
    pub card: LiveCard,
    pub attention: AttentionLevel,
}

/// Platform-agnostic client state shared across COSMIC, Apple, Android, etc.
#[derive(Debug, Clone)]
pub struct AppState {
    pub server_url: String,
    pub username: String,
    pub connection: ConnectionState,
    pub channels: Vec<Channel>,
    pub active_channel_id: Option<EntityId>,
    messages_by_channel: HashMap<EntityId, Vec<Message>>,
    cards_by_key: HashMap<String, CardEntry>,
}

impl AppState {
    pub fn new(server_url: impl Into<String>, username: impl Into<String>) -> Self {
        Self {
            server_url: server_url.into(),
            username: username.into(),
            connection: ConnectionState::Connecting,
            channels: Vec::new(),
            active_channel_id: None,
            messages_by_channel: HashMap::new(),
            cards_by_key: HashMap::new(),
        }
    }

    pub fn set_channels(&mut self, channels: Vec<Channel>) {
        self.channels = channels;
        let still_present = self
            .active_channel_id
            .is_some_and(|id| self.channels.iter().any(|c| c.id == id));
        if !still_present {
            self.active_channel_id = self.channels.first().map(|c| c.id);
        }
    }

    pub fn select_channel(&mut self, channel_id: EntityId) {
        if self.channels.iter().any(|c| c.id == channel_id) {
            self.active_channel_id = Some(channel_id);
        }
    }

    pub fn set_messages(&mut self, channel_id: EntityId, messages: Vec<Message>) {
        self.messages_by_channel.insert(channel_id, messages);
    }

    pub fn set_cards(&mut self, cards: Vec<LiveCard>) {
        for card in cards {
            let attention = default_attention_for(card.status);
            self.cards_by_key
                .insert(card.entity_key.clone(), CardEntry { card, attention });
        }
    }

    pub fn apply_gateway_event(&mut self, event: GatewayEvent) {
        match event {
            GatewayEvent::MessageCreated { message } => {
                let list = self
                    .messages_by_channel
                    .entry(message.channel_id)
                    .or_default();
                if !list.iter().any(|m| m.id == message.id) {
                    list.push(message);
                }
            }
            GatewayEvent::CardUpserted { card, attention } => {
                self.cards_by_key
                    .insert(card.entity_key.clone(), CardEntry { card, attention });
            }
            GatewayEvent::MessageUpdated { message } => {
                if let Some(list) = self.messages_by_channel.get_mut(&message.channel_id)
                    && let Some(existing) = list.iter_mut().find(|m| m.id == message.id)
                {
                    *existing = message;
                }
            }
            GatewayEvent::MessageDeleted {
                channel_id,
                message_id,
                ..
            } => {
                if let Some(list) = self.messages_by_channel.get_mut(&channel_id) {
                    list.retain(|m| m.id != message_id);
                }
            }
            GatewayEvent::ChannelCreated { channel } => {
                if let Some(existing) = self.channels.iter_mut().find(|c| c.id == channel.id) {
                    *existing = channel;
                } else {
                    self.channels.push(channel);
                }
                if self.active_channel_id.is_none() {
                    self.active_channel_id = self.channels.first().map(|c| c.id);
                }
            }
            GatewayEvent::ChannelDeleted { channel_id, .. } => {
                self.channels.retain(|c| c.id != channel_id);
                self.messages_by_channel.remove(&channel_id);
                if self.active_channel_id == Some(channel_id) {
                    self.active_channel_id = self.channels.first().map(|c| c.id);
                }
            }
            GatewayEvent::CardActionExecuted { .. }
            | GatewayEvent::ReactionToggled { .. }
            | GatewayEvent::MemberProfileUpdated { .. }
            | GatewayEvent::TypingStarted { .. }
            | GatewayEvent::PresenceChanged { .. } => {}
        }
    }

    pub fn active_channel(&self) -> Option<&Channel> {
        let id = self.active_channel_id?;
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn active_messages(&self) -> &[Message] {
        let Some(id) = self.active_channel_id else {
            return &[];
        };
        self.messages_by_channel
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Returns LiveCards for the active channel, sorted by urgency then recency.
    pub fn active_cards(&self) -> Vec<&CardEntry> {
        let Some(id) = self.active_channel_id else {
            return Vec::new();
        };
        let mut cards: Vec<&CardEntry> = self
            .cards_by_key
            .values()
            .filter(|entry| entry.card.channel_id == id)
            .collect();
        cards.sort_by(|a, b| {
            b.attention
                .cmp(&a.attention)
                .then_with(|| b.card.updated_at.cmp(&a.card.updated_at))
        });
        cards
    }

    /// Returns all LiveCards across channels, sorted by urgency then recency.
    pub fn all_cards(&self) -> Vec<&CardEntry> {
        let mut cards: Vec<&CardEntry> = self.cards_by_key.values().collect();
        cards.sort_by(|a, b| {
            b.attention
                .cmp(&a.attention)
                .then_with(|| b.card.updated_at.cmp(&a.card.updated_at))
        });
        cards
    }
}

pub fn phase_glyph(state: PhaseState) -> &'static str {
    match state {
        PhaseState::Pending => "○",
        PhaseState::Active => "◉",
        PhaseState::Done => "✓",
        PhaseState::Warning => "▲",
        PhaseState::Failed => "✕",
        PhaseState::Skipped => "–",
    }
}

pub fn status_label(status: CardStatus) -> &'static str {
    match status {
        CardStatus::Pending => "PENDING",
        CardStatus::Running => "RUNNING",
        CardStatus::Degraded => "DEGRADED",
        CardStatus::Succeeded => "SUCCEEDED",
        CardStatus::Failed => "FAILED",
        CardStatus::Cancelled => "CANCELLED",
    }
}

pub fn attention_label(attention: AttentionLevel) -> &'static str {
    match attention {
        AttentionLevel::Silent => "silent",
        AttentionLevel::Digest => "digest",
        AttentionLevel::Normal => "normal",
        AttentionLevel::WakeUp => "WAKE-UP",
    }
}

fn default_attention_for(status: CardStatus) -> AttentionLevel {
    match status {
        CardStatus::Failed => AttentionLevel::WakeUp,
        CardStatus::Degraded => AttentionLevel::Normal,
        CardStatus::Pending | CardStatus::Running => AttentionLevel::Silent,
        CardStatus::Succeeded | CardStatus::Cancelled => AttentionLevel::Digest,
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use nyar_core::{ActorRef, ChannelKind, MessageContent};

    use super::*;

    #[test]
    fn deduplicates_messages_and_sorts_cards_by_attention() {
        let mut state = AppState::new("http://127.0.0.1:8080", "alice");
        let ws_id = EntityId::now();
        let ch_id = EntityId::now();
        state.set_channels(vec![Channel {
            id: ch_id,
            workspace_id: ws_id,
            name: "general".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: Utc::now(),
        }]);

        let msg = Message {
            id: EntityId::now(),
            workspace_id: ws_id,
            channel_id: ch_id,
            thread_id: None,
            author: ActorRef::ephemeral_user("alice"),
            content: MessageContent::plaintext("ping"),
            client_nonce: None,
            created_at: Utc::now(),
        };
        state.apply_gateway_event(GatewayEvent::MessageCreated {
            message: msg.clone(),
        });
        state.apply_gateway_event(GatewayEvent::MessageCreated { message: msg });
        assert_eq!(state.active_messages().len(), 1);

        let now = Utc::now();
        state.apply_gateway_event(GatewayEvent::CardUpserted {
            card: LiveCard {
                id: EntityId::now(),
                workspace_id: ws_id,
                entity_key: "deploy:ok".into(),
                channel_id: ch_id,
                title: "OK".into(),
                status: CardStatus::Running,
                version: 1,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: true,
                created_at: now,
                updated_at: now,
            },
            attention: AttentionLevel::Silent,
        });
        state.apply_gateway_event(GatewayEvent::CardUpserted {
            card: LiveCard {
                id: EntityId::now(),
                workspace_id: ws_id,
                entity_key: "icm:crit".into(),
                channel_id: ch_id,
                title: "Outage".into(),
                status: CardStatus::Failed,
                version: 1,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: true,
                created_at: now,
                updated_at: now,
            },
            attention: AttentionLevel::WakeUp,
        });

        let active = state.active_cards();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].card.entity_key, "icm:crit");
    }

    #[test]
    fn channel_created_event_appends_once_and_preserves_active_channel() {
        let mut state = AppState::new("http://localhost:8080", "alice");
        let ws_id = EntityId::now();
        let general_id = EntityId::now();
        state.set_channels(vec![Channel {
            id: general_id,
            workspace_id: ws_id,
            name: "general".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: Utc::now(),
        }]);
        assert_eq!(state.active_channel_id, Some(general_id));

        let new_ch = Channel {
            id: EntityId::now(),
            workspace_id: ws_id,
            name: "release-notes".into(),
            kind: ChannelKind::Text,
            encrypted: false,
            created_at: Utc::now(),
        };
        state.apply_gateway_event(GatewayEvent::ChannelCreated {
            channel: new_ch.clone(),
        });
        state.apply_gateway_event(GatewayEvent::ChannelCreated { channel: new_ch });

        assert_eq!(state.channels.len(), 2);
        assert_eq!(state.channels[1].name, "release-notes");
        assert_eq!(state.active_channel_id, Some(general_id));
    }
}
