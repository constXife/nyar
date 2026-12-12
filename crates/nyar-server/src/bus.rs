use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nyar_protocol::GatewayEvent;
use tokio::sync::{RwLock, broadcast};

const MAX_REPLAY_BUFFER: usize = 512;

#[derive(Debug, Clone)]
pub struct SequencedEvent {
    pub seq: u64,
    pub payload: GatewayEvent,
}

/// In-process sequenced event bus with a ring buffer for Gateway `RESUME`.
#[derive(Clone)]
pub struct EventBus {
    seq: Arc<AtomicU64>,
    tx: broadcast::Sender<SequencedEvent>,
    history: Arc<RwLock<VecDeque<SequencedEvent>>>,
}

impl Default for EventBus {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(512);
        Self {
            seq: Arc::new(AtomicU64::new(0)),
            tx,
            history: Arc::new(RwLock::new(VecDeque::with_capacity(MAX_REPLAY_BUFFER))),
        }
    }
}

impl EventBus {
    pub async fn publish(&self, payload: GatewayEvent) -> SequencedEvent {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let event = SequencedEvent { seq, payload };

        {
            let mut guard = self.history.write().await;
            if guard.len() >= MAX_REPLAY_BUFFER {
                guard.pop_front();
            }
            guard.push_back(event.clone());
        }

        let _ = self.tx.send(event.clone());
        event
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SequencedEvent> {
        self.tx.subscribe()
    }

    pub async fn replay_after(&self, last_seq: u64) -> Vec<SequencedEvent> {
        let guard = self.history.read().await;
        guard.iter().filter(|e| e.seq > last_seq).cloned().collect()
    }
}
