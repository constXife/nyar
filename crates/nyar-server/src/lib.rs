pub mod action;
pub mod auth;
pub mod blob;
pub mod bus;
pub mod gateway;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use nyar_core::{
    AttentionLevel, Channel, EntityId, LiveCard, Message, Permissions, SearchHit, Workspace,
};
use nyar_db::{
    CardStore, ChatStore, DbError, EventLogStore, InMemoryStore, SearchStore, SqliteStore,
    WorkspaceStore,
};
use nyar_pipeline::{DefaultTriageHook, Pipeline, TriageHook};
use nyar_protocol::{
    CardActionCallback, CreateChannelRequest, CreateWorkspaceRequest, ExecuteCardActionRequest,
    GatewayEvent, SendMessageRequest, UpsertCardRequest,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::action::{ActionDispatcher, NoopActionDispatcher};
use crate::auth::{AuthProvider, Authorizer, DefaultAuthorizer, DevAuthProvider};
use crate::blob::{BlobError, BlobMeta, BlobStorage, InMemoryBlobStorage, LocalFsBlobStorage};
use crate::bus::{EventBus, InMemoryEventBus, SequencedEvent};

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind_addr: SocketAddr,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 8080)),
        }
    }
}

/// Composable, object-safe service container for `nyar-server`.
/// Allows Cloud/EE distributions to swap individual seams (`auth`, `authorizer`, `blobs`,
/// `search`, `bus`, `triage`) without altering router signatures or forking core handlers.
#[derive(Clone)]
pub struct ServerServices {
    pub workspaces: Arc<dyn WorkspaceStore>,
    pub chat: Arc<dyn ChatStore>,
    pub cards: Arc<dyn CardStore>,
    pub events: Arc<dyn EventLogStore>,
    pub search: Arc<dyn SearchStore>,
    pub bus: Arc<dyn EventBus>,
    pub triage: Arc<dyn TriageHook>,
    pub auth: Arc<dyn AuthProvider>,
    pub authorizer: Arc<dyn Authorizer>,
    pub blobs: Arc<dyn BlobStorage>,
    pub actions: Arc<dyn ActionDispatcher>,
}

impl ServerServices {
    pub fn from_store<S>(store: Arc<S>) -> Self
    where
        S: WorkspaceStore + ChatStore + CardStore + EventLogStore + SearchStore + 'static,
    {
        Self {
            workspaces: store.clone(),
            chat: store.clone(),
            cards: store.clone(),
            events: store.clone(),
            search: store,
            bus: Arc::new(InMemoryEventBus::default()),
            triage: Arc::new(DefaultTriageHook),
            auth: Arc::new(DevAuthProvider),
            authorizer: Arc::new(DefaultAuthorizer),
            blobs: Arc::new(InMemoryBlobStorage::default()),
            actions: Arc::new(NoopActionDispatcher),
        }
    }

    pub fn with_triage(mut self, triage: Arc<dyn TriageHook>) -> Self {
        self.triage = triage;
        self
    }

    pub fn with_bus(mut self, bus: Arc<dyn EventBus>) -> Self {
        self.bus = bus;
        self
    }

    pub fn with_search(mut self, search: Arc<dyn SearchStore>) -> Self {
        self.search = search;
        self
    }

    pub fn with_auth(mut self, auth: Arc<dyn AuthProvider>) -> Self {
        self.auth = auth;
        self
    }

    pub fn with_authorizer(mut self, authorizer: Arc<dyn Authorizer>) -> Self {
        self.authorizer = authorizer;
        self
    }

    pub fn with_blobs(mut self, blobs: Arc<dyn BlobStorage>) -> Self {
        self.blobs = blobs;
        self
    }

    pub fn with_actions(mut self, actions: Arc<dyn ActionDispatcher>) -> Self {
        self.actions = actions;
        self
    }
}

#[derive(Clone)]
struct AppState {
    services: ServerServices,
    pipeline: Arc<Pipeline>,
}

impl AppState {
    async fn authorize(
        &self,
        headers: &HeaderMap,
        workspace_id: EntityId,
        required_perm: u64,
        channel_id: Option<EntityId>,
    ) -> Result<nyar_core::AuthContext, StatusCode> {
        let ctx = self
            .services
            .auth
            .authenticate(headers)
            .await
            .map_err(|_| StatusCode::UNAUTHORIZED)?;
        if !self
            .services
            .authorizer
            .authorize(&ctx, workspace_id, required_perm, channel_id)
            .await
        {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(ctx)
    }
}

#[derive(Serialize)]
struct UpsertCardResponse {
    card: LiveCard,
    attention: AttentionLevel,
}

#[derive(Deserialize)]
struct ListMessagesQuery {
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    50
}

/// Builds the Axum router from an object-safe `ServerServices` container.
pub fn router(services: ServerServices) -> Router {
    let pipeline = Arc::new(Pipeline::with_triage(
        services.cards.clone(),
        services.triage.clone(),
    ));
    let state = AppState { services, pipeline };

    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/gateway", get(ws_gateway))
        .route(
            "/v1/workspaces",
            get(list_workspaces).post(create_workspace),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels",
            get(list_channels).post(create_channel),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/messages",
            get(list_messages).post(send_message),
        )
        .route(
            "/v1/workspaces/{workspace_id}/cards",
            get(list_cards).post(upsert_card),
        )
        .route(
            "/v1/workspaces/{workspace_id}/cards/{entity_key}/actions",
            post(execute_card_action),
        )
        .route("/v1/workspaces/{workspace_id}/search", get(search_messages))
        .route("/v1/workspaces/{workspace_id}/blobs", post(upload_blob))
        .route(
            "/v1/workspaces/{workspace_id}/blobs/{sha256}",
            get(download_blob),
        )
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn ws_gateway(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    let bus = state.services.bus.clone();
    let events = state.services.events.clone();
    ws.on_upgrade(move |socket| gateway::handle_socket(socket, bus, events))
}

async fn list_workspaces(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<Vec<Workspace>>, StatusCode> {
    let _ = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    state
        .services
        .workspaces
        .list_workspaces()
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn create_workspace(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(req): Json<CreateWorkspaceRequest>,
) -> Result<(StatusCode, Json<Workspace>), StatusCode> {
    let _ = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let ws = Workspace {
        id: EntityId::now(),
        slug: req.slug,
        name: req.name,
        created_at: Utc::now(),
    };
    state
        .services
        .workspaces
        .create_workspace(ws)
        .await
        .map(|w| (StatusCode::CREATED, Json(w)))
        .map_err(|err| match err {
            DbError::Conflict(_) => StatusCode::CONFLICT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        })
}

async fn list_channels(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<Vec<Channel>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    state
        .services
        .chat
        .list_channels(ws_id)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn create_channel(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<CreateChannelRequest>,
) -> Result<(StatusCode, Json<Channel>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_CHANNELS, None)
        .await?;
    let channel = Channel {
        id: EntityId::now(),
        workspace_id: ws_id,
        name: req.name,
        kind: req.kind,
        encrypted: req.encrypted,
        created_at: Utc::now(),
    };
    state
        .services
        .chat
        .create_channel(channel)
        .await
        .map(|ch| (StatusCode::CREATED, Json(ch)))
        .map_err(|err| match err {
            DbError::Conflict(_) => StatusCode::CONFLICT,
            DbError::NotFound(_) => StatusCode::NOT_FOUND,
            DbError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        })
}

async fn list_messages(
    headers: HeaderMap,
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ListMessagesQuery>,
    State(state): State<AppState>,
) -> Result<Json<Vec<Message>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, Some(ch_id))
        .await?;
    state
        .services
        .chat
        .list_messages(ws_id, ch_id, query.limit.clamp(1, 200))
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn send_message(
    headers: HeaderMap,
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(req): Json<SendMessageRequest>,
) -> Result<(StatusCode, Json<Message>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    state
        .authorize(&headers, ws_id, Permissions::SEND_MESSAGES, Some(ch_id))
        .await?;

    let msg = Message {
        id: EntityId::now(),
        workspace_id: ws_id,
        channel_id: ch_id,
        thread_id: req.thread_id,
        author: req.author,
        content: req.content,
        client_nonce: req.client_nonce,
        created_at: Utc::now(),
    };
    let saved = state
        .services
        .chat
        .append_message(msg)
        .await
        .map_err(|err| match err {
            DbError::NotFound(_) => StatusCode::NOT_FOUND,
            DbError::Conflict(_) => StatusCode::CONFLICT,
            DbError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        })?;

    let payload = GatewayEvent::MessageCreated {
        message: saved.clone(),
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "message_created", payload_json)
            .await
    {
        state
            .services
            .bus
            .publish(SequencedEvent {
                workspace_id: ws_id,
                seq: rec.seq,
                payload,
            })
            .await;
    }

    Ok((StatusCode::CREATED, Json(saved)))
}

async fn list_cards(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<Vec<LiveCard>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    state
        .services
        .cards
        .list_cards(ws_id)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn upsert_card(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<UpsertCardRequest>,
) -> Result<Json<UpsertCardResponse>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(
            &headers,
            ws_id,
            Permissions::UPSERT_CARDS,
            Some(req.channel_id),
        )
        .await?;

    let (card, decision) = state
        .pipeline
        .upsert_card(ws_id, req)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let payload = GatewayEvent::CardUpserted {
        card: card.clone(),
        attention: decision.attention,
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "card_upserted", payload_json)
            .await
    {
        state
            .services
            .bus
            .publish(SequencedEvent {
                workspace_id: ws_id,
                seq: rec.seq,
                payload,
            })
            .await;
    }

    Ok(Json(UpsertCardResponse {
        card,
        attention: decision.attention,
    }))
}

async fn execute_card_action(
    headers: HeaderMap,
    Path((workspace_id, entity_key)): Path<(Uuid, String)>,
    State(state): State<AppState>,
    Json(req): Json<ExecuteCardActionRequest>,
) -> Result<Json<CardActionCallback>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let card = state
        .services
        .cards
        .get_card_by_key(ws_id, &entity_key)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;

    let ctx = state
        .authorize(
            &headers,
            ws_id,
            Permissions::EXECUTE_CARD_ACTIONS,
            Some(card.channel_id),
        )
        .await?;

    if card.version != req.expected_version {
        return Err(StatusCode::CONFLICT);
    }

    if !card.actions.iter().any(|a| a.id == req.action_id) {
        return Err(StatusCode::BAD_REQUEST);
    }

    let callback = CardActionCallback {
        workspace_id: ws_id,
        channel_id: card.channel_id,
        entity_key: card.entity_key,
        card_version: card.version,
        action_id: req.action_id,
        execution_id: req
            .execution_id
            .unwrap_or_else(|| EntityId::now().to_string()),
        actor: ctx.actor,
        executed_at: Utc::now(),
    };

    state
        .services
        .actions
        .dispatch(&callback)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;

    let payload = GatewayEvent::CardActionExecuted {
        callback: callback.clone(),
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "card_action_executed", payload_json)
            .await
    {
        state
            .services
            .bus
            .publish(SequencedEvent {
                workspace_id: ws_id,
                seq: rec.seq,
                payload,
            })
            .await;
    }

    Ok(Json(callback))
}

async fn search_messages(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    Query(query): Query<SearchQuery>,
    State(state): State<AppState>,
) -> Result<Json<Vec<SearchHit>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    state
        .services
        .search
        .search_messages(ws_id, &query.q, query.limit.clamp(1, 100))
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn upload_blob(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<(StatusCode, Json<BlobMeta>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::UPLOAD_BLOBS, None)
        .await?;
    state
        .services
        .blobs
        .put(ws_id, body.to_vec())
        .await
        .map(|meta| (StatusCode::CREATED, Json(meta)))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn download_blob(
    headers: HeaderMap,
    Path((workspace_id, sha256)): Path<(Uuid, String)>,
    State(state): State<AppState>,
) -> Result<Bytes, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    match state.services.blobs.get(ws_id, &sha256).await {
        Ok(Some(bytes)) => Ok(Bytes::from(bytes)),
        Ok(None) => Err(StatusCode::NOT_FOUND),
        Err(BlobError::InvalidDigest) => Err(StatusCode::BAD_REQUEST),
        Err(BlobError::Io(_)) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

pub async fn run_default(config: ServerConfig) -> std::io::Result<()> {
    let services = if std::env::var("NYAR_DEMO").is_ok_and(|v| v == "1" || v == "true") {
        let store = Arc::new(InMemoryStore::with_demo_data());
        tracing::info!("loaded in-memory demo dataset (NYAR_DEMO=1)");
        ServerServices::from_store(store)
    } else {
        let db_url = std::env::var("NYAR_DB_URL")
            .unwrap_or_else(|_| "sqlite://nyar.db?mode=rwc".to_string());
        let blobs_dir =
            std::env::var("NYAR_BLOBS_DIR").unwrap_or_else(|_| "./data/blobs".to_string());
        let store = Arc::new(
            SqliteStore::connect(&db_url)
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))?,
        );
        let ws_id = store
            .ensure_default_workspace()
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        tracing::info!(%db_url, %blobs_dir, %ws_id, "connected SQLite store and LocalFsBlobStorage");
        ServerServices::from_store(store).with_blobs(Arc::new(LocalFsBlobStorage::new(blobs_dir)))
    };

    let app = router(services);
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, "nyar-server listening");
    axum::serve(listener, app).await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use futures_util::{SinkExt, StreamExt};
    use nyar_core::{ActorRef, AttentionLevel, AuthContext, CardStatus, MessageContent};
    use nyar_protocol::{ClientFrame, GatewayEvent, ServerFrame};
    use tokio_tungstenite::connect_async;

    use super::*;
    use crate::auth::StaticTokenAuthProvider;

    #[tokio::test]
    async fn chat_and_live_card_stream_over_gateway() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let workspace_id = store.ensure_default_workspace().await.unwrap();
        let channels = store.list_channels(workspace_id).await.unwrap();
        let general_id = channels[0].id;

        let app = router(ServerServices::from_store(store));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let (mut ws, _) = connect_async(format!("ws://{addr}/v1/gateway"))
            .await
            .expect("connect gateway");

        let ready_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let ready: ServerFrame = serde_json::from_str(&ready_text).unwrap();
        assert!(matches!(ready, ServerFrame::Ready { .. }));

        let http = reqwest::Client::new();

        // Send a message with client_nonce
        let resp = http
            .post(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/channels/{general_id}/messages"
            ))
            .json(&SendMessageRequest {
                author: ActorRef::ephemeral_user("alice"),
                content: MessageContent::plaintext("deploying payments v1.42"),
                thread_id: None,
                client_nonce: Some("nonce-42".into()),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        let msg_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let msg_frame: ServerFrame = serde_json::from_str(&msg_text).unwrap();
        assert!(matches!(
            msg_frame,
            ServerFrame::Event {
                seq: 1,
                payload: GatewayEvent::MessageCreated { .. },
                ..
            }
        ));

        // Upsert a failed LiveCard -> WakeUp attention
        let resp = http
            .post(format!("http://{addr}/v1/workspaces/{workspace_id}/cards"))
            .json(&UpsertCardRequest {
                entity_key: "deploy:payments:v1.42".into(),
                channel_id: general_id,
                title: "Payments v1.42".into(),
                status: CardStatus::Failed,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: true,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let card_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let card_frame: ServerFrame = serde_json::from_str(&card_text).unwrap();
        assert!(matches!(
            card_frame,
            ServerFrame::Event {
                seq: 2,
                payload: GatewayEvent::CardUpserted {
                    attention: AttentionLevel::WakeUp,
                    ..
                },
                ..
            }
        ));

        // Verify FTS search endpoint works end-to-end
        let hits: Vec<SearchHit> = http
            .get(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/search?q=payments"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);

        // Verify Blob upload + download roundtrip
        let blob_meta: BlobMeta = http
            .post(format!("http://{addr}/v1/workspaces/{workspace_id}/blobs"))
            .body(b"grafana-screenshot-bytes".to_vec())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let fetched = http
            .get(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/blobs/{}",
                blob_meta.sha256
            ))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(fetched.as_ref(), b"grafana-screenshot-bytes");

        // Verify Gateway RESUME replays events from SQLite event_log
        let (mut ws2, _) = connect_async(format!("ws://{addr}/v1/gateway"))
            .await
            .expect("connect gateway 2");
        let _ = ws2.next().await.unwrap().unwrap(); // Ready
        ws2.send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::to_string(&ClientFrame::Resume {
                session_id: "s1".into(),
                workspace_id: Some(workspace_id),
                last_seq: 1,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let replayed_text = ws2.next().await.unwrap().unwrap().into_text().unwrap();
        let replayed: ServerFrame = serde_json::from_str(&replayed_text).unwrap();
        assert!(matches!(
            replayed,
            ServerFrame::Event {
                seq: 2,
                payload: GatewayEvent::CardUpserted { .. },
                ..
            }
        ));
    }

    #[tokio::test]
    async fn enforces_auth_401_and_narrowed_token_403() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_id = store.ensure_default_workspace().await.unwrap();
        let ch_id = store.list_channels(ws_id).await.unwrap()[0].id;

        let mut tokens = HashMap::new();
        tokens.insert(
            "cards-only-token".to_string(),
            AuthContext {
                actor: ActorRef::App {
                    app_id: EntityId::now(),
                    installation_id: EntityId::now(),
                    name: "ci-bot".into(),
                    delegated_by: None,
                },
                workspace_id: Some(ws_id),
                role_ids: vec![],
                token_scopes: Some(Permissions::UPSERT_CARDS),
                allowed_channels: Some(vec![ch_id]),
            },
        );

        let services = ServerServices::from_store(store)
            .with_auth(Arc::new(StaticTokenAuthProvider::new(tokens)));
        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        // Missing token -> 401
        let unauth = http
            .get(format!("http://{addr}/v1/workspaces/{ws_id}/channels"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Narrowed App token cannot send messages -> 403
        let forbidden = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{ch_id}/messages"
            ))
            .bearer_auth("cards-only-token")
            .json(&SendMessageRequest {
                author: ActorRef::ephemeral_user("ci-bot"),
                content: MessageContent::plaintext("should fail"),
                thread_id: None,
                client_nonce: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

        // Same narrowed App token CAN upsert a LiveCard -> 200
        let ok = http
            .post(format!("http://{addr}/v1/workspaces/{ws_id}/cards"))
            .bearer_auth("cards-only-token")
            .json(&UpsertCardRequest {
                entity_key: "deploy:ci:1".into(),
                channel_id: ch_id,
                title: "CI Build".into(),
                status: CardStatus::Running,
                phases: vec![],
                metrics: vec![],
                actions: vec![nyar_core::CardAction {
                    id: "rollback".into(),
                    label: "Rollback".into(),
                    require_confirm: true,
                    required_role: None,
                }],
                pinned: false,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn card_action_enforces_cas_version_and_emits_callback() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_id = store.ensure_default_workspace().await.unwrap();
        let ch_id = store.list_channels(ws_id).await.unwrap()[0].id;

        let app = router(ServerServices::from_store(store));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();
        http.post(format!("http://{addr}/v1/workspaces/{ws_id}/cards"))
            .json(&UpsertCardRequest {
                entity_key: "home:kitchen:leak".into(),
                channel_id: ch_id,
                title: "Kitchen Leak Sensor".into(),
                status: CardStatus::Failed,
                phases: vec![],
                metrics: vec![],
                actions: vec![nyar_core::CardAction {
                    id: "shutoff_valve".into(),
                    label: "Shut Off Valve".into(),
                    require_confirm: true,
                    required_role: None,
                }],
                pinned: true,
            })
            .send()
            .await
            .unwrap();

        // Stale expected_version -> 409 CONFLICT
        let stale = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/cards/home:kitchen:leak/actions"
            ))
            .json(&ExecuteCardActionRequest {
                action_id: "shutoff_valve".into(),
                expected_version: 99,
                execution_id: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);

        // Matching expected_version -> 200 OK with CardActionCallback
        let ok = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/cards/home:kitchen:leak/actions"
            ))
            .json(&ExecuteCardActionRequest {
                action_id: "shutoff_valve".into(),
                expected_version: 1,
                execution_id: Some("exec-1".into()),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let cb: CardActionCallback = ok.json().await.unwrap();
        assert_eq!(cb.action_id, "shutoff_valve");
        assert_eq!(cb.execution_id, "exec-1");
    }
}
