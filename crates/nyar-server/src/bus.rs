use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use nyar_core::EntityId;
use nyar_protocol::{GatewayEvent, ServerFrame};
use tokio::sync::{Notify, mpsc};

/// Default bounded per-socket event buffer capacity (backpressure ceiling).
pub const DEFAULT_SUBSCRIBER_BUFFER: usize = 256;

#[derive(Debug, Clone)]
pub struct SequencedEvent {
    pub workspace_id: EntityId,
    pub seq: u64,
    pub payload: GatewayEvent,
}

/// Published event with a pre-serialized `ServerFrame::Event` JSON payload shared across all
/// subscribers (`Arc<str>`), avoiding redundant per-connection serialization during fan-out.
#[derive(Debug, Clone)]
pub struct PublishedEvent {
    pub event: SequencedEvent,
    pub serialized_frame: Arc<str>,
}

impl PublishedEvent {
    pub fn from_sequenced(event: SequencedEvent) -> Arc<Self> {
        let frame = ServerFrame::Event {
            workspace_id: event.workspace_id,
            seq: event.seq,
            payload: event.payload.clone(),
        };
        let json = serde_json::to_string(&frame).expect("serialize ServerFrame::Event");
        Arc::new(Self {
            event,
            serialized_frame: Arc::from(json),
        })
    }
}

/// Delivery item received by a WebSocket session from an [`EventBus`].
#[derive(Debug, Clone)]
pub enum BusDelivery {
    Event(Arc<PublishedEvent>),
    /// Per-socket buffer overflowed for `workspace_id`; client must resync via `RESUME`.
    Lagged {
        workspace_id: EntityId,
    },
}

/// Non-blocking producer handle held by an [`EventBus`] for a single WebSocket session.
#[derive(Clone)]
pub struct EventSink {
    tx: mpsc::Sender<Arc<PublishedEvent>>,
    lagged: Arc<Mutex<VecDeque<EntityId>>>,
    lag_notify: Arc<Notify>,
}

impl EventSink {
    /// Attempts to enqueue `published` without blocking the publisher.
    ///
    /// Returns `false` when the receiving session has disconnected (signaling the bus to prune
    /// this sink). When the bounded buffer is full, records `Lagged` for the workspace so the
    /// session can emit `ServerFrame::ResyncRequired` instead of silently dropping events.
    pub fn try_send(&self, published: Arc<PublishedEvent>) -> bool {
        let ws_id = published.event.workspace_id;
        match self.tx.try_send(published) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Closed(_)) => false,
            Err(mpsc::error::TrySendError::Full(_)) => {
                if let Ok(mut queue) = self.lagged.lock()
                    && !queue.contains(&ws_id)
                {
                    queue.push_back(ws_id);
                }
                self.lag_notify.notify_one();
                true
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// Consumer handle owned by a WebSocket session task.
pub struct EventSubscription {
    rx: mpsc::Receiver<Arc<PublishedEvent>>,
    lagged: Arc<Mutex<VecDeque<EntityId>>>,
    lag_notify: Arc<Notify>,
}

impl EventSubscription {
    /// Creates a bounded `(EventSink, EventSubscription)` pair for a single session.
    pub fn channel(capacity: usize) -> (EventSink, Self) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let lagged = Arc::new(Mutex::new(VecDeque::new()));
        let lag_notify = Arc::new(Notify::new());
        (
            EventSink {
                tx,
                lagged: lagged.clone(),
                lag_notify: lag_notify.clone(),
            },
            Self {
                rx,
                lagged,
                lag_notify,
            },
        )
    }

    fn pop_lagged(&self) -> Option<EntityId> {
        self.lagged.lock().ok().and_then(|mut q| q.pop_front())
    }

    /// Waits for the next live event or lag notification.
    pub async fn recv(&mut self) -> Option<BusDelivery> {
        loop {
            if let Some(workspace_id) = self.pop_lagged() {
                return Some(BusDelivery::Lagged { workspace_id });
            }
            tokio::select! {
                biased;
                _ = self.lag_notify.notified() => {
                    if let Some(workspace_id) = self.pop_lagged() {
                        return Some(BusDelivery::Lagged { workspace_id });
                    }
                }
                item = self.rx.recv() => {
                    return item.map(BusDelivery::Event);
                }
            }
        }
    }
}

/// Object-safe live event bus seam (in-memory for single binary, NATS/Redis for Cloud).
#[async_trait]
pub trait EventBus: Send + Sync {
    async fn publish(&self, event: SequencedEvent);

    /// Registers `sink` to receive live events for `workspace_id`.
    /// Dropping the paired [`EventSubscription`] automatically closes the sink for pruning.
    async fn subscribe_workspace(&self, workspace_id: EntityId, sink: EventSink);
}

/// Workspace-partitioned in-process event bus for single-node self-hosted deployments.
/// Events are serialized once per publish and routed only to sessions subscribed to the target
/// workspace (zero wakeups for unrelated workspaces).
#[derive(Default)]
pub struct InMemoryEventBus {
    workspaces: RwLock<HashMap<EntityId, Vec<EventSink>>>,
}

#[async_trait]
impl EventBus for InMemoryEventBus {
    async fn publish(&self, event: SequencedEvent) {
        let ws_id = event.workspace_id;
        let published = PublishedEvent::from_sequenced(event);
        let mut needs_prune = false;

        if let Ok(guard) = self.workspaces.read()
            && let Some(sinks) = guard.get(&ws_id)
        {
            for sink in sinks {
                if !sink.try_send(published.clone()) {
                    needs_prune = true;
                }
            }
        }

        if needs_prune
            && let Ok(mut guard) = self.workspaces.write()
            && let Some(sinks) = guard.get_mut(&ws_id)
        {
            sinks.retain(|s| !s.is_closed());
            if sinks.is_empty() {
                guard.remove(&ws_id);
            }
        }
    }

    async fn subscribe_workspace(&self, workspace_id: EntityId, sink: EventSink) {
        if let Ok(mut guard) = self.workspaces.write() {
            let entry = guard.entry(workspace_id).or_default();
            entry.retain(|s| !s.is_closed());
            entry.push(sink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyar_core::{ActorRef, Message, MessageContent};

    fn sample_event(workspace_id: EntityId, seq: u64) -> SequencedEvent {
        SequencedEvent {
            workspace_id,
            seq,
            payload: GatewayEvent::MessageCreated {
                message: Message {
                    id: EntityId::now(),
                    workspace_id,
                    channel_id: EntityId::now(),
                    thread_id: None,
                    author: ActorRef::ephemeral_user("alice"),
                    content: MessageContent::plaintext("hello"),
                    client_nonce: None,
                    created_at: chrono::Utc::now(),
                },
            },
        }
    }

    #[tokio::test]
    async fn routes_only_to_matching_workspace_and_signals_lag() {
        let bus = InMemoryEventBus::default();
        let ws_a = EntityId::now();
        let ws_b = EntityId::now();

        let (sink_a, mut sub_a) = EventSubscription::channel(1);
        let (sink_b, mut sub_b) = EventSubscription::channel(4);

        bus.subscribe_workspace(ws_a, sink_a).await;
        bus.subscribe_workspace(ws_b, sink_b).await;

        // Publish two events to ws_a (capacity=1 -> second triggers Lagged)
        bus.publish(sample_event(ws_a, 1)).await;
        bus.publish(sample_event(ws_a, 2)).await;
        // Publish one event to ws_b
        bus.publish(sample_event(ws_b, 1)).await;

        // sub_b must ONLY see ws_b's event
        match sub_b.recv().await {
            Some(BusDelivery::Event(ev)) => {
                assert_eq!(ev.event.workspace_id, ws_b);
                assert_eq!(ev.event.seq, 1);
            }
            other => panic!("unexpected delivery for ws_b: {other:?}"),
        }

        // sub_a must receive Lagged notification for ws_a
        let first = sub_a.recv().await;
        assert!(matches!(
            first,
            Some(BusDelivery::Lagged { workspace_id }) if workspace_id == ws_a
        ));
    }
}
