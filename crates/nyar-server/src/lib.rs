pub mod bus;
pub mod gateway;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use nyar_core::{AttentionLevel, Channel, EntityId, LiveCard, Message, SearchHit, Workspace};
use nyar_db::{
    CardStore, ChatStore, DbError, EventLogStore, InMemoryStore, SearchStore, SqliteStore,
    WorkspaceStore,
};
use nyar_pipeline::{DefaultTriageHook, Pipeline, TriageHook};
use nyar_protocol::{
    CreateChannelRequest, CreateWorkspaceRequest, GatewayEvent, SendMessageRequest,
    UpsertCardRequest,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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
/// Allows Cloud/EE distributions to swap individual seams (`search`, `bus`, `triage`, etc.)
/// without altering router signatures or forking core handlers.
#[derive(Clone)]
pub struct ServerServices {
    pub workspaces: Arc<dyn WorkspaceStore>,
    pub chat: Arc<dyn ChatStore>,
    pub cards: Arc<dyn CardStore>,
    pub events: Arc<dyn EventLogStore>,
    pub search: Arc<dyn SearchStore>,
    pub bus: Arc<dyn EventBus>,
    pub triage: Arc<dyn TriageHook>,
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
}

#[derive(Clone)]
struct AppState {
    services: ServerServices,
    pipeline: Arc<Pipeline>,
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
        .route("/v1/workspaces/{workspace_id}/search", get(search_messages))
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
    State(state): State<AppState>,
) -> Result<Json<Vec<Workspace>>, StatusCode> {
    state
        .services
        .workspaces
        .list_workspaces()
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn create_workspace(
    State(state): State<AppState>,
    Json(req): Json<CreateWorkspaceRequest>,
) -> Result<(StatusCode, Json<Workspace>), StatusCode> {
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
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<Vec<Channel>>, StatusCode> {
    state
        .services
        .chat
        .list_channels(EntityId::from_uuid(workspace_id))
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn create_channel(
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<CreateChannelRequest>,
) -> Result<(StatusCode, Json<Channel>), StatusCode> {
    let channel = Channel {
        id: EntityId::now(),
        workspace_id: EntityId::from_uuid(workspace_id),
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
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ListMessagesQuery>,
    State(state): State<AppState>,
) -> Result<Json<Vec<Message>>, StatusCode> {
    state
        .services
        .chat
        .list_messages(
            EntityId::from_uuid(workspace_id),
            EntityId::from_uuid(channel_id),
            query.limit.clamp(1, 200),
        )
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn send_message(
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(req): Json<SendMessageRequest>,
) -> Result<(StatusCode, Json<Message>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let msg = Message {
        id: EntityId::now(),
        workspace_id: ws_id,
        channel_id: EntityId::from_uuid(channel_id),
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
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<Vec<LiveCard>>, StatusCode> {
    state
        .services
        .cards
        .list_cards(EntityId::from_uuid(workspace_id))
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn upsert_card(
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<UpsertCardRequest>,
) -> Result<Json<UpsertCardResponse>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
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

async fn search_messages(
    Path(workspace_id): Path<Uuid>,
    Query(query): Query<SearchQuery>,
    State(state): State<AppState>,
) -> Result<Json<Vec<SearchHit>>, StatusCode> {
    state
        .services
        .search
        .search_messages(
            EntityId::from_uuid(workspace_id),
            &query.q,
            query.limit.clamp(1, 100),
        )
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

pub async fn run_default(config: ServerConfig) -> std::io::Result<()> {
    let services = if std::env::var("NYAR_DEMO").is_ok_and(|v| v == "1" || v == "true") {
        let store = Arc::new(InMemoryStore::with_demo_data());
        tracing::info!("loaded in-memory demo dataset (NYAR_DEMO=1)");
        ServerServices::from_store(store)
    } else {
        let db_url = std::env::var("NYAR_DB_URL")
            .unwrap_or_else(|_| "sqlite://nyar.db?mode=rwc".to_string());
        let store = Arc::new(
            SqliteStore::connect(&db_url)
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))?,
        );
        let ws_id = store
            .ensure_default_workspace()
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        tracing::info!(%db_url, %ws_id, "connected SQLite store");
        ServerServices::from_store(store)
    };

    let app = router(services);
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, "nyar-server listening");
    axum::serve(listener, app).await
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;
    use nyar_core::{ActorRef, AttentionLevel, CardStatus, MessageContent};
    use nyar_protocol::{ClientFrame, GatewayEvent, ServerFrame};
    use tokio_tungstenite::connect_async;

    use super::*;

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

        // Verify Gateway RESUME replays events from SQLite event_log
        let (mut ws2, _) = connect_async(format!("ws://{addr}/v1/gateway"))
            .await
            .expect("connect gateway 2");
        let _ = ws2.next().await.unwrap().unwrap(); // Ready
        use futures_util::SinkExt;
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
}
