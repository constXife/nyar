use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket};
use futures_util::{SinkExt, StreamExt};
use nyar_core::{ActorRef, AuthContext, EntityId, Permissions};
use nyar_db::EventLogStore;
use nyar_protocol::{ClientFrame, GatewayEvent, PresenceState, ServerFrame, UserPresence};
use tokio::sync::watch;
use uuid::Uuid;

use crate::auth::Authorizer;
use crate::bus::{
    BusDelivery, DEFAULT_SUBSCRIBER_BUFFER, EventBus, EventSubscription, SequencedEvent,
};

const MAX_REPLAY_BATCH: usize = 500;
const WS_CLOSE_GOING_AWAY: u16 = 1001;

/// RAII guard that tracks active WebSocket connections on this node.
pub struct WsConnectionGuard {
    counter: Arc<AtomicUsize>,
}

impl WsConnectionGuard {
    pub fn new(counter: Arc<AtomicUsize>) -> Self {
        Self { counter }
    }
}

impl Drop for WsConnectionGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone)]
struct PresenceEntry {
    handle: String,
    status: PresenceState,
    connections: usize,
}

/// Lightweight in-memory tracker for active user presence per workspace.
///
/// Tracks WebSocket connection refcounts so multi-tab users remain online until their
/// last socket disconnects, and preserves manual status overrides (`OnCall`, `Focus`, `Dnd`).
#[derive(Default)]
pub struct PresenceTracker {
    entries: RwLock<HashMap<(EntityId, EntityId), PresenceEntry>>,
}

impl PresenceTracker {
    /// Marks a WebSocket connection for `(ws_id, user_id)` as active.
    /// Returns `Some(status)` when the user transitions from offline to online.
    pub fn connect(
        &self,
        ws_id: EntityId,
        user_id: EntityId,
        handle: String,
    ) -> Option<PresenceState> {
        let mut guard = self.entries.write().ok()?;
        let entry = guard
            .entry((ws_id, user_id))
            .or_insert_with(|| PresenceEntry {
                handle: handle.clone(),
                status: PresenceState::Online,
                connections: 0,
            });
        entry.handle = handle;
        let was_offline = entry.connections == 0;
        entry.connections += 1;
        if was_offline {
            if entry.status == PresenceState::Offline {
                entry.status = PresenceState::Online;
            }
            Some(entry.status)
        } else {
            None
        }
    }

    /// Marks a WebSocket connection as closed.
    /// Returns `Some((handle, PresenceState::Offline))` when the last connection closes.
    pub fn disconnect(
        &self,
        ws_id: EntityId,
        user_id: EntityId,
    ) -> Option<(String, PresenceState)> {
        let mut guard = self.entries.write().ok()?;
        let key = (ws_id, user_id);
        let should_remove = {
            let entry = guard.get_mut(&key)?;
            entry.connections = entry.connections.saturating_sub(1);
            entry.connections == 0
        };
        if should_remove {
            let removed = guard.remove(&key)?;
            Some((removed.handle, PresenceState::Offline))
        } else {
            None
        }
    }

    /// Updates a user's explicit presence status in `ws_id`.
    pub fn set_status(
        &self,
        ws_id: EntityId,
        user_id: EntityId,
        handle: String,
        status: PresenceState,
    ) {
        if let Ok(mut guard) = self.entries.write() {
            if status == PresenceState::Offline {
                guard.remove(&(ws_id, user_id));
                return;
            }
            let entry = guard
                .entry((ws_id, user_id))
                .or_insert_with(|| PresenceEntry {
                    handle: handle.clone(),
                    status,
                    connections: 0,
                });
            entry.handle = handle;
            entry.status = status;
        }
    }

    /// Returns all currently online / non-offline users in `ws_id`.
    pub fn list_workspace(&self, ws_id: EntityId) -> Vec<UserPresence> {
        let Ok(guard) = self.entries.read() else {
            return Vec::new();
        };
        guard
            .iter()
            .filter(|((entry_ws, _), entry)| {
                *entry_ws == ws_id && entry.status != PresenceState::Offline
            })
            .map(|((_, user_id), entry)| UserPresence {
                user_id: *user_id,
                handle: entry.handle.clone(),
                status: entry.status,
            })
            .collect()
    }
}

pub struct GatewaySessionConfig {
    pub initial_workspaces: Vec<EntityId>,
    pub shutdown: watch::Receiver<bool>,
    pub drain_window_ms: u64,
    pub ws_heartbeat_interval: Duration,
    pub ws_idle_timeout: Duration,
    pub guard: WsConnectionGuard,
    pub presence: Arc<PresenceTracker>,
}

fn event_channel_id(event: &GatewayEvent) -> Option<EntityId> {
    match event {
        GatewayEvent::MessageCreated { message } | GatewayEvent::MessageUpdated { message } => {
            Some(message.channel_id)
        }
        GatewayEvent::CardUpserted { card, .. } => Some(card.channel_id),
        GatewayEvent::CardActionExecuted { callback } => Some(callback.channel_id),
        GatewayEvent::ReactionToggled { channel_id, .. }
        | GatewayEvent::MessageDeleted { channel_id, .. }
        | GatewayEvent::ChannelDeleted { channel_id, .. }
        | GatewayEvent::TypingStarted { channel_id, .. } => Some(*channel_id),
        GatewayEvent::ChannelCreated { channel } => Some(channel.id),
        GatewayEvent::MemberProfileUpdated { .. } | GatewayEvent::PresenceChanged { .. } => None,
    }
}

fn drain_jitter_ms(session_id: &str, drain_window_ms: u64) -> u64 {
    if drain_window_ms == 0 {
        return 0;
    }
    let hash = session_id.bytes().fold(0u64, |acc, b| {
        acc.wrapping_mul(131).wrapping_add(u64::from(b))
    });
    hash % drain_window_ms
}

pub async fn handle_socket(
    socket: WebSocket,
    ctx: AuthContext,
    authorizer: Arc<dyn Authorizer>,
    bus: Arc<dyn EventBus>,
    events: Arc<dyn EventLogStore>,
    mut cfg: GatewaySessionConfig,
) {
    let _guard = cfg.guard;
    let (mut sender, mut receiver) = socket.split();
    let session_id = Uuid::now_v7().to_string();

    let ready = ServerFrame::Ready {
        session_id: session_id.clone(),
    };
    if send_frame(&mut sender, &ready).await.is_err() {
        return;
    }

    let (sink, mut sub) = EventSubscription::channel(DEFAULT_SUBSCRIBER_BUFFER);
    let user_actor = match &ctx.actor {
        ActorRef::User { id, handle } => Some((*id, handle.clone())),
        _ => None,
    };
    let presence = cfg.presence.clone();
    let mut subscribed: HashSet<EntityId> = HashSet::new();
    for ws_id in cfg.initial_workspaces {
        if subscribed.insert(ws_id) {
            if let Some((user_id, ref handle)) = user_actor
                && let Some(status) = presence.connect(ws_id, user_id, handle.clone())
            {
                bus.publish(SequencedEvent {
                    workspace_id: ws_id,
                    seq: 0,
                    payload: GatewayEvent::PresenceChanged {
                        workspace_id: ws_id,
                        user_id,
                        handle: handle.clone(),
                        status,
                    },
                })
                .await;
            }
            bus.subscribe_workspace(ws_id, sink.clone()).await;
        }
    }

    let mut last_sent_seq: HashMap<EntityId, u64> = HashMap::new();
    let mut last_activity = tokio::time::Instant::now();
    let heartbeat_enabled = !cfg.ws_heartbeat_interval.is_zero();
    let tick_period = if heartbeat_enabled {
        cfg.ws_heartbeat_interval
    } else {
        Duration::from_secs(3600)
    };
    let mut heartbeat =
        tokio::time::interval_at(tokio::time::Instant::now() + tick_period, tick_period);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = heartbeat.tick(), if heartbeat_enabled => {
                if !cfg.ws_idle_timeout.is_zero() && last_activity.elapsed() >= cfg.ws_idle_timeout {
                    let _ = sender
                        .send(WsMessage::Close(Some(CloseFrame {
                            code: WS_CLOSE_GOING_AWAY,
                            reason: "idle timeout".into(),
                        })))
                        .await;
                    break;
                }
                if sender.send(WsMessage::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            changed = cfg.shutdown.changed(), if !*cfg.shutdown.borrow() => {
                if changed.is_ok() && *cfg.shutdown.borrow() {
                    let jitter = drain_jitter_ms(&session_id, cfg.drain_window_ms);
                    if jitter > 0 {
                        tokio::time::sleep(Duration::from_millis(jitter)).await;
                    }
                    let _ = sender
                        .send(WsMessage::Close(Some(CloseFrame {
                            code: WS_CLOSE_GOING_AWAY,
                            reason: "server draining".into(),
                        })))
                        .await;
                    break;
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(WsMessage::Text(text))) => {
                        last_activity = tokio::time::Instant::now();
                        let Ok(frame) = serde_json::from_str::<ClientFrame>(&text) else {
                            continue;
                        };
                        match frame {
                            ClientFrame::Hello { .. } => {
                                let _ = send_frame(&mut sender, &ServerFrame::Ready { session_id: session_id.clone() }).await;
                            }
                            ClientFrame::Resume { workspace_id: Some(ws_id), last_seq, .. } => {
                                if !authorizer.authorize(&ctx, ws_id, Permissions::VIEW_CHANNEL, None).await {
                                    continue;
                                }
                                if subscribed.insert(ws_id) {
                                    if let Some((user_id, ref handle)) = user_actor
                                        && let Some(status) =
                                            presence.connect(ws_id, user_id, handle.clone())
                                    {
                                        bus.publish(SequencedEvent {
                                            workspace_id: ws_id,
                                            seq: 0,
                                            payload: GatewayEvent::PresenceChanged {
                                                workspace_id: ws_id,
                                                user_id,
                                                handle: handle.clone(),
                                                status,
                                            },
                                        })
                                        .await;
                                    }
                                    bus.subscribe_workspace(ws_id, sink.clone()).await;
                                }
                                if let Ok(replayed) = events.replay_workspace_events(ws_id, last_seq, MAX_REPLAY_BATCH + 1).await {
                                    let truncated = last_seq > 0
                                        && replayed.first().is_some_and(|first| first.seq > last_seq + 1);
                                    let overflow = replayed.len() > MAX_REPLAY_BATCH;
                                    if truncated || overflow {
                                        let reason = if truncated {
                                            "event_log_truncated"
                                        } else {
                                            "replay_window_exceeded"
                                        };
                                        let resync = ServerFrame::ResyncRequired {
                                            workspace_id: ws_id,
                                            reason: reason.to_string(),
                                        };
                                        if send_frame(&mut sender, &resync).await.is_err() {
                                            break;
                                        }
                                        continue;
                                    }
                                    let mut send_failed = false;
                                    for rec in replayed {
                                        let Ok(payload) = serde_json::from_str::<GatewayEvent>(&rec.payload_json) else {
                                            continue;
                                        };
                                        if !authorizer.authorize(&ctx, ws_id, Permissions::VIEW_CHANNEL, event_channel_id(&payload)).await {
                                            continue;
                                        }
                                        let entry = last_sent_seq.entry(ws_id).or_insert(0);
                                        *entry = (*entry).max(rec.seq);
                                        let frame = ServerFrame::Event {
                                            workspace_id: ws_id,
                                            seq: rec.seq,
                                            payload,
                                        };
                                        if send_frame(&mut sender, &frame).await.is_err() {
                                            send_failed = true;
                                            break;
                                        }
                                    }
                                    if send_failed {
                                        break;
                                    }
                                }
                            }
                            ClientFrame::Resume { workspace_id: None, .. } => {}
                            ClientFrame::Ping => {
                                if send_frame(&mut sender, &ServerFrame::Pong).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(WsMessage::Pong(_))) | Some(Ok(WsMessage::Ping(_))) | Some(Ok(WsMessage::Binary(_))) => {
                        last_activity = tokio::time::Instant::now();
                    }
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Err(_)) => break,
                }
            }
            delivery = sub.recv() => {
                match delivery {
                    Some(BusDelivery::Event(published)) => {
                        let ev = &published.event;
                        if !authorizer
                            .authorize(&ctx, ev.workspace_id, Permissions::VIEW_CHANNEL, event_channel_id(&ev.payload))
                            .await
                        {
                            continue;
                        }
                        let should_send = if ev.seq == 0 {
                            // Ephemeral event (e.g. typing / presence): deliver without advancing seq.
                            true
                        } else {
                            let entry = last_sent_seq.entry(ev.workspace_id).or_insert(0);
                            if ev.seq > *entry {
                                *entry = ev.seq;
                                true
                            } else {
                                false
                            }
                        };
                        if should_send
                            && sender
                                .send(WsMessage::Text(published.serialized_frame.as_ref().into()))
                                .await
                                .is_err()
                        {
                            break;
                        }
                    }
                    Some(BusDelivery::Lagged { workspace_id }) => {
                        let frame = ServerFrame::ResyncRequired {
                            workspace_id,
                            reason: "event_buffer_overflow".into(),
                        };
                        if send_frame(&mut sender, &frame).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }

    if let Some((user_id, _)) = user_actor {
        for ws_id in subscribed {
            if let Some((handle, status)) = presence.disconnect(ws_id, user_id) {
                bus.publish(SequencedEvent {
                    workspace_id: ws_id,
                    seq: 0,
                    payload: GatewayEvent::PresenceChanged {
                        workspace_id: ws_id,
                        user_id,
                        handle,
                        status,
                    },
                })
                .await;
            }
        }
    }
}

async fn send_frame<S>(sender: &mut S, frame: &ServerFrame) -> Result<(), axum::Error>
where
    S: SinkExt<WsMessage, Error = axum::Error> + Unpin,
{
    let text = serde_json::to_string(frame).expect("serialize ServerFrame");
    sender.send(WsMessage::Text(text.into())).await
}
