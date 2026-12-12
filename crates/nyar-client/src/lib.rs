use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nyar_core::{Channel, EntityId, LiveCard, Message};
use nyar_protocol::{
    ClientFrame, CreateChannelRequest, GatewayEvent, SendMessageRequest, ServerFrame,
    UpsertCardRequest,
};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("not found: {0}")]
    NotFound(String),
}

#[derive(Debug, Clone)]
pub enum GatewayUpdate {
    Connected { session_id: String },
    Event(GatewayEvent),
    Disconnected(String),
}

/// Shared Rust network client for all native apps (COSMIC, Apple, CLI).
#[derive(Debug, Clone)]
pub struct NyarClient {
    base_url: String,
    http: reqwest::Client,
}

impl NyarClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            base_url,
            http: reqwest::Client::new(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn gateway_ws_url(&self) -> String {
        let ws_base = self
            .base_url
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        format!("{ws_base}/v1/gateway")
    }

    pub async fn list_channels(&self) -> Result<Vec<Channel>, ClientError> {
        let resp = self
            .http
            .get(format!("{}/v1/channels", self.base_url))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn create_channel(&self, req: CreateChannelRequest) -> Result<Channel, ClientError> {
        let resp = self
            .http
            .post(format!("{}/v1/channels", self.base_url))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn list_messages(
        &self,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, ClientError> {
        let resp = self
            .http
            .get(format!(
                "{}/v1/channels/{channel_id}/messages?limit={limit}",
                self.base_url
            ))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn send_message(
        &self,
        channel_id: EntityId,
        req: SendMessageRequest,
    ) -> Result<Message, ClientError> {
        let resp = self
            .http
            .post(format!(
                "{}/v1/channels/{channel_id}/messages",
                self.base_url
            ))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn list_cards(&self) -> Result<Vec<LiveCard>, ClientError> {
        let resp = self
            .http
            .get(format!("{}/v1/cards", self.base_url))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn upsert_card(
        &self,
        req: UpsertCardRequest,
    ) -> Result<serde_json::Value, ClientError> {
        let resp = self
            .http
            .post(format!("{}/v1/cards", self.base_url))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    /// Runs a resilient Gateway WebSocket loop with `RESUME` on reconnect,
    /// pushing live updates into `tx` until the receiver is dropped.
    pub async fn run_gateway_loop(&self, tx: mpsc::Sender<GatewayUpdate>) {
        let ws_url = self.gateway_ws_url();
        let mut session_id: Option<String> = None;
        let mut last_seq: u64 = 0;

        loop {
            if tx.is_closed() {
                break;
            }

            match connect_async(&ws_url).await {
                Ok((ws, _)) => {
                    let (mut writer, mut reader) = ws.split();

                    // If we had a previous session, replay missed events via RESUME.
                    if let Some(prev_session) = &session_id
                        && last_seq > 0
                    {
                        let resume = ClientFrame::Resume {
                            session_id: prev_session.clone(),
                            last_seq,
                        };
                        if let Ok(text) = serde_json::to_string(&resume) {
                            let _ = writer.send(WsMessage::Text(text.into())).await;
                        }
                    }

                    while let Some(item) = reader.next().await {
                        match item {
                            Ok(WsMessage::Text(text)) => {
                                let Ok(frame) = serde_json::from_str::<ServerFrame>(&text) else {
                                    continue;
                                };
                                match frame {
                                    ServerFrame::Ready {
                                        session_id: new_session,
                                    } => {
                                        session_id = Some(new_session.clone());
                                        if tx
                                            .send(GatewayUpdate::Connected {
                                                session_id: new_session,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    ServerFrame::Event { seq, payload } => {
                                        last_seq = last_seq.max(seq);
                                        if tx.send(GatewayUpdate::Event(payload)).await.is_err() {
                                            return;
                                        }
                                    }
                                    ServerFrame::StreamDelta { .. } | ServerFrame::Pong => {}
                                }
                            }
                            Ok(WsMessage::Close(_)) => break,
                            Err(err) => {
                                let _ = tx.send(GatewayUpdate::Disconnected(err.to_string())).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                Err(err) => {
                    if tx
                        .send(GatewayUpdate::Disconnected(err.to_string()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }

            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}
