use async_trait::async_trait;
use nyar_core::EntityId;
use nyar_protocol::GatewayEvent;
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
pub struct SequencedEvent {
    pub workspace_id: EntityId,
    pub seq: u64,
    pub payload: GatewayEvent,
}

/// Object-safe live event bus seam (in-memory for single binary, NATS/Redis for Cloud).
#[async_trait]
pub trait EventBus: Send + Sync {
    async fn publish(&self, event: SequencedEvent);
    fn subscribe(&self) -> broadcast::Receiver<SequencedEvent>;
}

/// Default in-process broadcast event bus for single-node self-hosted deployments.
#[derive(Clone)]
pub struct InMemoryEventBus {
    tx: broadcast::Sender<SequencedEvent>,
}

impl Default for InMemoryEventBus {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self { tx }
    }
}

#[async_trait]
impl EventBus for InMemoryEventBus {
    async fn publish(&self, event: SequencedEvent) {
        let _ = self.tx.send(event);
    }

    fn subscribe(&self) -> broadcast::Receiver<SequencedEvent> {
        self.tx.subscribe()
    }
}
