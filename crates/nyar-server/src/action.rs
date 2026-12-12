use async_trait::async_trait;
use nyar_protocol::CardActionCallback;

/// Object-safe seam for delivering signed `LiveCard` action callbacks to Apps/workloads.
#[async_trait]
pub trait ActionDispatcher: Send + Sync {
    async fn dispatch(&self, callback: &CardActionCallback) -> Result<(), String>;
}

/// Default no-op action dispatcher (callbacks are still recorded in `workspace_events` and streamed over WS).
#[derive(Debug, Default, Clone)]
pub struct NoopActionDispatcher;

#[async_trait]
impl ActionDispatcher for NoopActionDispatcher {
    async fn dispatch(&self, _callback: &CardActionCallback) -> Result<(), String> {
        Ok(())
    }
}

/// Builds the signed webhook header value (`sha256=<hex>`) for outbound `CardActionCallback` delivery.
pub fn sign_action_callback(secret: &[u8], payload_json: &[u8]) -> String {
    format!(
        "sha256={}",
        nyar_crypto::sign_hmac_sha256(secret, payload_json)
    )
}
