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
use nyar_core::{AttentionLevel, Channel, EntityId, LiveCard, Message};
use nyar_db::{CardStore, ChatStore, DbError, InMemoryStore};
use nyar_pipeline::{DefaultTriageHook, Pipeline, TriageHook};
use nyar_protocol::{CreateChannelRequest, GatewayEvent, SendMessageRequest, UpsertCardRequest};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::bus::EventBus;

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

#[derive(Clone)]
struct AppState<S, T> {
    pipeline: Arc<Pipeline<S, T>>,
    bus: EventBus,
    default_workspace_id: EntityId,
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

fn default_limit() -> usize {
    50
}

/// Builds the Axum router. Designed as a library entrypoint so Cloud/EE
/// distributions can inject custom stores, auth, and LLM triage hooks.
pub fn router<S, T>(pipeline: Pipeline<S, T>, default_workspace_id: EntityId) -> Router
where
    S: CardStore + ChatStore + Clone + 'static,
    T: TriageHook + Clone + 'static,
{
    let state = AppState {
        pipeline: Arc::new(pipeline),
        bus: EventBus::default(),
        default_workspace_id,
    };

    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/gateway", get(ws_gateway::<S, T>))
        .route(
            "/v1/channels",
            get(list_channels::<S, T>).post(create_channel::<S, T>),
        )
        .route(
            "/v1/channels/{channel_id}/messages",
            get(list_messages::<S, T>).post(send_message::<S, T>),
        )
        .route(
            "/v1/cards",
            get(list_cards::<S, T>).post(upsert_card::<S, T>),
        )
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn ws_gateway<S, T>(
    ws: WebSocketUpgrade,
    State(state): State<AppState<S, T>>,
) -> impl IntoResponse
where
    S: CardStore + ChatStore + 'static,
    T: TriageHook + 'static,
{
    let bus = state.bus.clone();
    ws.on_upgrade(move |socket| gateway::handle_socket(socket, bus))
}

async fn list_channels<S, T>(
    State(state): State<AppState<S, T>>,
) -> Result<Json<Vec<Channel>>, StatusCode>
where
    S: CardStore + ChatStore + 'static,
    T: TriageHook + 'static,
{
    state
        .pipeline
        .store()
        .list_channels()
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn create_channel<S, T>(
    State(state): State<AppState<S, T>>,
    Json(req): Json<CreateChannelRequest>,
) -> Result<(StatusCode, Json<Channel>), StatusCode>
where
    S: CardStore + ChatStore + 'static,
    T: TriageHook + 'static,
{
    let channel = Channel {
        id: EntityId::now(),
        workspace_id: state.default_workspace_id,
        name: req.name,
        kind: req.kind,
        encrypted: req.encrypted,
        created_at: Utc::now(),
    };
    let created = state
        .pipeline
        .store()
        .create_channel(channel)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok((StatusCode::CREATED, Json(created)))
}

async fn list_messages<S, T>(
    State(state): State<AppState<S, T>>,
    Path(channel_id): Path<Uuid>,
    Query(query): Query<ListMessagesQuery>,
) -> Result<Json<Vec<Message>>, StatusCode>
where
    S: CardStore + ChatStore + 'static,
    T: TriageHook + 'static,
{
    state
        .pipeline
        .store()
        .list_messages(EntityId::from_uuid(channel_id), query.limit)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn send_message<S, T>(
    State(state): State<AppState<S, T>>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<SendMessageRequest>,
) -> Result<(StatusCode, Json<Message>), StatusCode>
where
    S: CardStore + ChatStore + 'static,
    T: TriageHook + 'static,
{
    let message = Message {
        id: EntityId::now(),
        channel_id: EntityId::from_uuid(channel_id),
        thread_id: req.thread_id,
        author: req.author,
        body: req.body,
        created_at: Utc::now(),
    };

    let saved = state
        .pipeline
        .store()
        .append_message(message)
        .await
        .map_err(|err| match err {
            DbError::NotFound(_) => StatusCode::NOT_FOUND,
            DbError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        })?;

    state
        .bus
        .publish(GatewayEvent::MessageCreated {
            message: saved.clone(),
        })
        .await;

    Ok((StatusCode::CREATED, Json(saved)))
}

async fn list_cards<S, T>(
    State(state): State<AppState<S, T>>,
) -> Result<Json<Vec<LiveCard>>, StatusCode>
where
    S: CardStore + ChatStore + 'static,
    T: TriageHook + 'static,
{
    state
        .pipeline
        .store()
        .list_cards()
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn upsert_card<S, T>(
    State(state): State<AppState<S, T>>,
    Json(req): Json<UpsertCardRequest>,
) -> Result<Json<UpsertCardResponse>, StatusCode>
where
    S: CardStore + ChatStore + 'static,
    T: TriageHook + 'static,
{
    let (card, decision) = state
        .pipeline
        .upsert_card(req)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    state
        .bus
        .publish(GatewayEvent::CardUpserted {
            card: card.clone(),
            attention: decision.attention,
        })
        .await;

    Ok(Json(UpsertCardResponse {
        card,
        attention: decision.attention,
    }))
}

pub async fn run_default(config: ServerConfig) -> std::io::Result<()> {
    let store = if std::env::var("NYAR_DEMO").as_deref() == Ok("1") {
        InMemoryStore::with_demo_data()
    } else {
        InMemoryStore::default()
    };
    let workspace_id = store.default_workspace_id();
    let pipeline = Pipeline::with_triage(store, DefaultTriageHook);
    let app = router(pipeline, workspace_id);

    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, "nyar-server listening");
    axum::serve(listener, app).await
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;
    use tokio_tungstenite::connect_async;

    use super::*;

    #[tokio::test]
    async fn chat_and_live_card_stream_over_gateway() {
        let store = InMemoryStore::default();
        let workspace_id = store.default_workspace_id();
        let channels = store.list_channels().await.unwrap();
        let general_id = channels[0].id;

        let app = router(
            Pipeline::with_triage(store, DefaultTriageHook),
            workspace_id,
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let ws_url = format!("ws://{addr}/v1/gateway");
        let (mut ws, _) = connect_async(&ws_url).await.unwrap();

        // First frame should be Ready.
        let ready_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let ready: nyar_protocol::ServerFrame = serde_json::from_str(&ready_text).unwrap();
        assert!(matches!(ready, nyar_protocol::ServerFrame::Ready { .. }));

        // Post a chat message via HTTP.
        let http = reqwest::Client::new();
        let msg_url = format!("http://{addr}/v1/channels/{general_id}/messages");
        let resp = http
            .post(&msg_url)
            .json(&SendMessageRequest {
                author: "alice".into(),
                body: "hello nyar!".into(),
                thread_id: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        // Expect MessageCreated over Gateway WS.
        let ev_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let frame: nyar_protocol::ServerFrame = serde_json::from_str(&ev_text).unwrap();
        match frame {
            nyar_protocol::ServerFrame::Event {
                seq,
                payload: GatewayEvent::MessageCreated { message },
            } => {
                assert_eq!(seq, 1);
                assert_eq!(message.author, "alice");
                assert_eq!(message.body, "hello nyar!");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}
