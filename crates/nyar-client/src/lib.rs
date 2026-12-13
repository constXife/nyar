use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
pub use nyar_core::WorkspaceMemberInfo;
use nyar_core::{Channel, EntityId, LiveCard, Message, SearchPage, SearchSort, User, Workspace};
use nyar_protocol::{
    CardActionCallback, ClientFrame, CreateChannelRequest, CreateWorkspaceRequest,
    EditMessageRequest, ExecuteCardActionRequest, GatewayEvent, ReactionSummary,
    SendMessageRequest, ServerFrame, ToggleReactionRequest, UpdateMemberProfileRequest,
    UpdatePresenceRequest, UpsertCardRequest,
};
pub use nyar_protocol::{PresenceState, UserPresence};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("not found: {0}")]
    NotFound(String),
}

impl ClientError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Http(err) if err.status() == Some(reqwest::StatusCode::UNAUTHORIZED))
    }

    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Self::Http(err) if err.status() == Some(reqwest::StatusCode::TOO_MANY_REQUESTS))
    }

    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Http(err) if err.status() == Some(reqwest::StatusCode::CONFLICT))
    }

    pub fn is_forbidden(&self) -> bool {
        matches!(self, Self::Http(err) if err.status() == Some(reqwest::StatusCode::FORBIDDEN))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthProvidersInfo {
    pub local: bool,
    pub registration: String,
    pub oidc_provider_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthSessionResponse {
    pub user: User,
    pub access_token: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcStartInfo {
    pub authorize_url: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: EntityId,
    pub device_name: Option<String>,
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
    pub location: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub is_current: bool,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum GatewayUpdate {
    Connected {
        session_id: String,
    },
    Event(GatewayEvent),
    ResyncRequired {
        workspace_id: EntityId,
        reason: String,
    },
    Disconnected(String),
}

/// Shared Rust network client for all native apps (COSMIC, Apple, CLI).
#[derive(Debug, Clone)]
pub struct NyarClient {
    base_url: String,
    token: Option<String>,
    device_name: Option<String>,
    http: reqwest::Client,
}

impl NyarClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            base_url,
            token: None,
            device_name: None,
            http: reqwest::Client::new(),
        }
    }

    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    pub fn with_device_name(mut self, device_name: impl Into<String>) -> Self {
        self.device_name = Some(device_name.into());
        self
    }

    fn auth(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(ref tok) = self.token {
            req = req.bearer_auth(tok);
        }
        if let Some(ref dev) = self.device_name {
            req = req.header("x-nyar-device", dev);
        }
        req
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub async fn auth_providers(&self) -> Result<AuthProvidersInfo, ClientError> {
        let resp = self
            .http
            .get(format!("{}/v1/auth/providers", self.base_url))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn login_local(
        &self,
        handle: &str,
        password: &str,
    ) -> Result<AuthSessionResponse, ClientError> {
        let resp = self
            .auth(self.http.post(format!("{}/v1/auth/login", self.base_url)))
            .json(&serde_json::json!({
                "handle": handle,
                "password": password,
                "device_name": self.device_name,
            }))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn register_local(
        &self,
        handle: &str,
        display_name: Option<&str>,
        password: &str,
        invite_code: Option<&str>,
    ) -> Result<AuthSessionResponse, ClientError> {
        let resp = self
            .auth(
                self.http
                    .post(format!("{}/v1/auth/register", self.base_url)),
            )
            .json(&serde_json::json!({
                "handle": handle,
                "display_name": display_name,
                "password": password,
                "invite_code": invite_code,
                "device_name": self.device_name,
            }))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn oidc_start(&self) -> Result<OidcStartInfo, ClientError> {
        self.oidc_start_with_port(None).await
    }

    pub async fn oidc_start_with_port(
        &self,
        desktop_port: Option<u16>,
    ) -> Result<OidcStartInfo, ClientError> {
        let mut req = self
            .http
            .get(format!("{}/v1/auth/oidc/start", self.base_url));
        if let Some(port) = desktop_port {
            req = req.query(&[("desktop_port", port.to_string())]);
        }
        let resp = req.send().await?.error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn logout(&self) -> Result<(), ClientError> {
        let _ = self
            .auth(self.http.post(format!("{}/v1/auth/logout", self.base_url)))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionInfo>, ClientError> {
        let resp = self
            .auth(self.http.get(format!("{}/v1/auth/sessions", self.base_url)))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn revoke_session(&self, session_id: EntityId) -> Result<(), ClientError> {
        let _ = self
            .auth(
                self.http
                    .delete(format!("{}/v1/auth/sessions/{session_id}", self.base_url)),
            )
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn revoke_other_sessions(&self) -> Result<u64, ClientError> {
        let resp = self
            .auth(
                self.http
                    .delete(format!("{}/v1/auth/sessions", self.base_url)),
            )
            .send()
            .await?
            .error_for_status()?;
        let body: serde_json::Value = resp.json().await?;
        Ok(body.get("revoked").and_then(|v| v.as_u64()).unwrap_or(0))
    }

    pub fn gateway_ws_url(&self) -> String {
        let ws_base = self
            .base_url
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        format!("{ws_base}/v1/gateway")
    }

    pub async fn list_workspaces(&self) -> Result<Vec<Workspace>, ClientError> {
        let resp = self
            .auth(self.http.get(format!("{}/v1/workspaces", self.base_url)))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn create_workspace(
        &self,
        req: CreateWorkspaceRequest,
    ) -> Result<Workspace, ClientError> {
        let resp = self
            .auth(self.http.post(format!("{}/v1/workspaces", self.base_url)))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn list_members(
        &self,
        workspace_id: EntityId,
    ) -> Result<Vec<WorkspaceMemberInfo>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/members",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn add_member_by_handle(
        &self,
        workspace_id: EntityId,
        handle: &str,
    ) -> Result<(), ClientError> {
        let _ = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/members",
                self.base_url
            )))
            .json(&serde_json::json!({ "handle": handle }))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn update_my_workspace_profile(
        &self,
        workspace_id: EntityId,
        req: UpdateMemberProfileRequest,
    ) -> Result<WorkspaceMemberInfo, ClientError> {
        let resp = self
            .auth(self.http.patch(format!(
                "{}/v1/workspaces/{workspace_id}/members/me/profile",
                self.base_url
            )))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn open_dm(
        &self,
        workspace_id: EntityId,
        target_handle: &str,
    ) -> Result<Channel, ClientError> {
        let resp = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/dms",
                self.base_url
            )))
            .json(&serde_json::json!({ "target_handle": target_handle }))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn list_channels(&self, workspace_id: EntityId) -> Result<Vec<Channel>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/channels",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn create_channel(
        &self,
        workspace_id: EntityId,
        req: CreateChannelRequest,
    ) -> Result<Channel, ClientError> {
        let resp = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/channels",
                self.base_url
            )))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn delete_channel(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<(), ClientError> {
        let _ = self
            .auth(self.http.delete(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn list_messages(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/messages?limit={limit}",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn list_messages_around(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        around_message_id: EntityId,
        limit: usize,
    ) -> Result<Vec<Message>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/messages?limit={limit}&around={around_message_id}",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn send_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        req: SendMessageRequest,
    ) -> Result<Message, ClientError> {
        let resp = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/messages",
                self.base_url
            )))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn edit_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        req: EditMessageRequest,
    ) -> Result<Message, ClientError> {
        let resp = self
            .auth(self.http.patch(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/messages/{message_id}",
                self.base_url
            )))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn delete_message(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
    ) -> Result<(), ClientError> {
        let _ = self
            .auth(self.http.delete(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/messages/{message_id}",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn list_channel_reactions(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<Vec<ReactionSummary>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/reactions",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn toggle_reaction(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        message_id: EntityId,
        emoji: impl Into<String>,
    ) -> Result<bool, ClientError> {
        let resp = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/messages/{message_id}/reactions",
                self.base_url
            )))
            .json(&ToggleReactionRequest {
                emoji: emoji.into(),
            })
            .send()
            .await?
            .error_for_status()?;
        let body: serde_json::Value = resp.json().await?;
        Ok(body.get("added").and_then(|v| v.as_bool()).unwrap_or(false))
    }

    pub async fn upload_attachment(
        &self,
        workspace_id: EntityId,
        channel_id: Option<EntityId>,
        filename: impl Into<String>,
        mime_type: impl Into<String>,
        bytes: Vec<u8>,
        encrypted: bool,
    ) -> Result<nyar_core::Attachment, ClientError> {
        let sha256 = nyar_crypto::sha256_hex(&bytes);
        let size_bytes = bytes.len() as u64;
        let init: nyar_protocol::InitUploadResponse = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/blobs/init",
                self.base_url
            )))
            .json(&nyar_protocol::InitUploadRequest {
                filename: filename.into(),
                mime_type: mime_type.into(),
                size_bytes,
                sha256,
                channel_id,
                encrypted,
            })
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        if init.already_exists {
            return Ok(init.attachment);
        }

        let Some(upload_url) = init.upload_url else {
            return Ok(init.attachment);
        };

        let mut put_req = if upload_url.starts_with('/') {
            self.auth(self.http.put(format!("{}{upload_url}", self.base_url)))
        } else {
            // Direct presigned S3/CDN URL: never forward the nyar bearer token to external origins.
            self.http.put(upload_url)
        };
        for (k, v) in init.headers {
            put_req = put_req.header(k, v);
        }
        put_req.body(bytes).send().await?.error_for_status()?;

        let completed: nyar_core::Attachment = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/blobs/{}/complete",
                self.base_url, init.attachment.id
            )))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(completed)
    }

    pub async fn upload_blob(
        &self,
        workspace_id: EntityId,
        bytes: Vec<u8>,
    ) -> Result<String, ClientError> {
        let att = self
            .upload_attachment(
                workspace_id,
                None,
                "attachment.bin",
                "application/octet-stream",
                bytes,
                false,
            )
            .await?;
        Ok(att.sha256)
    }

    pub async fn search_attachments(
        &self,
        workspace_id: EntityId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<nyar_core::Attachment>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/attachments",
                self.base_url
            )))
            .query(&[("q", query), ("limit", &limit.to_string())])
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn list_read_cursors(
        &self,
        workspace_id: EntityId,
    ) -> Result<Vec<nyar_core::ReadCursor>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/read-cursors",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn mark_channel_read(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
        last_read_seq: u64,
    ) -> Result<nyar_core::ReadCursor, ClientError> {
        let resp = self
            .auth(self.http.put(format!(
                "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/read-cursor",
                self.base_url
            )))
            .json(&serde_json::json!({ "last_read_seq": last_read_seq }))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn download_blob(
        &self,
        workspace_id: EntityId,
        sha256: &str,
    ) -> Result<Vec<u8>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/blobs/{sha256}",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn download_attachment(
        &self,
        workspace_id: EntityId,
        attachment_id: EntityId,
    ) -> Result<Vec<u8>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/attachments/{attachment_id}/download",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn list_cards(&self, workspace_id: EntityId) -> Result<Vec<LiveCard>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/cards",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn upsert_card(
        &self,
        workspace_id: EntityId,
        req: UpsertCardRequest,
    ) -> Result<serde_json::Value, ClientError> {
        let resp = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/cards",
                self.base_url
            )))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn execute_card_action(
        &self,
        workspace_id: EntityId,
        entity_key: &str,
        req: ExecuteCardActionRequest,
    ) -> Result<CardActionCallback, ClientError> {
        let resp = self
            .auth(self.http.post(format!(
                "{}/v1/workspaces/{workspace_id}/cards/{entity_key}/actions",
                self.base_url
            )))
            .json(&req)
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn list_presence(
        &self,
        workspace_id: EntityId,
    ) -> Result<Vec<UserPresence>, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/presence",
                self.base_url
            )))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn update_presence(
        &self,
        workspace_id: EntityId,
        status: PresenceState,
    ) -> Result<(), ClientError> {
        self.auth(self.http.put(format!(
            "{}/v1/workspaces/{workspace_id}/presence",
            self.base_url
        )))
        .json(&UpdatePresenceRequest { status })
        .send()
        .await?
        .error_for_status()?;
        Ok(())
    }

    pub async fn send_typing(
        &self,
        workspace_id: EntityId,
        channel_id: EntityId,
    ) -> Result<(), ClientError> {
        self.auth(self.http.post(format!(
            "{}/v1/workspaces/{workspace_id}/channels/{channel_id}/typing",
            self.base_url
        )))
        .send()
        .await?
        .error_for_status()?;
        Ok(())
    }

    pub async fn search(
        &self,
        workspace_id: EntityId,
        query: &str,
        sort: SearchSort,
        limit: usize,
        offset: usize,
    ) -> Result<SearchPage, ClientError> {
        let resp = self
            .auth(self.http.get(format!(
                "{}/v1/workspaces/{workspace_id}/search",
                self.base_url
            )))
            .query(&[
                ("q", query),
                ("sort", sort.as_str()),
                ("limit", &limit.to_string()),
                ("offset", &offset.to_string()),
            ])
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.json().await?)
    }

    /// Runs a resilient Gateway WebSocket loop with per-workspace `RESUME` on reconnect,
    /// exponential backoff with randomized jitter (to prevent thundering-herd `RESUME` storms),
    /// pushing live updates into `tx` until the receiver is dropped.
    pub async fn run_gateway_loop(&self, tx: mpsc::Sender<GatewayUpdate>) {
        let ws_url = self.gateway_ws_url();
        let mut session_id: Option<String> = None;
        let mut last_seq_by_ws: HashMap<EntityId, u64> = HashMap::new();
        let mut reconnect_attempt: u32 = 0;

        loop {
            if tx.is_closed() {
                break;
            }

            let ws_req = match ws_url.as_str().into_client_request() {
                Ok(mut req) => {
                    if let Some(ref tok) = self.token
                        && let Ok(val) = format!("Bearer {tok}").parse()
                    {
                        req.headers_mut().insert("authorization", val);
                    }
                    req
                }
                Err(err) => {
                    let _ = tx.send(GatewayUpdate::Disconnected(err.to_string())).await;
                    let delay = reconnect_backoff_with_jitter(reconnect_attempt);
                    reconnect_attempt = reconnect_attempt.saturating_add(1);
                    tokio::time::sleep(delay).await;
                    continue;
                }
            };

            match connect_async(ws_req).await {
                Ok((ws, _)) => {
                    let (mut writer, mut reader) = ws.split();

                    if let Some(prev_session) = &session_id {
                        for (&ws_id, &last_seq) in &last_seq_by_ws {
                            if last_seq > 0 {
                                let resume = ClientFrame::Resume {
                                    session_id: prev_session.clone(),
                                    workspace_id: Some(ws_id),
                                    last_seq,
                                };
                                if let Ok(text) = serde_json::to_string(&resume) {
                                    let _ = writer.send(WsMessage::Text(text.into())).await;
                                }
                            }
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
                                        reconnect_attempt = 0;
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
                                    ServerFrame::Event {
                                        workspace_id,
                                        seq,
                                        payload,
                                    } => {
                                        if seq > 0 {
                                            let entry =
                                                last_seq_by_ws.entry(workspace_id).or_insert(0);
                                            *entry = (*entry).max(seq);
                                        }
                                        if tx.send(GatewayUpdate::Event(payload)).await.is_err() {
                                            return;
                                        }
                                    }
                                    ServerFrame::ResyncRequired {
                                        workspace_id,
                                        reason,
                                    } => {
                                        if tx
                                            .send(GatewayUpdate::ResyncRequired {
                                                workspace_id,
                                                reason,
                                            })
                                            .await
                                            .is_err()
                                        {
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

            let delay = reconnect_backoff_with_jitter(reconnect_attempt);
            reconnect_attempt = reconnect_attempt.saturating_add(1);
            tokio::time::sleep(delay).await;
        }
    }
}

/// Computes an exponential backoff duration (`1s..=30s`) perturbed by ±50% jitter using
/// per-call OS/process entropy so mass reconnects after a server drain spread smoothly.
pub fn reconnect_backoff_with_jitter(attempt: u32) -> Duration {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let base_ms: u64 = 1_000u64.saturating_mul(1u64 << attempt.min(5)).min(30_000);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(attempt);
    let rand = hasher.finish();
    // Spread across [0.5 * base_ms, 1.5 * base_ms]
    let min_ms = base_ms / 2;
    let span = base_ms.max(1);
    Duration::from_millis(min_ms + (rand % span))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_backoff_grows_and_caps_within_jitter_bounds() {
        let d0 = reconnect_backoff_with_jitter(0);
        assert!(d0 >= Duration::from_millis(500) && d0 <= Duration::from_millis(1_500));

        let d3 = reconnect_backoff_with_jitter(3);
        assert!(d3 >= Duration::from_millis(4_000) && d3 <= Duration::from_millis(12_000));

        let d20 = reconnect_backoff_with_jitter(20);
        assert!(d20 >= Duration::from_millis(15_000) && d20 <= Duration::from_millis(45_000));
    }
}
