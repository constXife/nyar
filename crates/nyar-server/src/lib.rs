pub mod action;
pub mod auth;
pub mod blob;
pub mod bus;
pub mod gateway;
pub mod gc;
pub mod lease;
pub mod oidc;
pub mod rate_limit;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use futures_util::TryStreamExt;
use nyar_core::{
    ActorRef, Attachment, AttachmentStatus, AttentionLevel, AuthContext, Channel, ChannelOverride,
    EntityId, LiveCard, Message, Permissions, ReadCursor, Role, SearchPage, SearchRequest,
    SearchSort, User, Workspace,
};
use nyar_db::{
    AppTokenRecord, AttachmentStore, AuthStore, CardStore, ChatStore, DbError, EventLogStore,
    InMemoryStore, RbacStore, SearchStore, SessionRecord, SqliteStore, WorkspaceInvite,
    WorkspaceMemberInfo, WorkspaceStore,
};
use nyar_pipeline::{DefaultTriageHook, Pipeline, TriageHook};
use nyar_protocol::{
    CardActionCallback, CreateChannelRequest, CreateWorkspaceRequest, EditMessageRequest,
    ExecuteCardActionRequest, GatewayEvent, InitUploadRequest, InitUploadResponse, ReactionSummary,
    SendMessageRequest, ToggleReactionRequest, UpdateMemberProfileRequest, UpdatePresenceRequest,
    UpsertCardRequest, UserPresence,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

use crate::action::{ActionDispatcher, NoopActionDispatcher};
use crate::auth::{
    APP_TOKEN_PREFIX, AuthProvider, Authorizer, DbAuthProvider, DbAuthorizer, DefaultAuthorizer,
    DevAuthProvider, RegistrationPolicy, SESSION_TOKEN_PREFIX, extract_bearer_token,
};
use crate::blob::{
    BlobError, BlobMeta, BlobStorage, DEFAULT_MAX_UPLOAD_BYTES, InMemoryBlobStorage,
    LocalFsBlobStorage, UploadPlan, validate_sha256,
};
use crate::bus::{EventBus, InMemoryEventBus, SequencedEvent};
use crate::gateway::{GatewaySessionConfig, PresenceTracker, WsConnectionGuard};
use crate::lease::{LocalSchedulerLock, SchedulerLock};
use crate::oidc::{OidcAdapter, OidcConfig, OidcError, OidcStartResponse, OidcStateStore};
use crate::rate_limit::{
    AuthRateLimitConfig, AuthRateLimiter, OptionalPeerAddr, RateLimiter, too_many_requests,
};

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
    pub auth_store: Arc<dyn AuthStore>,
    pub rbac: Arc<dyn RbacStore>,
    pub attachments: Arc<dyn AttachmentStore>,
    pub bus: Arc<dyn EventBus>,
    pub triage: Arc<dyn TriageHook>,
    pub auth: Arc<dyn AuthProvider>,
    pub authorizer: Arc<dyn Authorizer>,
    pub blobs: Arc<dyn BlobStorage>,
    pub max_upload_bytes: u64,
    pub actions: Arc<dyn ActionDispatcher>,
    pub registration_policy: RegistrationPolicy,
    pub local_auth_enabled: bool,
    pub oidc: Option<Arc<OidcAdapter>>,
    pub rate_limiter: Arc<dyn RateLimiter>,
    pub scheduler_lock: Arc<dyn SchedulerLock>,
    pub max_ws_connections: Option<usize>,
    pub active_ws_connections: Arc<AtomicUsize>,
    pub draining: Arc<AtomicBool>,
    pub drain_window_ms: u64,
    pub ws_heartbeat_interval: std::time::Duration,
    pub ws_idle_timeout: std::time::Duration,
    password_hash_semaphore: Arc<Semaphore>,
    shutdown_tx: Arc<watch::Sender<bool>>,
    shutdown_rx: watch::Receiver<bool>,
    presence: Arc<PresenceTracker>,
}

impl ServerServices {
    pub fn from_store<S>(store: Arc<S>) -> Self
    where
        S: WorkspaceStore
            + ChatStore
            + CardStore
            + EventLogStore
            + SearchStore
            + AuthStore
            + RbacStore
            + AttachmentStore
            + 'static,
    {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        Self {
            workspaces: store.clone(),
            chat: store.clone(),
            cards: store.clone(),
            events: store.clone(),
            search: store.clone(),
            auth_store: store.clone(),
            rbac: store.clone(),
            attachments: store,
            bus: Arc::new(InMemoryEventBus::default()),
            triage: Arc::new(DefaultTriageHook),
            auth: Arc::new(DevAuthProvider),
            authorizer: Arc::new(DefaultAuthorizer),
            blobs: Arc::new(InMemoryBlobStorage::default()),
            max_upload_bytes: DEFAULT_MAX_UPLOAD_BYTES,
            actions: Arc::new(NoopActionDispatcher),
            registration_policy: RegistrationPolicy::Open,
            local_auth_enabled: true,
            oidc: None,
            rate_limiter: Arc::new(AuthRateLimiter::default()),
            scheduler_lock: Arc::new(LocalSchedulerLock),
            max_ws_connections: None,
            active_ws_connections: Arc::new(AtomicUsize::new(0)),
            draining: Arc::new(AtomicBool::new(false)),
            drain_window_ms: 0,
            ws_heartbeat_interval: std::time::Duration::from_secs(30),
            ws_idle_timeout: std::time::Duration::from_secs(90),
            password_hash_semaphore: Arc::new(Semaphore::new(8)),
            shutdown_tx: Arc::new(shutdown_tx),
            shutdown_rx,
            presence: Arc::new(PresenceTracker::default()),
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

    pub fn with_max_upload_bytes(mut self, max_bytes: u64) -> Self {
        self.max_upload_bytes = max_bytes;
        self
    }

    pub fn with_actions(mut self, actions: Arc<dyn ActionDispatcher>) -> Self {
        self.actions = actions;
        self
    }

    pub fn with_registration_policy(mut self, policy: RegistrationPolicy) -> Self {
        self.registration_policy = policy;
        self
    }

    pub fn with_local_auth(mut self, enabled: bool) -> Self {
        self.local_auth_enabled = enabled;
        self
    }

    pub fn with_oidc(mut self, config: OidcConfig) -> Self {
        self.oidc = Some(Arc::new(OidcAdapter::new(config)));
        self
    }

    pub fn with_oidc_with_store(
        mut self,
        config: OidcConfig,
        state_store: Arc<dyn OidcStateStore>,
    ) -> Self {
        self.oidc = Some(Arc::new(OidcAdapter::with_state_store(config, state_store)));
        self
    }

    pub fn with_rate_limiter(mut self, limiter: Arc<dyn RateLimiter>) -> Self {
        self.rate_limiter = limiter;
        self
    }

    pub fn with_scheduler_lock(mut self, lock: Arc<dyn SchedulerLock>) -> Self {
        self.scheduler_lock = lock;
        self
    }

    pub fn with_max_password_hash_concurrency(mut self, permits: usize) -> Self {
        self.password_hash_semaphore = Arc::new(Semaphore::new(permits.max(1)));
        self
    }

    pub fn with_max_ws_connections(mut self, limit: usize) -> Self {
        self.max_ws_connections = Some(limit);
        self
    }

    pub fn with_drain_window_ms(mut self, ms: u64) -> Self {
        self.drain_window_ms = ms;
        self
    }

    pub fn with_ws_heartbeat(
        mut self,
        interval: std::time::Duration,
        idle_timeout: std::time::Duration,
    ) -> Self {
        self.ws_heartbeat_interval = interval;
        self.ws_idle_timeout = idle_timeout;
        self
    }

    /// Transitions this node into draining mode: `/readyz` returns `503`, new WebSocket
    /// connections are rejected, and active WebSocket sessions receive a staggered `Close(1001)`.
    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::Release);
        let _ = self.shutdown_tx.send(true);
    }

    pub fn active_ws_connections(&self) -> usize {
        self.active_ws_connections.load(Ordering::Acquire)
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
    #[serde(default)]
    around: Option<Uuid>,
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default)]
    sort: Option<String>,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize)]
struct RegisterRequest {
    handle: String,
    #[serde(default)]
    display_name: Option<String>,
    password: String,
    #[serde(default)]
    invite_code: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Deserialize)]
struct LoginRequest {
    handle: String,
    password: String,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct SessionInfo {
    id: EntityId,
    device_name: Option<String>,
    user_agent: Option<String>,
    ip_address: Option<String>,
    location: Option<String>,
    created_at: chrono::DateTime<Utc>,
    last_seen_at: chrono::DateTime<Utc>,
    expires_at: chrono::DateTime<Utc>,
    is_current: bool,
}

#[derive(Serialize, Deserialize)]
struct AuthTokenResponse {
    user: User,
    access_token: String,
    expires_at: chrono::DateTime<Utc>,
}

#[derive(Deserialize)]
struct CreateAppTokenRequest {
    name: String,
    scopes: u64,
    #[serde(default)]
    allowed_channels: Option<Vec<EntityId>>,
    #[serde(default)]
    ttl_days: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct CreateAppTokenResponse {
    id: EntityId,
    workspace_id: EntityId,
    name: String,
    scopes: u64,
    /// Returned ONCE on creation; only its SHA-256 hash is persisted.
    token: String,
}

fn is_valid_handle(handle: &str) -> bool {
    (2..=32).contains(&handle.len())
        && handle
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

#[derive(Serialize, Deserialize)]
struct AuthProvidersResponse {
    local: bool,
    registration: String,
    oidc_provider_id: Option<String>,
}

#[derive(Deserialize)]
struct UpsertRoleRequest {
    name: String,
    permissions: u64,
    #[serde(default)]
    mentionable: bool,
    #[serde(default)]
    external_id: Option<String>,
}

#[derive(Deserialize)]
struct UpsertChannelOverrideRequest {
    allow: u64,
    deny: u64,
}

#[derive(Deserialize)]
struct AddMemberRequest {
    handle: String,
}

#[derive(Deserialize)]
struct OpenDmRequest {
    target_handle: String,
}

#[derive(Deserialize)]
struct OidcStartQuery {
    #[serde(default)]
    desktop_port: Option<u16>,
}

#[derive(Deserialize)]
struct OidcCallbackQuery {
    code: String,
    state: String,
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
        .route("/readyz", get(readyz))
        .route("/v1/auth/providers", get(auth_providers))
        .route("/v1/auth/register", post(register_local))
        .route("/v1/auth/login", post(login_local))
        .route("/v1/auth/logout", post(logout_session))
        .route("/v1/auth/me", get(auth_me))
        .route(
            "/v1/auth/sessions",
            get(list_sessions).delete(revoke_other_sessions),
        )
        .route(
            "/v1/auth/sessions/{session_id}",
            axum::routing::delete(revoke_session),
        )
        .route("/v1/auth/oidc/start", get(oidc_start))
        .route("/v1/auth/oidc/callback", get(oidc_callback))
        .route("/v1/gateway", get(ws_gateway))
        .route(
            "/v1/workspaces",
            get(list_workspaces).post(create_workspace),
        )
        .route(
            "/v1/workspaces/{workspace_id}/roles",
            get(list_roles).post(upsert_role),
        )
        .route(
            "/v1/workspaces/{workspace_id}/members",
            get(list_workspace_members).post(add_workspace_member),
        )
        .route(
            "/v1/workspaces/{workspace_id}/members/{user_id}",
            axum::routing::delete(remove_workspace_member),
        )
        .route(
            "/v1/workspaces/{workspace_id}/invites",
            post(create_workspace_invite),
        )
        .route("/v1/invites/{code}/accept", post(accept_workspace_invite))
        .route(
            "/v1/workspaces/{workspace_id}/read-cursors",
            get(list_read_cursors),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/read-cursor",
            put(upsert_read_cursor),
        )
        .route(
            "/v1/workspaces/{workspace_id}/members/me/profile",
            axum::routing::patch(update_my_workspace_profile),
        )
        .route("/v1/workspaces/{workspace_id}/dms", post(open_dm_channel))
        .route(
            "/v1/workspaces/{workspace_id}/members/{user_id}/roles/{role_id}",
            post(assign_member_role).delete(revoke_member_role),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/overrides/{role_id}",
            axum::routing::put(upsert_channel_override),
        )
        .route(
            "/v1/workspaces/{workspace_id}/app-tokens",
            post(create_app_token),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels",
            get(list_channels).post(create_channel),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}",
            axum::routing::delete(delete_channel),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/messages",
            get(list_messages).post(send_message),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/messages/{message_id}",
            axum::routing::patch(edit_message).delete(delete_message),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/reactions",
            get(list_channel_reactions),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/messages/{message_id}/reactions",
            post(toggle_reaction),
        )
        .route(
            "/v1/workspaces/{workspace_id}/cards",
            get(list_cards).post(upsert_card),
        )
        .route(
            "/v1/workspaces/{workspace_id}/cards/{entity_key}/actions",
            post(execute_card_action),
        )
        .route(
            "/v1/workspaces/{workspace_id}/presence",
            get(list_presence).put(update_presence),
        )
        .route(
            "/v1/workspaces/{workspace_id}/channels/{channel_id}/typing",
            post(send_typing),
        )
        .route("/v1/workspaces/{workspace_id}/search", get(search_messages))
        .route(
            "/v1/workspaces/{workspace_id}/attachments",
            get(search_attachments),
        )
        .route(
            "/v1/workspaces/{workspace_id}/attachments/{attachment_id}",
            axum::routing::delete(delete_attachment),
        )
        .route(
            "/v1/workspaces/{workspace_id}/attachments/{attachment_id}/download",
            get(download_attachment),
        )
        .route(
            "/v1/workspaces/{workspace_id}/blobs/init",
            post(init_blob_upload),
        )
        .route(
            "/v1/workspaces/{workspace_id}/blobs/uploads/{upload_id}",
            put(upload_blob_stream).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/v1/workspaces/{workspace_id}/blobs/{upload_id}/complete",
            post(complete_blob_upload),
        )
        .route(
            "/v1/workspaces/{workspace_id}/blobs/{sha256}",
            get(download_blob),
        )
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    if state.services.draining.load(Ordering::Acquire) {
        return (StatusCode::SERVICE_UNAVAILABLE, "draining");
    }
    (StatusCode::OK, "ready")
}

async fn auth_providers(State(state): State<AppState>) -> Json<AuthProvidersResponse> {
    let registration = match &state.services.registration_policy {
        RegistrationPolicy::Open => "open",
        RegistrationPolicy::InviteOnly { .. } => "invite_only",
        RegistrationPolicy::Disabled => "disabled",
    }
    .to_string();
    Json(AuthProvidersResponse {
        local: state.services.local_auth_enabled,
        registration,
        oidc_provider_id: state
            .services
            .oidc
            .as_ref()
            .map(|o| o.provider_id().to_string()),
    })
}

struct SessionMeta {
    device_name: Option<String>,
    user_agent: Option<String>,
    ip_address: Option<String>,
    location: Option<String>,
}

fn extract_session_meta(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    rate_limiter: &dyn RateLimiter,
    explicit_device: Option<&str>,
) -> SessionMeta {
    let device_name = explicit_device
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("x-nyar-device")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(|s| s.chars().take(120).collect());

    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(200).collect());

    let ip_raw = rate_limiter.client_ip(peer, headers);
    let ip_address = (ip_raw != "unknown").then_some(ip_raw);

    let location = if rate_limiter.trust_proxy_headers() {
        headers
            .get("x-geo-location")
            .or_else(|| headers.get("cf-ipcountry"))
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(80).collect())
    } else {
        None
    };

    SessionMeta {
        device_name,
        user_agent,
        ip_address,
        location,
    }
}

async fn ensure_default_workspace_membership(services: &ServerServices, user_id: EntityId) {
    let Ok(workspaces) = services.workspaces.list_workspaces().await else {
        return;
    };
    let Some(ws) = workspaces.first() else {
        return;
    };
    if let Ok(existing) = services.rbac.list_member_role_ids(ws.id, user_id).await
        && !existing.is_empty()
    {
        return;
    }
    let Ok((owner_role, member_role)) = services.rbac.ensure_default_roles(ws.id).await else {
        return;
    };
    let is_first_member = services.rbac.count_members(ws.id).await.unwrap_or(1) == 0;
    let role_id = if is_first_member {
        owner_role.id
    } else {
        member_role.id
    };
    let _ = services.rbac.assign_role(ws.id, user_id, role_id).await;
}

async fn register_local(
    OptionalPeerAddr(peer): OptionalPeerAddr,
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> Result<(StatusCode, Json<AuthTokenResponse>), Response> {
    if !state.services.local_auth_enabled {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    let ip = state.services.rate_limiter.client_ip(peer, &headers);
    if let Err(retry_after) = state.services.rate_limiter.check_register(&ip).await {
        return Err(too_many_requests(retry_after));
    }

    if !state
        .services
        .registration_policy
        .allows(req.invite_code.as_deref())
    {
        return Err(StatusCode::FORBIDDEN.into_response());
    }

    let handle = req.handle.trim().to_lowercase();
    if !is_valid_handle(&handle) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }

    let _permit = state
        .services
        .password_hash_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    let password = req.password;
    let password_hash = tokio::task::spawn_blocking(move || nyar_crypto::hash_password(&password))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
        .map_err(|_| StatusCode::BAD_REQUEST.into_response())?;

    let now = Utc::now();
    let user = User {
        id: EntityId::now(),
        display_name: req
            .display_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| handle.clone()),
        handle,
        created_at: now,
    };

    let saved_user = state
        .services
        .auth_store
        .create_local_user(user, password_hash)
        .await
        .map_err(|err| match err {
            DbError::Conflict(_) => StatusCode::CONFLICT.into_response(),
            _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        })?;

    ensure_default_workspace_membership(&state.services, saved_user.id).await;

    let raw_token = nyar_crypto::generate_prefixed_token(SESSION_TOKEN_PREFIX);
    let expires_at = now + Duration::days(30);
    let meta = extract_session_meta(
        peer,
        &headers,
        state.services.rate_limiter.as_ref(),
        req.device_name.as_deref(),
    );
    state
        .services
        .auth_store
        .create_session(SessionRecord {
            id: EntityId::now(),
            user_id: saved_user.id,
            token_hash: nyar_crypto::sha256_hex(raw_token.as_bytes()),
            device_name: meta.device_name,
            user_agent: meta.user_agent,
            ip_address: meta.ip_address,
            location: meta.location,
            last_seen_at: now,
            expires_at,
            revoked_at: None,
            created_at: now,
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;

    Ok((
        StatusCode::CREATED,
        Json(AuthTokenResponse {
            user: saved_user,
            access_token: raw_token,
            expires_at,
        }),
    ))
}

async fn login_local(
    OptionalPeerAddr(peer): OptionalPeerAddr,
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> Result<Json<AuthTokenResponse>, Response> {
    if !state.services.local_auth_enabled {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    let handle = req.handle.trim().to_lowercase();
    let ip = state.services.rate_limiter.client_ip(peer, &headers);
    if let Err(retry_after) = state.services.rate_limiter.check_login(&ip, &handle).await {
        return Err(too_many_requests(retry_after));
    }

    let Some((user, password_hash)) = state
        .services
        .auth_store
        .get_local_user_by_handle(&handle)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
    else {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    };

    let _permit = state
        .services
        .password_hash_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    let password = req.password;
    let verified = tokio::task::spawn_blocking(move || {
        nyar_crypto::verify_password(&password, &password_hash)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    if !verified {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    }

    let now = Utc::now();
    let raw_token = nyar_crypto::generate_prefixed_token(SESSION_TOKEN_PREFIX);
    let expires_at = now + Duration::days(30);
    let meta = extract_session_meta(
        peer,
        &headers,
        state.services.rate_limiter.as_ref(),
        req.device_name.as_deref(),
    );
    state
        .services
        .auth_store
        .create_session(SessionRecord {
            id: EntityId::now(),
            user_id: user.id,
            token_hash: nyar_crypto::sha256_hex(raw_token.as_bytes()),
            device_name: meta.device_name,
            user_agent: meta.user_agent,
            ip_address: meta.ip_address,
            location: meta.location,
            last_seen_at: now,
            expires_at,
            revoked_at: None,
            created_at: now,
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;

    Ok(Json(AuthTokenResponse {
        user,
        access_token: raw_token,
        expires_at,
    }))
}

async fn logout_session(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let token = extract_bearer_token(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    if !token.starts_with(SESSION_TOKEN_PREFIX) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let hash = nyar_crypto::sha256_hex(token.as_bytes());
    state
        .services
        .auth_store
        .revoke_session_by_hash(&hash)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn auth_me(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<AuthContext>, StatusCode> {
    state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map(Json)
        .map_err(|_| StatusCode::UNAUTHORIZED)
}

async fn list_sessions(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<Vec<SessionInfo>>, StatusCode> {
    let ctx = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let ActorRef::User { id: user_id, .. } = ctx.actor else {
        return Err(StatusCode::FORBIDDEN);
    };
    let current_hash = extract_bearer_token(&headers)
        .filter(|t| t.starts_with(SESSION_TOKEN_PREFIX))
        .map(|t| nyar_crypto::sha256_hex(t.as_bytes()));

    let rows = state
        .services
        .auth_store
        .list_user_sessions(user_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let sessions = rows
        .into_iter()
        .map(|s| SessionInfo {
            id: s.id,
            device_name: s.device_name,
            user_agent: s.user_agent,
            ip_address: s.ip_address,
            location: s.location,
            created_at: s.created_at,
            last_seen_at: s.last_seen_at,
            expires_at: s.expires_at,
            is_current: current_hash.as_deref() == Some(s.token_hash.as_str()),
        })
        .collect();

    Ok(Json(sessions))
}

async fn revoke_session(
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ctx = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let ActorRef::User { id: user_id, .. } = ctx.actor else {
        return Err(StatusCode::FORBIDDEN);
    };
    let revoked = state
        .services
        .auth_store
        .revoke_session_by_id(user_id, EntityId::from_uuid(session_id))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if revoked {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}

async fn revoke_other_sessions(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let ctx = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let ActorRef::User { id: user_id, .. } = ctx.actor else {
        return Err(StatusCode::FORBIDDEN);
    };
    let current_token = extract_bearer_token(&headers)
        .filter(|t| t.starts_with(SESSION_TOKEN_PREFIX))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let current_hash = nyar_crypto::sha256_hex(current_token.as_bytes());
    let revoked = state
        .services
        .auth_store
        .revoke_other_sessions(user_id, &current_hash)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "revoked": revoked })))
}

async fn oidc_start(
    OptionalPeerAddr(peer): OptionalPeerAddr,
    headers: HeaderMap,
    Query(query): Query<OidcStartQuery>,
    State(state): State<AppState>,
) -> Result<Json<OidcStartResponse>, Response> {
    let ip = state.services.rate_limiter.client_ip(peer, &headers);
    if let Err(retry_after) = state.services.rate_limiter.check_oidc_start(&ip).await {
        return Err(too_many_requests(retry_after));
    }

    let oidc = state
        .services
        .oidc
        .as_ref()
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    oidc.start_login(query.desktop_port)
        .await
        .map(Json)
        .map_err(|_| StatusCode::BAD_GATEWAY.into_response())
}

async fn oidc_callback(
    OptionalPeerAddr(peer): OptionalPeerAddr,
    headers: HeaderMap,
    Query(query): Query<OidcCallbackQuery>,
    State(state): State<AppState>,
) -> Result<Response, StatusCode> {
    let oidc = state.services.oidc.as_ref().ok_or(StatusCode::NOT_FOUND)?;
    let (info, desktop_port) = oidc
        .exchange_callback(&query.code, &query.state)
        .await
        .map_err(|err| match err {
            OidcError::InvalidState => StatusCode::UNAUTHORIZED,
            OidcError::NotConfigured => StatusCode::NOT_FOUND,
            OidcError::Upstream(_) => StatusCode::BAD_GATEWAY,
        })?;

    let preferred_handle = info
        .preferred_username
        .as_deref()
        .map(|u| u.split('@').next().unwrap_or(u))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| info.email.as_deref().and_then(|e| e.split('@').next()))
        .unwrap_or("user");
    let display_name = info
        .name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(preferred_handle);

    let user = state
        .services
        .auth_store
        .find_or_create_external_user(
            "oidc",
            oidc.provider_id(),
            &info.sub,
            preferred_handle,
            display_name,
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    ensure_default_workspace_membership(&state.services, user.id).await;

    let now = Utc::now();
    let raw_token = nyar_crypto::generate_prefixed_token(SESSION_TOKEN_PREFIX);
    let expires_at = now + Duration::days(30);
    let default_oidc_device = if desktop_port.is_some() {
        Some("nyar Desktop (OIDC)")
    } else {
        Some("Web (OIDC)")
    };
    let meta = extract_session_meta(
        peer,
        &headers,
        state.services.rate_limiter.as_ref(),
        default_oidc_device,
    );
    state
        .services
        .auth_store
        .create_session(SessionRecord {
            id: EntityId::now(),
            user_id: user.id,
            token_hash: nyar_crypto::sha256_hex(raw_token.as_bytes()),
            device_name: meta.device_name,
            user_agent: meta.user_agent,
            ip_address: meta.ip_address,
            location: meta.location,
            last_seen_at: now,
            expires_at,
            revoked_at: None,
            created_at: now,
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if let Some(port) = desktop_port {
        let mut target = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/callback"))
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        target
            .query_pairs_mut()
            .append_pair("token", &raw_token)
            .append_pair("handle", &user.handle);
        return Ok(axum::response::Redirect::temporary(target.as_str()).into_response());
    }

    Ok(Json(AuthTokenResponse {
        user,
        access_token: raw_token,
        expires_at,
    })
    .into_response())
}

async fn create_app_token(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<CreateAppTokenRequest>,
) -> Result<(StatusCode, Json<CreateAppTokenResponse>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_APPS, None)
        .await?;

    let now = Utc::now();
    let raw_token = nyar_crypto::generate_prefixed_token(APP_TOKEN_PREFIX);
    let id = EntityId::now();
    let expires_at = req.ttl_days.map(|days| now + Duration::days(days.max(1)));

    state
        .services
        .auth_store
        .create_app_token(AppTokenRecord {
            id,
            workspace_id: ws_id,
            app_id: EntityId::now(),
            installation_id: id,
            name: req.name.clone(),
            token_hash: nyar_crypto::sha256_hex(raw_token.as_bytes()),
            scopes: req.scopes,
            allowed_channels: req.allowed_channels,
            expires_at,
            revoked_at: None,
            created_at: now,
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok((
        StatusCode::CREATED,
        Json(CreateAppTokenResponse {
            id,
            workspace_id: ws_id,
            name: req.name,
            scopes: req.scopes,
            token: raw_token,
        }),
    ))
}

async fn ws_gateway(
    headers: HeaderMap,
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> Result<Response, Response> {
    if state.services.draining.load(Ordering::Acquire) {
        return Err(service_unavailable_retry_after(5));
    }
    let ctx = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED.into_response())?;
    if let Err(retry_after) = state
        .services
        .rate_limiter
        .check_ws_connect(&ctx.actor.actor_key())
        .await
    {
        return Err(too_many_requests(retry_after));
    }

    let counter = state.services.active_ws_connections.clone();
    if let Some(max) = state.services.max_ws_connections {
        let admitted = counter.try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
            (cur < max).then_some(cur + 1)
        });
        if admitted.is_err() {
            return Err(service_unavailable_retry_after(5));
        }
    } else {
        counter.fetch_add(1, Ordering::AcqRel);
    }
    let guard = WsConnectionGuard::new(counter);

    let initial_workspaces = if let Some(ws_id) = ctx.workspace_id {
        vec![ws_id]
    } else {
        let all = state
            .services
            .workspaces
            .list_workspaces()
            .await
            .unwrap_or_default();
        let mut allowed = Vec::with_capacity(all.len());
        for workspace in all {
            if state
                .services
                .authorizer
                .authorize(&ctx, workspace.id, Permissions::VIEW_CHANNEL, None)
                .await
            {
                allowed.push(workspace.id);
            }
        }
        allowed
    };

    let authorizer = state.services.authorizer.clone();
    let bus = state.services.bus.clone();
    let events = state.services.events.clone();
    let cfg = GatewaySessionConfig {
        initial_workspaces,
        shutdown: state.services.shutdown_rx.clone(),
        drain_window_ms: state.services.drain_window_ms,
        ws_heartbeat_interval: state.services.ws_heartbeat_interval,
        ws_idle_timeout: state.services.ws_idle_timeout,
        guard,
        presence: state.services.presence.clone(),
    };
    Ok(ws
        .on_upgrade(move |socket| gateway::handle_socket(socket, ctx, authorizer, bus, events, cfg))
        .into_response())
}

fn service_unavailable_retry_after(seconds: u64) -> Response {
    let mut resp = StatusCode::SERVICE_UNAVAILABLE.into_response();
    if let Ok(val) = HeaderValue::from_str(&seconds.to_string()) {
        resp.headers_mut().insert(header::RETRY_AFTER, val);
    }
    resp
}

async fn list_presence(
    headers: HeaderMap,
    Path(workspace_id): Path<EntityId>,
    State(state): State<AppState>,
) -> Result<Json<Vec<UserPresence>>, StatusCode> {
    let _ctx = state
        .authorize(&headers, workspace_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    Ok(Json(state.services.presence.list_workspace(workspace_id)))
}

async fn update_presence(
    headers: HeaderMap,
    Path(workspace_id): Path<EntityId>,
    State(state): State<AppState>,
    Json(req): Json<UpdatePresenceRequest>,
) -> Result<StatusCode, StatusCode> {
    let ctx = state
        .authorize(&headers, workspace_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    let ActorRef::User { id, handle } = ctx.actor else {
        return Err(StatusCode::BAD_REQUEST);
    };
    state
        .services
        .presence
        .set_status(workspace_id, id, handle.clone(), req.status);
    state
        .services
        .bus
        .publish(SequencedEvent {
            workspace_id,
            seq: 0,
            payload: GatewayEvent::PresenceChanged {
                workspace_id,
                user_id: id,
                handle,
                status: req.status,
            },
        })
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn send_typing(
    headers: HeaderMap,
    Path((workspace_id, channel_id)): Path<(EntityId, EntityId)>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ctx = state
        .authorize(
            &headers,
            workspace_id,
            Permissions::SEND_MESSAGES,
            Some(channel_id),
        )
        .await?;
    let ActorRef::User { id, handle } = ctx.actor else {
        return Err(StatusCode::BAD_REQUEST);
    };
    state
        .services
        .bus
        .publish(SequencedEvent {
            workspace_id,
            seq: 0,
            payload: GatewayEvent::TypingStarted {
                workspace_id,
                channel_id,
                user_id: id,
                handle,
            },
        })
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_workspaces(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<Vec<Workspace>>, StatusCode> {
    let ctx = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let all = state
        .services
        .workspaces
        .list_workspaces()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut visible = Vec::with_capacity(all.len());
    for ws in all {
        if state
            .services
            .authorizer
            .authorize(&ctx, ws.id, Permissions::VIEW_CHANNEL, None)
            .await
        {
            visible.push(ws);
        }
    }
    Ok(Json(visible))
}

async fn create_workspace(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(req): Json<CreateWorkspaceRequest>,
) -> Result<(StatusCode, Json<Workspace>), StatusCode> {
    let ctx = state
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
    let saved = state
        .services
        .workspaces
        .create_workspace(ws)
        .await
        .map_err(|err| match err {
            DbError::Conflict(_) => StatusCode::CONFLICT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        })?;
    if let Ok((owner_role, _)) = state.services.rbac.ensure_default_roles(saved.id).await
        && let ActorRef::User { id, .. } = ctx.actor
        && state
            .services
            .auth_store
            .get_user_by_id(id)
            .await
            .ok()
            .flatten()
            .is_some()
    {
        let _ = state
            .services
            .rbac
            .assign_role(saved.id, id, owner_role.id)
            .await;
    }
    Ok((StatusCode::CREATED, Json(saved)))
}

async fn list_roles(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<Vec<Role>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    state
        .services
        .rbac
        .list_roles(ws_id)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn list_workspace_members(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<Vec<WorkspaceMemberInfo>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    state
        .services
        .rbac
        .list_workspace_members(ws_id)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn add_workspace_member(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<AddMemberRequest>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_ROLES, None)
        .await?;
    let handle = req.handle.trim().trim_start_matches('@').to_lowercase();
    let user = state
        .services
        .auth_store
        .get_user_by_handle(&handle)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let (_, member_role) = state
        .services
        .rbac
        .ensure_default_roles(ws_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state
        .services
        .rbac
        .assign_role(ws_id, user.id, member_role.id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state.services.authorizer.invalidate_workspace(ws_id).await;
    Ok(StatusCode::NO_CONTENT)
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn update_my_workspace_profile(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<UpdateMemberProfileRequest>,
) -> Result<Json<WorkspaceMemberInfo>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    let ActorRef::User { id: user_id, .. } = ctx.actor else {
        return Err(StatusCode::FORBIDDEN);
    };

    let display_name = match req.display_name {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else if trimmed.chars().count() > 64 {
                return Err(StatusCode::BAD_REQUEST);
            } else {
                Some(Some(trimmed.to_string()))
            }
        }
    };

    let nickname = match req.nickname {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim().trim_start_matches('@').to_lowercase();
            if trimmed.is_empty() {
                Some(None)
            } else if !is_valid_handle(&trimmed) {
                return Err(StatusCode::BAD_REQUEST);
            } else {
                Some(Some(trimmed))
            }
        }
    };

    let avatar_blob_sha256 = match req.avatar_blob_sha256 {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim().to_lowercase();
            if trimmed.is_empty() {
                Some(None)
            } else if !is_valid_sha256(&trimmed) {
                return Err(StatusCode::BAD_REQUEST);
            } else {
                Some(Some(trimmed))
            }
        }
    };

    let updated = state
        .services
        .rbac
        .update_member_profile(ws_id, user_id, display_name, nickname, avatar_blob_sha256)
        .await
        .map_err(|e| match e {
            DbError::NotFound(_) => StatusCode::NOT_FOUND,
            DbError::Conflict(_) => StatusCode::CONFLICT,
            DbError::InvalidQuery(_) => StatusCode::BAD_REQUEST,
            DbError::Internal(msg) => {
                tracing::error!(error = %msg, "update_member_profile failed");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        })?;

    let payload = GatewayEvent::MemberProfileUpdated {
        workspace_id: ws_id,
        member: updated.clone(),
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "member_profile_updated", payload_json)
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

    Ok(Json(updated))
}

async fn open_dm_channel(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<OpenDmRequest>,
) -> Result<Json<Channel>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::SEND_MESSAGES, None)
        .await?;
    let my_handle = ctx.actor.display_name().to_lowercase();
    let target = req
        .target_handle
        .trim()
        .trim_start_matches('@')
        .to_lowercase();
    if target.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (a, b) = if my_handle <= target {
        (my_handle, target)
    } else {
        (target, my_handle)
    };
    let dm_name = format!("dm:{a}:{b}");

    let existing = state
        .services
        .chat
        .list_channels(ws_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if let Some(ch) = existing.into_iter().find(|c| c.name == dm_name) {
        return Ok(Json(ch));
    }

    let channel = Channel {
        id: EntityId::now(),
        workspace_id: ws_id,
        name: dm_name,
        kind: nyar_core::ChannelKind::Text,
        encrypted: false,
        created_at: Utc::now(),
    };
    state
        .services
        .chat
        .create_channel(channel)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn upsert_role(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<UpsertRoleRequest>,
) -> Result<(StatusCode, Json<Role>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_ROLES, None)
        .await?;
    let role = Role {
        id: EntityId::now(),
        workspace_id: ws_id,
        name: req.name.trim().to_string(),
        permissions: req.permissions,
        mentionable: req.mentionable,
        external_id: req.external_id,
    };
    if role.name.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let saved = state
        .services
        .rbac
        .upsert_role(role)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state.services.authorizer.invalidate_workspace(ws_id).await;
    Ok((StatusCode::CREATED, Json(saved)))
}

async fn assign_member_role(
    headers: HeaderMap,
    Path((workspace_id, user_id, role_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_ROLES, None)
        .await?;
    state
        .services
        .rbac
        .assign_role(
            ws_id,
            EntityId::from_uuid(user_id),
            EntityId::from_uuid(role_id),
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state.services.authorizer.invalidate_workspace(ws_id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_member_role(
    headers: HeaderMap,
    Path((workspace_id, user_id, role_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_ROLES, None)
        .await?;
    state
        .services
        .rbac
        .revoke_role(
            ws_id,
            EntityId::from_uuid(user_id),
            EntityId::from_uuid(role_id),
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state.services.authorizer.invalidate_workspace(ws_id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn upsert_channel_override(
    headers: HeaderMap,
    Path((workspace_id, channel_id, role_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(req): Json<UpsertChannelOverrideRequest>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_ROLES, None)
        .await?;
    let ch_id = EntityId::from_uuid(channel_id);
    if state
        .services
        .chat
        .get_channel(ws_id, ch_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .is_none()
    {
        return Err(StatusCode::NOT_FOUND);
    }
    state
        .services
        .rbac
        .upsert_channel_override(ChannelOverride {
            channel_id: ch_id,
            role_id: EntityId::from_uuid(role_id),
            allow: req.allow,
            deny: req.deny,
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state.services.authorizer.invalidate_workspace(ws_id).await;
    Ok(StatusCode::NO_CONTENT)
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
    let created = state
        .services
        .chat
        .create_channel(channel)
        .await
        .map_err(|err| match err {
            DbError::Conflict(_) => StatusCode::CONFLICT,
            DbError::NotFound(_) => StatusCode::NOT_FOUND,
            DbError::InvalidQuery(_) => StatusCode::BAD_REQUEST,
            DbError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        })?;

    let payload = GatewayEvent::ChannelCreated {
        channel: created.clone(),
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "channel_created", payload_json)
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

    Ok((StatusCode::CREATED, Json(created)))
}

async fn delete_channel(
    headers: HeaderMap,
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    state
        .authorize(&headers, ws_id, Permissions::MANAGE_CHANNELS, Some(ch_id))
        .await?;

    let deleted = state
        .services
        .chat
        .delete_channel(ws_id, ch_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !deleted {
        return Err(StatusCode::NOT_FOUND);
    }

    let payload = GatewayEvent::ChannelDeleted {
        workspace_id: ws_id,
        channel_id: ch_id,
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "channel_deleted", payload_json)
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

    Ok(StatusCode::NO_CONTENT)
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
    let limit = query.limit.clamp(1, 200);
    if let Some(around) = query.around {
        state
            .services
            .chat
            .list_messages_around(ws_id, ch_id, EntityId::from_uuid(around), limit)
            .await
            .map(Json)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
    } else {
        state
            .services
            .chat
            .list_messages(ws_id, ch_id, limit)
            .await
            .map(Json)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
    }
}

async fn send_message(
    headers: HeaderMap,
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(req): Json<SendMessageRequest>,
) -> Result<(StatusCode, Json<Message>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::SEND_MESSAGES, Some(ch_id))
        .await?;

    // Stamp authenticated actor for real users/apps to prevent handle spoofing;
    // allow req.author only for DevAuthProvider's ephemeral default actor.
    let author = match &ctx.actor {
        ActorRef::User { id, .. } if id.as_uuid().is_nil() => req.author,
        _ => ctx.actor,
    };

    let msg = Message {
        id: EntityId::now(),
        workspace_id: ws_id,
        channel_id: ch_id,
        thread_id: req.thread_id,
        author,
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
            DbError::InvalidQuery(_) => StatusCode::BAD_REQUEST,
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

async fn edit_message(
    headers: HeaderMap,
    Path((workspace_id, channel_id, message_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(req): Json<EditMessageRequest>,
) -> Result<Json<Message>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    let msg_id = EntityId::from_uuid(message_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::SEND_MESSAGES, Some(ch_id))
        .await?;

    let existing = state
        .services
        .chat
        .get_message(ws_id, ch_id, msg_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;

    let is_dev_ephemeral = matches!(&ctx.actor, ActorRef::User { id, .. } if id.as_uuid().is_nil());
    if !is_dev_ephemeral && existing.author.actor_key() != ctx.actor.actor_key() {
        return Err(StatusCode::FORBIDDEN);
    }

    let updated = state
        .services
        .chat
        .update_message_content(ws_id, ch_id, msg_id, req.content)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;

    let payload = GatewayEvent::MessageUpdated {
        message: updated.clone(),
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "message_updated", payload_json)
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

    Ok(Json(updated))
}

async fn delete_message(
    headers: HeaderMap,
    Path((workspace_id, channel_id, message_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    let msg_id = EntityId::from_uuid(message_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, Some(ch_id))
        .await?;

    let existing = state
        .services
        .chat
        .get_message(ws_id, ch_id, msg_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;

    let is_author = existing.author.actor_key() == ctx.actor.actor_key();
    let is_mod_or_admin = state
        .services
        .authorizer
        .authorize(&ctx, ws_id, Permissions::MANAGE_CHANNELS, Some(ch_id))
        .await;
    if !is_author && !is_mod_or_admin {
        return Err(StatusCode::FORBIDDEN);
    }

    let deleted = state
        .services
        .chat
        .delete_message(ws_id, ch_id, msg_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !deleted {
        return Err(StatusCode::NOT_FOUND);
    }

    let payload = GatewayEvent::MessageDeleted {
        workspace_id: ws_id,
        channel_id: ch_id,
        message_id: msg_id,
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "message_deleted", payload_json)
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

    Ok(StatusCode::NO_CONTENT)
}

async fn list_channel_reactions(
    headers: HeaderMap,
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<Vec<ReactionSummary>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, Some(ch_id))
        .await?;
    let my_key = ctx.actor.actor_key();

    let rows = state
        .services
        .chat
        .list_channel_reactions(ws_id, ch_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut order: Vec<(EntityId, String)> = Vec::new();
    let mut counts: std::collections::HashMap<(EntityId, String), (u32, bool)> =
        std::collections::HashMap::new();
    for rec in rows {
        let key = (rec.message_id, rec.emoji);
        let entry = counts.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            (0, false)
        });
        entry.0 += 1;
        if rec.actor_key == my_key {
            entry.1 = true;
        }
    }

    let summaries = order
        .into_iter()
        .filter_map(|k| {
            counts
                .get(&k)
                .map(|&(count, reacted_by_me)| ReactionSummary {
                    message_id: k.0,
                    emoji: k.1,
                    count,
                    reacted_by_me,
                })
        })
        .collect();

    Ok(Json(summaries))
}

async fn toggle_reaction(
    headers: HeaderMap,
    Path((workspace_id, channel_id, message_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(req): Json<ToggleReactionRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    let msg_id = EntityId::from_uuid(message_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::SEND_MESSAGES, Some(ch_id))
        .await?;

    let emoji = req.emoji.trim();
    if emoji.is_empty() || emoji.len() > 32 {
        return Err(StatusCode::BAD_REQUEST);
    }

    let actor_key = ctx.actor.actor_key();
    let added = state
        .services
        .chat
        .toggle_reaction(ws_id, ch_id, msg_id, &actor_key, emoji)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let payload = GatewayEvent::ReactionToggled {
        workspace_id: ws_id,
        channel_id: ch_id,
        message_id: msg_id,
        actor_key,
        emoji: emoji.to_string(),
        added,
    };
    if let Ok(payload_json) = serde_json::to_string(&payload)
        && let Ok(rec) = state
            .services
            .events
            .append_workspace_event(ws_id, "reaction_toggled", payload_json)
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

    Ok(Json(serde_json::json!({ "added": added })))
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
) -> Result<Json<SearchPage>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;

    let channels = state
        .services
        .chat
        .list_channels(ws_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut allowed_channel_ids = Vec::with_capacity(channels.len());
    for ch in channels {
        if state
            .services
            .authorizer
            .authorize(&ctx, ws_id, Permissions::VIEW_CHANNEL, Some(ch.id))
            .await
        {
            allowed_channel_ids.push(ch.id);
        }
    }

    let req = SearchRequest {
        raw_query: query.q,
        sort: query
            .sort
            .as_deref()
            .and_then(SearchSort::parse)
            .unwrap_or_default(),
        limit: query.limit.clamp(1, 100),
        offset: query.offset,
        allowed_channel_ids: Some(allowed_channel_ids),
    };

    state
        .services
        .search
        .search(ws_id, &req)
        .await
        .map(Json)
        .map_err(|err| match err {
            DbError::InvalidQuery(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        })
}

#[derive(Debug, Deserialize)]
struct UpsertReadCursorRequest {
    last_read_seq: u64,
}

async fn list_read_cursors(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<Vec<ReadCursor>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    let ActorRef::User { id: user_id, .. } = ctx.actor else {
        return Err(StatusCode::FORBIDDEN);
    };
    state
        .services
        .events
        .list_read_cursors(user_id, ws_id)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn upsert_read_cursor(
    headers: HeaderMap,
    Path((workspace_id, channel_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(req): Json<UpsertReadCursorRequest>,
) -> Result<Json<ReadCursor>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ch_id = EntityId::from_uuid(channel_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, Some(ch_id))
        .await?;
    let ActorRef::User { id: user_id, .. } = ctx.actor else {
        return Err(StatusCode::FORBIDDEN);
    };
    let cursor = ReadCursor {
        user_id,
        workspace_id: ws_id,
        channel_id: ch_id,
        last_read_seq: req.last_read_seq,
        updated_at: Utc::now(),
    };
    state
        .services
        .events
        .upsert_read_cursor(cursor)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn remove_workspace_member(
    headers: HeaderMap,
    Path((workspace_id, user_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let target_user = EntityId::from_uuid(user_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::MANAGE_ROLES, None)
        .await?;
    if let ActorRef::User { id: caller_id, .. } = ctx.actor
        && caller_id == target_user
        && state.services.rbac.count_members(ws_id).await.unwrap_or(0) <= 1
    {
        return Err(StatusCode::CONFLICT);
    }
    let removed = state
        .services
        .rbac
        .remove_member(ws_id, target_user)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if removed {
        state.services.authorizer.invalidate_workspace(ws_id).await;
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}

#[derive(Debug, Default, Deserialize)]
struct CreateWorkspaceInviteRequest {
    #[serde(default)]
    max_uses: Option<u32>,
    #[serde(default)]
    expires_in_hours: Option<i64>,
}

async fn create_workspace_invite(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<CreateWorkspaceInviteRequest>,
) -> Result<(StatusCode, Json<WorkspaceInvite>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::MANAGE_ROLES, None)
        .await?;
    let now = Utc::now();
    let expires_at = req
        .expires_in_hours
        .filter(|&h| h > 0)
        .map(|h| now + Duration::hours(h));
    let invite = WorkspaceInvite {
        code: nyar_crypto::generate_prefixed_token("nyar_inv_"),
        workspace_id: ws_id,
        created_by: ctx.actor.actor_key(),
        max_uses: req.max_uses,
        uses: 0,
        expires_at,
        created_at: now,
    };
    let saved = state
        .services
        .rbac
        .create_workspace_invite(invite)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((StatusCode::CREATED, Json(saved)))
}

#[derive(Debug, Serialize, Deserialize)]
struct AcceptInviteResponse {
    workspace_id: EntityId,
}

async fn accept_workspace_invite(
    headers: HeaderMap,
    Path(code): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<AcceptInviteResponse>, StatusCode> {
    let ctx = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let ActorRef::User { id: user_id, .. } = ctx.actor else {
        return Err(StatusCode::FORBIDDEN);
    };
    let Some(invite) = state
        .services
        .rbac
        .consume_workspace_invite(&code, Utc::now())
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    else {
        return Err(StatusCode::NOT_FOUND);
    };

    let (_, member_role) = state
        .services
        .rbac
        .ensure_default_roles(invite.workspace_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = state
        .services
        .rbac
        .ensure_member(invite.workspace_id, user_id)
        .await;
    let _ = state
        .services
        .rbac
        .assign_role(invite.workspace_id, user_id, member_role.id)
        .await;
    state
        .services
        .authorizer
        .invalidate_workspace(invite.workspace_id)
        .await;

    Ok(Json(AcceptInviteResponse {
        workspace_id: invite.workspace_id,
    }))
}

async fn download_attachment(
    headers: HeaderMap,
    Path((workspace_id, attachment_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Response, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let att_id = EntityId::from_uuid(attachment_id);
    let Some(att) = state
        .services
        .attachments
        .get_attachment(ws_id, att_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    else {
        return Err(StatusCode::NOT_FOUND);
    };
    if att.status != AttachmentStatus::Ready {
        return Err(StatusCode::NOT_FOUND);
    }
    // Enforce channel-level VIEW_CHANNEL permission for private channels.
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, att.channel_id)
        .await?;

    match state
        .services
        .blobs
        .download_redirect_url(ws_id, &att.sha256)
        .await
    {
        Ok(Some(url)) => return Ok(Redirect::temporary(&url).into_response()),
        Ok(None) => {}
        Err(BlobError::InvalidDigest) => return Err(StatusCode::BAD_REQUEST),
        Err(BlobError::SizeExceeded { .. } | BlobError::DigestMismatch { .. }) => {
            return Err(StatusCode::BAD_REQUEST);
        }
        Err(BlobError::Io(_)) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
    match state.services.blobs.get(ws_id, &att.sha256).await {
        Ok(Some(bytes)) => {
            let mut resp = Bytes::from(bytes).into_response();
            resp.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            if let Ok(ct) = HeaderValue::from_str(&att.mime_type) {
                resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            Ok(resp)
        }
        Ok(None) => Err(StatusCode::NOT_FOUND),
        Err(BlobError::InvalidDigest) => Err(StatusCode::BAD_REQUEST),
        Err(BlobError::SizeExceeded { .. } | BlobError::DigestMismatch { .. }) => {
            Err(StatusCode::BAD_REQUEST)
        }
        Err(BlobError::Io(_)) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn delete_attachment(
    headers: HeaderMap,
    Path((workspace_id, attachment_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<StatusCode, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let att_id = EntityId::from_uuid(attachment_id);
    let ctx = state
        .services
        .auth
        .authenticate(&headers)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let Some(att) = state
        .services
        .attachments
        .get_attachment(ws_id, att_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    else {
        return Err(StatusCode::NOT_FOUND);
    };

    let is_uploader = att.uploader_key == ctx.actor.actor_key();
    let can_manage = state
        .services
        .authorizer
        .authorize(&ctx, ws_id, Permissions::ADMIN, att.channel_id)
        .await;
    if !is_uploader && !can_manage {
        return Err(StatusCode::FORBIDDEN);
    }

    let Some(deleted) = state
        .services
        .attachments
        .delete_attachment(ws_id, att_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    else {
        return Err(StatusCode::NOT_FOUND);
    };

    // GC physical blob bytes if no other live attachment in this workspace references the same sha256.
    let still_referenced = state
        .services
        .attachments
        .find_ready_attachment_by_sha256(ws_id, &deleted.sha256)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .is_some();
    if !still_referenced {
        let _ = state.services.blobs.delete(ws_id, &deleted.sha256).await;
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct AttachmentSearchQuery {
    #[serde(default)]
    q: String,
    #[serde(default = "default_attachment_limit")]
    limit: usize,
}

fn default_attachment_limit() -> usize {
    50
}

async fn search_attachments(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    Query(query): Query<AttachmentSearchQuery>,
    State(state): State<AppState>,
) -> Result<Json<Vec<Attachment>>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    let channels = state
        .services
        .chat
        .list_channels(ws_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut allowed_channel_ids = Vec::with_capacity(channels.len());
    for ch in channels {
        if state
            .services
            .authorizer
            .authorize(&ctx, ws_id, Permissions::VIEW_CHANNEL, Some(ch.id))
            .await
        {
            allowed_channel_ids.push(ch.id);
        }
    }
    state
        .services
        .attachments
        .search_attachments(ws_id, &query.q, Some(&allowed_channel_ids), query.limit)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn init_blob_upload(
    headers: HeaderMap,
    Path(workspace_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<InitUploadRequest>,
) -> Result<(StatusCode, Json<InitUploadResponse>), StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let ctx = state
        .authorize(&headers, ws_id, Permissions::UPLOAD_BLOBS, req.channel_id)
        .await?;

    if req.size_bytes > state.services.max_upload_bytes {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    validate_sha256(&req.sha256).map_err(|_| StatusCode::BAD_REQUEST)?;
    let sha256 = req.sha256.to_lowercase();
    let filename = req.filename.trim();
    if filename.is_empty() || filename.len() > 255 {
        return Err(StatusCode::BAD_REQUEST);
    }

    let exists = state
        .services
        .blobs
        .exists(ws_id, &sha256)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let attachment_id = EntityId::now();
    let status = if exists {
        AttachmentStatus::Ready
    } else {
        AttachmentStatus::Pending
    };
    let attachment = state
        .services
        .attachments
        .create_attachment(Attachment {
            id: attachment_id,
            workspace_id: ws_id,
            channel_id: req.channel_id,
            uploader_key: ctx.actor.actor_key(),
            filename: filename.to_string(),
            mime_type: req.mime_type.clone(),
            size_bytes: req.size_bytes,
            sha256: sha256.clone(),
            encrypted: req.encrypted,
            status,
            created_at: Utc::now(),
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if exists {
        return Ok((
            StatusCode::OK,
            Json(InitUploadResponse {
                attachment,
                already_exists: true,
                upload_url: None,
                headers: Vec::new(),
            }),
        ));
    }

    let plan = state
        .services
        .blobs
        .initiate_upload(
            ws_id,
            attachment.id,
            &sha256,
            req.size_bytes,
            &req.mime_type,
        )
        .await
        .map_err(|err| match err {
            BlobError::InvalidDigest => StatusCode::BAD_REQUEST,
            BlobError::SizeExceeded { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        })?;

    let (upload_url, upload_headers) = match plan {
        UploadPlan::LocalProxy => (
            Some(format!(
                "/v1/workspaces/{ws_id}/blobs/uploads/{}",
                attachment.id
            )),
            Vec::new(),
        ),
        UploadPlan::DirectUrl { url, headers } => (Some(url), headers),
    };

    Ok((
        StatusCode::CREATED,
        Json(InitUploadResponse {
            attachment,
            already_exists: false,
            upload_url,
            headers: upload_headers,
        }),
    ))
}

async fn upload_blob_stream(
    headers: HeaderMap,
    Path((workspace_id, upload_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<BlobMeta>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let att_id = EntityId::from_uuid(upload_id);
    let att = state
        .services
        .attachments
        .get_attachment(ws_id, att_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;
    state
        .authorize(&headers, ws_id, Permissions::UPLOAD_BLOBS, att.channel_id)
        .await?;

    let max_bytes = att.size_bytes.min(state.services.max_upload_bytes);
    let stream = Box::pin(body.into_data_stream().map_err(|e| e.to_string()));
    let meta = state
        .services
        .blobs
        .put_stream(ws_id, &att.sha256, max_bytes, stream)
        .await
        .map_err(|err| match err {
            BlobError::SizeExceeded { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            BlobError::InvalidDigest | BlobError::DigestMismatch { .. } => StatusCode::BAD_REQUEST,
            BlobError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        })?;
    Ok(Json(meta))
}

async fn complete_blob_upload(
    headers: HeaderMap,
    Path((workspace_id, upload_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<Attachment>, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    let att_id = EntityId::from_uuid(upload_id);
    let att = state
        .services
        .attachments
        .get_attachment(ws_id, att_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;
    state
        .authorize(&headers, ws_id, Permissions::UPLOAD_BLOBS, att.channel_id)
        .await?;

    if att.status == AttachmentStatus::Ready {
        return Ok(Json(att));
    }

    let ok = state
        .services
        .blobs
        .verify_uploaded(ws_id, &att.sha256, att.size_bytes)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !ok {
        return Err(StatusCode::CONFLICT);
    }

    let ready = state
        .services
        .attachments
        .mark_attachment_ready(ws_id, att_id, att.size_bytes, att.sha256)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(ready))
}

async fn download_blob(
    headers: HeaderMap,
    Path((workspace_id, sha256)): Path<(Uuid, String)>,
    State(state): State<AppState>,
) -> Result<Response, StatusCode> {
    let ws_id = EntityId::from_uuid(workspace_id);
    state
        .authorize(&headers, ws_id, Permissions::VIEW_CHANNEL, None)
        .await?;
    match state
        .services
        .blobs
        .download_redirect_url(ws_id, &sha256)
        .await
    {
        Ok(Some(url)) => return Ok(Redirect::temporary(&url).into_response()),
        Ok(None) => {}
        Err(BlobError::InvalidDigest) => return Err(StatusCode::BAD_REQUEST),
        Err(BlobError::SizeExceeded { .. } | BlobError::DigestMismatch { .. }) => {
            return Err(StatusCode::BAD_REQUEST);
        }
        Err(BlobError::Io(_)) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
    match state.services.blobs.get(ws_id, &sha256).await {
        Ok(Some(bytes)) => {
            let mut resp = Bytes::from(bytes).into_response();
            resp.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            Ok(resp)
        }
        Ok(None) => Err(StatusCode::NOT_FOUND),
        Err(BlobError::InvalidDigest) => Err(StatusCode::BAD_REQUEST),
        Err(BlobError::SizeExceeded { .. } | BlobError::DigestMismatch { .. }) => {
            Err(StatusCode::BAD_REQUEST)
        }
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
        let use_dev_auth = std::env::var("NYAR_DEV_AUTH").is_ok_and(|v| v == "1" || v == "true");
        let reg_policy = match std::env::var("NYAR_INVITE_CODE").ok() {
            Some(code) if !code.trim().is_empty() => RegistrationPolicy::invite_only(&code),
            _ if std::env::var("NYAR_REGISTRATION").as_deref() == Ok("disabled") => {
                RegistrationPolicy::Disabled
            }
            _ => RegistrationPolicy::Open,
        };
        tracing::info!(
            %db_url,
            %blobs_dir,
            %ws_id,
            dev_auth = use_dev_auth,
            "connected SQLite store and LocalFsBlobStorage"
        );
        let local_auth_enabled = !std::env::var("NYAR_LOCAL_AUTH")
            .is_ok_and(|v| v == "0" || v.eq_ignore_ascii_case("false"));
        let mut services = ServerServices::from_store(store.clone())
            .with_blobs(Arc::new(LocalFsBlobStorage::new(blobs_dir)))
            .with_registration_policy(reg_policy)
            .with_local_auth(local_auth_enabled)
            .with_rate_limiter(Arc::new(AuthRateLimiter::new(
                AuthRateLimitConfig::from_env(),
            )));
        if !use_dev_auth {
            services = services
                .with_auth(Arc::new(DbAuthProvider::new(store.clone())))
                .with_authorizer(Arc::new(DbAuthorizer::new(store)));
        }
        if let Some(oidc_cfg) = OidcConfig::from_env() {
            tracing::info!(provider = %oidc_cfg.provider_id, issuer = %oidc_cfg.issuer_url, "enabled OIDC login adapter");
            services = services.with_oidc(oidc_cfg);
        }
        services
    };

    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, "nyar-server listening");
    serve_with_graceful_shutdown(listener, services).await
}

/// Serves `router(services)` on `listener` and handles `SIGINT` / `SIGTERM` by calling
/// `services.begin_drain()`, waiting for the configured `drain_window_ms` so active WebSockets
/// close cleanly, and then completing graceful HTTP shutdown.
pub async fn serve_with_graceful_shutdown(
    listener: tokio::net::TcpListener,
    services: ServerServices,
) -> std::io::Result<()> {
    let drain_services = services.clone();
    let _gc_handle = gc::spawn_maintenance_loop(
        services.clone(),
        gc::MaintenanceConfig::from_env(),
        services.shutdown_rx.clone(),
    );
    let app = router(services);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        tracing::info!(
            active_ws = drain_services.active_ws_connections(),
            drain_window_ms = drain_services.drain_window_ms,
            "shutdown signal received, draining connections"
        );
        drain_services.begin_drain();
        if drain_services.drain_window_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(
                drain_services.drain_window_ms,
            ))
            .await;
        }
    })
    .await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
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
    async fn channel_created_streams_over_gateway() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let workspace_id = store.ensure_default_workspace().await.unwrap();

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
        let resp = http
            .post(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/channels"
            ))
            .json(&CreateChannelRequest {
                name: "release-notes".into(),
                kind: nyar_core::ChannelKind::Text,
                encrypted: false,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let created: Channel = resp.json().await.unwrap();

        let ev_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let ev_frame: ServerFrame = serde_json::from_str(&ev_text).unwrap();
        match ev_frame {
            ServerFrame::Event {
                payload: GatewayEvent::ChannelCreated { channel },
                ..
            } => {
                assert_eq!(channel.id, created.id);
                assert_eq!(channel.name, "release-notes");
                assert_eq!(channel.workspace_id, workspace_id);
            }
            other => panic!("expected ChannelCreated event, got {other:?}"),
        }
    }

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

        // Verify structured FTS + LiveCard search endpoint works end-to-end
        let page: SearchPage = http
            .get(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/search?q=payments&sort=newest&limit=25&offset=0"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(page.hits.len(), 2);
        assert_eq!(page.total, 2);

        let msg_only: SearchPage = http
            .get(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/search?q=payments+type:message"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(msg_only.hits.len(), 1);
        assert_eq!(msg_only.hits[0].kind, nyar_core::SearchHitKind::Message);

        let card_only: SearchPage = http
            .get(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/search?q=payments+type:card"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(card_only.hits.len(), 1);
        assert_eq!(card_only.hits[0].kind, nyar_core::SearchHitKind::Card);

        // Verify two-phase Blob upload (init -> streaming PUT -> complete) + download roundtrip
        let payload = b"grafana-screenshot-bytes".to_vec();
        let sha = nyar_crypto::sha256_hex(&payload);
        let init_resp: InitUploadResponse = http
            .post(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/blobs/init"
            ))
            .json(&InitUploadRequest {
                filename: "grafana-canary.png".into(),
                mime_type: "image/png".into(),
                size_bytes: payload.len() as u64,
                sha256: sha.clone(),
                channel_id: Some(general_id),
                encrypted: false,
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!init_resp.already_exists);
        let upload_path = init_resp.upload_url.expect("local upload url");
        http.put(format!("http://{addr}{upload_path}"))
            .body(payload.clone())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let completed: Attachment = http
            .post(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/blobs/{}/complete",
                init_resp.attachment.id
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(completed.status, AttachmentStatus::Ready);

        // Deduplication: second init with same sha256 skips PUT+complete
        let dedup_resp: InitUploadResponse = http
            .post(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/blobs/init"
            ))
            .json(&InitUploadRequest {
                filename: "grafana-copy.png".into(),
                mime_type: "image/png".into(),
                size_bytes: payload.len() as u64,
                sha256: sha.clone(),
                channel_id: Some(general_id),
                encrypted: false,
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(dedup_resp.already_exists);
        assert!(dedup_resp.upload_url.is_none());

        // Search attachments by filename
        let found_files: Vec<Attachment> = http
            .get(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/attachments?q=canary"
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(found_files.len(), 1);
        assert_eq!(found_files[0].filename, "grafana-canary.png");

        let fetched = http
            .get(format!(
                "http://{addr}/v1/workspaces/{workspace_id}/blobs/{}",
                completed.sha256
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
                    category: Some("ci".into()),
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

    #[tokio::test]
    async fn local_auth_register_login_logout_and_app_token_flow() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_id = store.ensure_default_workspace().await.unwrap();
        let ch_id = store.list_channels(ws_id).await.unwrap()[0].id;

        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store.clone())))
            .with_registration_policy(RegistrationPolicy::invite_only("homelab-secret-2026"));
        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        // 1. Fail-closed without token -> 401
        let r = http
            .get(format!("http://{addr}/v1/auth/me"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        // 2. Invite-only rejects wrong invite -> 403
        let r = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "correct-horse-battery-staple",
                "invite_code": "wrong-code"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        // 3. Valid invite + Argon2id password -> 201 + nyar_sess_* token
        let reg: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "correct-horse-battery-staple",
                "invite_code": "homelab-secret-2026"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(reg.access_token.starts_with(SESSION_TOKEN_PREFIX));

        // Verify raw token is NOT stored in DB (only SHA-256 hash)
        assert!(
            store
                .get_session_by_hash(&reg.access_token)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .get_session_by_hash(&nyar_crypto::sha256_hex(reg.access_token.as_bytes()))
                .await
                .unwrap()
                .is_some()
        );

        // 4. Wrong password and unknown user both return identical 401
        for (h, pw) in [
            ("alice", "wrong-password-123"),
            ("nobody", "correct-horse-battery-staple"),
        ] {
            let r = http
                .post(format!("http://{addr}/v1/auth/login"))
                .json(&serde_json::json!({ "handle": h, "password": pw }))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        }

        // 5. Create narrowed App token (UPSERT_CARDS only)
        let app_tok: CreateAppTokenResponse = http
            .post(format!("http://{addr}/v1/workspaces/{ws_id}/app-tokens"))
            .bearer_auth(&reg.access_token)
            .json(&serde_json::json!({
                "name": "home-assistant",
                "scopes": Permissions::UPSERT_CARDS,
                "allowed_channels": [ch_id]
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(app_tok.token.starts_with(APP_TOKEN_PREFIX));

        // App token can upsert a card (200) but cannot send messages (403)
        let ok = http
            .post(format!("http://{addr}/v1/workspaces/{ws_id}/cards"))
            .bearer_auth(&app_tok.token)
            .json(&UpsertCardRequest {
                entity_key: "home:washer".into(),
                channel_id: ch_id,
                title: "Washer".into(),
                status: CardStatus::Running,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: false,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);

        let denied = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{ch_id}/messages"
            ))
            .bearer_auth(&app_tok.token)
            .json(&SendMessageRequest {
                author: ActorRef::ephemeral_user("home-assistant"),
                content: MessageContent::plaintext("denied"),
                thread_id: None,
                client_nonce: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);

        // 6. Logout revokes session immediately -> subsequent /v1/auth/me returns 401
        let logout = http
            .post(format!("http://{addr}/v1/auth/logout"))
            .bearer_auth(&reg.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::NO_CONTENT);

        let after_logout = http
            .get(format!("http://{addr}/v1/auth/me"))
            .bearer_auth(&reg.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn gateway_rejects_unauthenticated_and_filters_cross_workspace_events() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_a = store.ensure_default_workspace().await.unwrap();
        let ch_a = store.list_channels(ws_a).await.unwrap()[0].id;

        let ws_b = store
            .create_workspace(Workspace {
                id: EntityId::now(),
                slug: "ws-b".into(),
                name: "Workspace B".into(),
                created_at: Utc::now(),
            })
            .await
            .unwrap()
            .id;
        let ch_b = store
            .create_channel(Channel {
                id: EntityId::now(),
                workspace_id: ws_b,
                name: "secret-b".into(),
                kind: nyar_core::ChannelKind::Text,
                encrypted: false,
                created_at: Utc::now(),
            })
            .await
            .unwrap()
            .id;

        let mut tokens = HashMap::new();
        tokens.insert(
            "ws-a-token".to_string(),
            AuthContext {
                actor: ActorRef::ephemeral_user("alice-a"),
                workspace_id: Some(ws_a),
                role_ids: vec![],
                token_scopes: Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
                allowed_channels: None,
            },
        );
        tokens.insert(
            "ws-b-token".to_string(),
            AuthContext {
                actor: ActorRef::ephemeral_user("bob-b"),
                workspace_id: Some(ws_b),
                role_ids: vec![],
                token_scopes: Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
                allowed_channels: None,
            },
        );

        let app = router(
            ServerServices::from_store(store)
                .with_auth(Arc::new(StaticTokenAuthProvider::new(tokens))),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // 1. Unauthenticated WS handshake must be rejected with 401
        let unauth_ws = connect_async(format!("ws://{addr}/v1/gateway")).await;
        assert!(unauth_ws.is_err());

        // 2. Authenticated WS scoped to ws_a connects cleanly
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = format!("ws://{addr}/v1/gateway")
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("authorization", "Bearer ws-a-token".parse().unwrap());
        let (mut ws, _) = connect_async(req).await.expect("connect ws_a");
        let _ = ws.next().await.unwrap().unwrap(); // Ready

        // 3. Send a message in ws_b (must NOT be delivered to ws_a socket) and then in ws_a
        let http = reqwest::Client::new();
        http.post(format!(
            "http://{addr}/v1/workspaces/{ws_b}/channels/{ch_b}/messages"
        ))
        .bearer_auth("ws-b-token")
        .json(&SendMessageRequest {
            author: ActorRef::ephemeral_user("bob-b"),
            content: MessageContent::plaintext("secret in ws_b"),
            thread_id: None,
            client_nonce: None,
        })
        .send()
        .await
        .unwrap();

        http.post(format!(
            "http://{addr}/v1/workspaces/{ws_a}/channels/{ch_a}/messages"
        ))
        .bearer_auth("ws-a-token")
        .json(&SendMessageRequest {
            author: ActorRef::ephemeral_user("alice-a"),
            content: MessageContent::plaintext("hello ws_a"),
            thread_id: None,
            client_nonce: None,
        })
        .send()
        .await
        .unwrap();

        // Next event received on ws_a MUST be ws_a's message, NOT ws_b's!
        let text = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let frame: ServerFrame = serde_json::from_str(&text).unwrap();
        match frame {
            ServerFrame::Event {
                workspace_id,
                payload: GatewayEvent::MessageCreated { message },
                ..
            } => {
                assert_eq!(workspace_id, ws_a);
                assert_eq!(message.content.as_plaintext(), Some("hello ws_a"));
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[tokio::test]
    async fn oidc_pkce_flow_with_rauthy_compatible_provider() {
        // Spin up a local mock Rauthy/OIDC provider that enforces PKCE S256 verification.
        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = mock_listener.local_addr().unwrap();
        let issuer = format!("http://{mock_addr}");
        let expected_challenge = Arc::new(tokio::sync::RwLock::new(String::new()));
        let challenge_for_token = expected_challenge.clone();

        let issuer_clone = issuer.clone();
        let mock_app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(move || {
                    let iss = issuer_clone.clone();
                    async move {
                        Json(serde_json::json!({
                            "issuer": iss,
                            "authorization_endpoint": format!("{iss}/authorize"),
                            "token_endpoint": format!("{iss}/token"),
                            "userinfo_endpoint": format!("{iss}/userinfo"),
                        }))
                    }
                }),
            )
            .route(
                "/token",
                post(
                    move |axum::Form(params): axum::Form<HashMap<String, String>>| {
                        let chal_lock = challenge_for_token.clone();
                        async move {
                            let verifier = params.get("code_verifier").cloned().unwrap_or_default();
                            let expected = chal_lock.read().await.clone();
                            if crate::oidc::pkce_s256_challenge(&verifier) != expected {
                                return Err(StatusCode::BAD_REQUEST);
                            }
                            Ok(Json(serde_json::json!({
                                "access_token": "rauthy-access-token-123"
                            })))
                        }
                    },
                ),
            )
            .route(
                "/userinfo",
                get(|headers: HeaderMap| async move {
                    if extract_bearer_token(&headers) != Some("rauthy-access-token-123") {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    Ok(Json(serde_json::json!({
                        "sub": "rauthy-sub-001",
                        "preferred_username": "constxife",
                        "name": "ConstXife",
                        "email": "constxife@home.example"
                    })))
                }),
            );
        tokio::spawn(async move {
            axum::serve(mock_listener, mock_app).await.unwrap();
        });

        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store)))
            .with_oidc(OidcConfig {
                provider_id: "rauthy".into(),
                issuer_url: issuer,
                client_id: "nyar-homelab".into(),
                client_secret: None, // public PKCE client
                redirect_uri: "http://127.0.0.1/v1/auth/oidc/callback".into(),
                scopes: "openid profile email".into(),
            });
        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        // 1. Start OIDC login -> receive authorize_url with PKCE S256 challenge + state
        let start: OidcStartResponse = http
            .get(format!("http://{addr}/v1/auth/oidc/start"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let parsed = reqwest::Url::parse(&start.authorize_url).unwrap();
        let challenge = parsed
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .map(|(_, v)| v.to_string())
            .expect("PKCE code_challenge present");
        *expected_challenge.write().await = challenge;

        // 2. Callback exchanges code + PKCE verifier -> creates User + nyar_sess_*
        let first: AuthTokenResponse = http
            .get(format!("http://{addr}/v1/auth/oidc/callback"))
            .query(&[("code", "auth-code-1"), ("state", start.state.as_str())])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(first.user.handle, "constxife");
        assert!(first.access_token.starts_with(SESSION_TOKEN_PREFIX));

        // 3. Replaying the same state must be rejected with 401
        let replay = http
            .get(format!("http://{addr}/v1/auth/oidc/callback"))
            .query(&[("code", "auth-code-1"), ("state", start.state.as_str())])
            .send()
            .await
            .unwrap();
        assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);

        // 4. Returned nyar_sess_* works on /v1/auth/me
        let me: AuthContext = http
            .get(format!("http://{addr}/v1/auth/me"))
            .bearer_auth(&first.access_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(me.actor.display_name(), "constxife");

        // 5. Second OIDC login maps to the exact same User ID via user_identities
        let start2: OidcStartResponse = http
            .get(format!("http://{addr}/v1/auth/oidc/start"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let parsed2 = reqwest::Url::parse(&start2.authorize_url).unwrap();
        let challenge2 = parsed2
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .map(|(_, v)| v.to_string())
            .unwrap();
        *expected_challenge.write().await = challenge2;

        let second: AuthTokenResponse = http
            .get(format!("http://{addr}/v1/auth/oidc/callback"))
            .query(&[("code", "auth-code-2"), ("state", start2.state.as_str())])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(second.user.id, first.user.id);

        // 6. Desktop loopback redirect (1-click native sign-in)
        let start3: OidcStartResponse = http
            .get(format!(
                "http://{addr}/v1/auth/oidc/start?desktop_port=43210"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let parsed3 = reqwest::Url::parse(&start3.authorize_url).unwrap();
        let challenge3 = parsed3
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .map(|(_, v)| v.to_string())
            .unwrap();
        *expected_challenge.write().await = challenge3;

        let no_redirect = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let redirect_resp = no_redirect
            .get(format!("http://{addr}/v1/auth/oidc/callback"))
            .query(&[("code", "auth-code-3"), ("state", start3.state.as_str())])
            .send()
            .await
            .unwrap();
        assert_eq!(redirect_resp.status(), StatusCode::TEMPORARY_REDIRECT);
        let loc = redirect_resp
            .headers()
            .get(axum::http::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(loc.starts_with("http://127.0.0.1:43210/callback?token=nyar_sess_"));
        assert!(loc.contains("&handle=constxife"));
    }

    #[tokio::test]
    async fn auth_endpoints_enforce_rate_limits_with_retry_after() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let limiter = Arc::new(AuthRateLimiter::new(AuthRateLimitConfig {
            window: std::time::Duration::from_secs(60),
            login_per_ip: 10,
            login_per_handle: 2,
            register_per_ip: 1,
            oidc_per_ip: 5,
            trust_proxy_headers: false,
            max_buckets: 100,
        }));
        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store)))
            .with_rate_limiter(limiter);

        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });

        let http = reqwest::Client::new();

        // 1. First registration succeeds, second from same IP gets 429 + Retry-After
        let reg1 = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "very-strong-password-1"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(reg1.status(), StatusCode::CREATED);

        let reg2 = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "bob",
                "password": "very-strong-password-2"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(reg2.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(reg2.headers().contains_key(axum::http::header::RETRY_AFTER));

        // 2. Two wrong logins return 401, third returns 429 + Retry-After (handle limit = 2)
        for _ in 0..2 {
            let bad = http
                .post(format!("http://{addr}/v1/auth/login"))
                .json(&serde_json::json!({
                    "handle": "alice",
                    "password": "wrong-password-123"
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
        }

        let throttled = http
            .post(format!("http://{addr}/v1/auth/login"))
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "very-strong-password-1"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(
            throttled
                .headers()
                .contains_key(axum::http::header::RETRY_AFTER)
        );
    }

    #[tokio::test]
    async fn db_authorizer_enforces_roles_and_channel_overrides() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_id = store.ensure_default_workspace().await.unwrap();
        let channels = store.list_channels(ws_id).await.unwrap();
        let general_id = channels[0].id;

        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store.clone())))
            .with_authorizer(Arc::new(DbAuthorizer::new(store)));

        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        // 1. First user becomes owner (ADMIN) of the default workspace automatically.
        let owner: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "owner",
                "password": "owner-strong-password"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // 2. Second user becomes member (DEFAULT_MEMBER: can send, cannot MANAGE_ROLES).
        let member: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "member",
                "password": "member-strong-password"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // Member cannot create roles -> 403
        let member_role_attempt = http
            .post(format!("http://{addr}/v1/workspaces/{ws_id}/roles"))
            .bearer_auth(&member.access_token)
            .json(&serde_json::json!({
                "name": "rogue",
                "permissions": Permissions::ADMIN
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(member_role_attempt.status(), StatusCode::FORBIDDEN);

        // Member can send in #general initially -> 201
        let send_ok = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages"
            ))
            .bearer_auth(&member.access_token)
            .json(&SendMessageRequest {
                author: ActorRef::ephemeral_user("member"),
                content: MessageContent::plaintext("hello before mute"),
                thread_id: None,
                client_nonce: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(send_ok.status(), StatusCode::CREATED);

        // 3. Owner lists roles and applies a channel override denying SEND_MESSAGES to `member`
        let roles: Vec<Role> = http
            .get(format!("http://{addr}/v1/workspaces/{ws_id}/roles"))
            .bearer_auth(&owner.access_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let member_role = roles.iter().find(|r| r.name == "member").unwrap();

        let ov_resp = http
            .put(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/overrides/{}",
                member_role.id
            ))
            .bearer_auth(&owner.access_token)
            .json(&serde_json::json!({
                "allow": 0,
                "deny": Permissions::SEND_MESSAGES
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ov_resp.status(), StatusCode::NO_CONTENT);

        // 4. Member is now blocked from sending in #general (403) while still able to read (200)
        let send_denied = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages"
            ))
            .bearer_auth(&member.access_token)
            .json(&SendMessageRequest {
                author: ActorRef::ephemeral_user("member"),
                content: MessageContent::plaintext("should be denied"),
                thread_id: None,
                client_nonce: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(send_denied.status(), StatusCode::FORBIDDEN);

        let read_ok = http
            .get(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages"
            ))
            .bearer_auth(&member.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(read_ok.status(), StatusCode::OK);

        // 5. Owner (ADMIN) bypasses channel deny and can still send -> 201
        let owner_send = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages"
            ))
            .bearer_auth(&owner.access_token)
            .json(&SendMessageRequest {
                author: ActorRef::ephemeral_user("owner"),
                content: MessageContent::plaintext("admin announcement"),
                thread_id: None,
                client_nonce: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(owner_send.status(), StatusCode::CREATED);
    }

    #[tokio::test]
    async fn message_edit_delete_and_channel_delete_enforce_author_and_admin_rbac() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_id = store.ensure_default_workspace().await.unwrap();
        let channels = store.list_channels(ws_id).await.unwrap();
        let general_id = channels[0].id;

        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store.clone())))
            .with_authorizer(Arc::new(DbAuthorizer::new(store)));

        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        let owner: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "owner",
                "password": "owner-strong-password"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let alice: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "alice-strong-password"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let bob: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "bob",
                "password": "bob-strong-password-1"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // Alice sends a message
        let msg: Message = http
            .post(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages"
            ))
            .bearer_auth(&alice.access_token)
            .json(&SendMessageRequest {
                author: ActorRef::ephemeral_user("spoofed"),
                content: MessageContent::plaintext("initial text"),
                thread_id: None,
                client_nonce: None,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        // Server stamps authenticated author, ignoring spoofed handle
        assert_eq!(msg.author.display_name(), "alice");

        // Bob cannot edit or delete Alice's message -> 403
        let bob_edit = http
            .patch(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages/{}",
                msg.id
            ))
            .bearer_auth(&bob.access_token)
            .json(&EditMessageRequest {
                content: MessageContent::plaintext("hacked"),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(bob_edit.status(), StatusCode::FORBIDDEN);

        let bob_del = http
            .delete(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages/{}",
                msg.id
            ))
            .bearer_auth(&bob.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(bob_del.status(), StatusCode::FORBIDDEN);

        // Alice edits her own message -> 200
        let edited: Message = http
            .patch(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages/{}",
                msg.id
            ))
            .bearer_auth(&alice.access_token)
            .json(&EditMessageRequest {
                content: MessageContent::plaintext("edited text"),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(edited.content.as_plaintext(), Some("edited text"));

        // Owner (workspace admin) can delete Alice's message -> 204
        let owner_del = http
            .delete(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{general_id}/messages/{}",
                msg.id
            ))
            .bearer_auth(&owner.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(owner_del.status(), StatusCode::NO_CONTENT);

        // Bob cannot delete a channel (403), Owner can (204)
        let ch2: Channel = http
            .post(format!("http://{addr}/v1/workspaces/{ws_id}/channels"))
            .bearer_auth(&owner.access_token)
            .json(&CreateChannelRequest {
                name: "temp-room".into(),
                kind: nyar_core::ChannelKind::Text,
                encrypted: false,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        let bob_del_ch = http
            .delete(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{}",
                ch2.id
            ))
            .bearer_auth(&bob.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(bob_del_ch.status(), StatusCode::FORBIDDEN);

        let owner_del_ch = http
            .delete(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{}",
                ch2.id
            ))
            .bearer_auth(&owner.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(owner_del_ch.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn session_management_lists_metadata_and_revokes_devices() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        store.ensure_default_workspace().await.unwrap();
        let limiter = Arc::new(AuthRateLimiter::new(AuthRateLimitConfig {
            trust_proxy_headers: true,
            ..Default::default()
        }));
        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store.clone())))
            .with_authorizer(Arc::new(DbAuthorizer::new(store)))
            .with_rate_limiter(limiter);

        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });

        let http = reqwest::Client::new();

        // 1. Register from Linux desktop behind proxy with geo header
        let s1: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .header("x-forwarded-for", "198.51.100.10")
            .header("x-geo-location", "DE / Frankfurt")
            .header("user-agent", "nyar-cosmic/0.1")
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "alice-strong-password",
                "device_name": "nyar COSMIC · laptop"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // 2. Second login from phone
        let s2: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/login"))
            .header("x-forwarded-for", "203.0.113.42")
            .header("cf-ipcountry", "NL")
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "alice-strong-password",
                "device_name": "nyar iOS · iPhone"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // 3. List sessions from s1 -> sees both, s1 is marked is_current
        let sessions: Vec<SessionInfo> = http
            .get(format!("http://{addr}/v1/auth/sessions"))
            .bearer_auth(&s1.access_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sessions.len(), 2);
        let current = sessions.iter().find(|s| s.is_current).unwrap();
        assert_eq!(current.device_name.as_deref(), Some("nyar COSMIC · laptop"));
        assert_eq!(current.ip_address.as_deref(), Some("198.51.100.10"));
        assert_eq!(current.location.as_deref(), Some("DE / Frankfurt"));

        let phone = sessions.iter().find(|s| !s.is_current).unwrap();
        assert_eq!(phone.device_name.as_deref(), Some("nyar iOS · iPhone"));
        assert_eq!(phone.location.as_deref(), Some("NL"));

        // 4. Another user (bob) cannot revoke alice's phone session -> 404
        let bob: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "bob",
                "password": "bob-strong-password-1"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let bob_attempt = http
            .delete(format!("http://{addr}/v1/auth/sessions/{}", phone.id))
            .bearer_auth(&bob.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(bob_attempt.status(), StatusCode::NOT_FOUND);

        // 5. Alice revokes her phone session -> phone token stops working (401), laptop still works (200)
        let revoke_phone = http
            .delete(format!("http://{addr}/v1/auth/sessions/{}", phone.id))
            .bearer_auth(&s1.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(revoke_phone.status(), StatusCode::NO_CONTENT);

        let phone_me = http
            .get(format!("http://{addr}/v1/auth/me"))
            .bearer_auth(&s2.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(phone_me.status(), StatusCode::UNAUTHORIZED);

        let laptop_me = http
            .get(format!("http://{addr}/v1/auth/me"))
            .bearer_auth(&s1.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(laptop_me.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn local_auth_disabled_blocks_login_and_register() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let services = ServerServices::from_store(store).with_local_auth(false);
        let app = router(services);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        let providers: serde_json::Value = http
            .get(format!("http://{addr}/v1/auth/providers"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(providers["local"], serde_json::json!(false));

        let reg = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "alice-strong-password"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(reg.status(), StatusCode::FORBIDDEN);

        let login = http
            .post(format!("http://{addr}/v1/auth/login"))
            .json(&serde_json::json!({
                "handle": "alice",
                "password": "alice-strong-password"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn workspace_scoped_member_profile_update_and_isolation() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store.clone())))
            .with_authorizer(Arc::new(DbAuthorizer::new(store)));
        let app = router(services);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        // Register user Alice with global display name "Alice Global"
        let reg: serde_json::Value = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "alice",
                "display_name": "Alice Global",
                "password": "alice-strong-password"
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let token = reg["access_token"].as_str().unwrap().to_string();

        // Create two workspaces: ws_a and ws_b
        let ws_a: Workspace = http
            .post(format!("http://{addr}/v1/workspaces"))
            .bearer_auth(&token)
            .json(&CreateWorkspaceRequest {
                slug: "ops-a".into(),
                name: "Ops A".into(),
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let ws_b: Workspace = http
            .post(format!("http://{addr}/v1/workspaces"))
            .bearer_auth(&token)
            .json(&CreateWorkspaceRequest {
                slug: "ops-b".into(),
                name: "Ops B".into(),
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();

        // Upload an avatar blob in ws_a via two-phase init -> PUT -> complete
        let avatar_bytes = vec![0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4];
        let avatar_sha = nyar_crypto::sha256_hex(&avatar_bytes);
        let init_avatar: InitUploadResponse = http
            .post(format!(
                "http://{addr}/v1/workspaces/{}/blobs/init",
                ws_a.id
            ))
            .bearer_auth(&token)
            .json(&InitUploadRequest {
                filename: "avatar.png".into(),
                mime_type: "image/png".into(),
                size_bytes: avatar_bytes.len() as u64,
                sha256: avatar_sha.clone(),
                channel_id: None,
                encrypted: false,
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let upload_path = init_avatar.upload_url.expect("local upload path");
        http.put(format!("http://{addr}{upload_path}"))
            .bearer_auth(&token)
            .body(avatar_bytes)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        http.post(format!(
            "http://{addr}/v1/workspaces/{}/blobs/{}/complete",
            ws_a.id, init_avatar.attachment.id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

        // Update profile in ws_a
        let updated: WorkspaceMemberInfo = http
            .patch(format!(
                "http://{addr}/v1/workspaces/{}/members/me/profile",
                ws_a.id
            ))
            .bearer_auth(&token)
            .json(&UpdateMemberProfileRequest {
                display_name: Some("Alice On-Call".into()),
                nickname: Some("@alice_sre".into()),
                avatar_blob_sha256: Some(avatar_sha.clone()),
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(updated.handle, "alice");
        assert_eq!(updated.display_name, "Alice On-Call");
        assert_eq!(updated.nickname.as_deref(), Some("alice_sre"));
        assert_eq!(
            updated.avatar_blob_sha256.as_deref(),
            Some(avatar_sha.as_str())
        );

        // Verify ws_b still has global profile (isolated per workspace)
        let members_b: Vec<WorkspaceMemberInfo> = http
            .get(format!("http://{addr}/v1/workspaces/{}/members", ws_b.id))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(members_b.len(), 1);
        assert_eq!(members_b[0].display_name, "Alice Global");
        assert_eq!(members_b[0].nickname, None);
        assert_eq!(members_b[0].avatar_blob_sha256, None);

        // Invalid nickname or sha256 returns 400
        let bad_nick = http
            .patch(format!(
                "http://{addr}/v1/workspaces/{}/members/me/profile",
                ws_a.id
            ))
            .bearer_auth(&token)
            .json(&UpdateMemberProfileRequest {
                display_name: None,
                nickname: Some("bad nick!".into()),
                avatar_blob_sha256: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(bad_nick.status(), StatusCode::BAD_REQUEST);

        let bad_sha = http
            .patch(format!(
                "http://{addr}/v1/workspaces/{}/members/me/profile",
                ws_a.id
            ))
            .bearer_auth(&token)
            .json(&UpdateMemberProfileRequest {
                display_name: None,
                nickname: None,
                avatar_blob_sha256: Some("not-a-sha256".into()),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(bad_sha.status(), StatusCode::BAD_REQUEST);

        // Clearing overrides reverts display_name to global and clears nickname + avatar
        let cleared: WorkspaceMemberInfo = http
            .patch(format!(
                "http://{addr}/v1/workspaces/{}/members/me/profile",
                ws_a.id
            ))
            .bearer_auth(&token)
            .json(&UpdateMemberProfileRequest {
                display_name: Some(String::new()),
                nickname: Some(String::new()),
                avatar_blob_sha256: Some(String::new()),
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cleared.display_name, "Alice Global");
        assert_eq!(cleared.nickname, None);
        assert_eq!(cleared.avatar_blob_sha256, None);
    }

    #[tokio::test]
    async fn readyz_and_graceful_ws_drain_reject_new_and_close_active() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let _ws_id = store.ensure_default_workspace().await.unwrap();
        let services = ServerServices::from_store(store);
        let control = services.clone();
        let app = router(services);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();
        let ready = http
            .get(format!("http://{addr}/readyz"))
            .send()
            .await
            .unwrap();
        assert_eq!(ready.status(), StatusCode::OK);

        let (mut ws, _) = connect_async(format!("ws://{addr}/v1/gateway"))
            .await
            .expect("connect ws");
        let _ = ws.next().await.unwrap().unwrap(); // Ready
        assert_eq!(control.active_ws_connections(), 1);

        // Trigger graceful drain
        control.begin_drain();

        let draining = http
            .get(format!("http://{addr}/readyz"))
            .send()
            .await
            .unwrap();
        assert_eq!(draining.status(), StatusCode::SERVICE_UNAVAILABLE);

        // New WebSocket upgrades must be rejected while draining
        let rejected = connect_async(format!("ws://{addr}/v1/gateway")).await;
        assert!(rejected.is_err());

        // Active socket receives Close(1001 Going Away)
        let close_msg = ws.next().await.unwrap().unwrap();
        match close_msg {
            tokio_tungstenite::tungstenite::Message::Close(Some(frame)) => {
                assert_eq!(
                    frame.code,
                    tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away
                );
            }
            other => panic!("expected Close(1001), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn max_ws_connections_enforces_admission_limit_and_releases_on_drop() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let _ws_id = store.ensure_default_workspace().await.unwrap();
        let services = ServerServices::from_store(store).with_max_ws_connections(1);
        let control = services.clone();
        let app = router(services);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let (mut ws1, _) = connect_async(format!("ws://{addr}/v1/gateway"))
            .await
            .expect("first ws admitted");
        let _ = ws1.next().await.unwrap().unwrap(); // Ready
        assert_eq!(control.active_ws_connections(), 1);

        // Second concurrent connection exceeds max_ws_connections(1)
        let ws2 = connect_async(format!("ws://{addr}/v1/gateway")).await;
        assert!(ws2.is_err());

        // Closing first connection releases the slot
        let _ = ws1.close(None).await;
        drop(ws1);
        for _ in 0..20 {
            if control.active_ws_connections() == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(control.active_ws_connections(), 0);

        let (mut ws3, _) = connect_async(format!("ws://{addr}/v1/gateway"))
            .await
            .expect("slot released after drop");
        let _ = ws3.next().await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn blob_download_redirects_when_storage_provides_presigned_url() {
        struct RedirectBlobStorage;

        #[async_trait::async_trait]
        impl BlobStorage for RedirectBlobStorage {
            async fn put(
                &self,
                workspace_id: EntityId,
                data: Vec<u8>,
            ) -> Result<BlobMeta, BlobError> {
                Ok(BlobMeta {
                    workspace_id,
                    sha256: nyar_crypto::sha256_hex(&data),
                    size: data.len(),
                })
            }

            async fn get(
                &self,
                _workspace_id: EntityId,
                _sha256: &str,
            ) -> Result<Option<Vec<u8>>, BlobError> {
                panic!("get() must not be called when download_redirect_url returns Some");
            }

            async fn download_redirect_url(
                &self,
                workspace_id: EntityId,
                sha256: &str,
            ) -> Result<Option<String>, BlobError> {
                Ok(Some(format!(
                    "https://cdn.example.invalid/{workspace_id}/{sha256}?sig=test"
                )))
            }
        }

        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_id = store.ensure_default_workspace().await.unwrap();
        let app =
            router(ServerServices::from_store(store).with_blobs(Arc::new(RedirectBlobStorage)));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let sha = nyar_crypto::sha256_hex(b"hello-cloud");
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let resp = http
            .get(format!("http://{addr}/v1/workspaces/{ws_id}/blobs/{sha}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            resp.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some(format!("https://cdn.example.invalid/{ws_id}/{sha}?sig=test").as_str())
        );
    }

    #[tokio::test]
    async fn ws_idle_timeout_reaps_silent_connections() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let _ws_id = store.ensure_default_workspace().await.unwrap();
        let services = ServerServices::from_store(store).with_ws_heartbeat(
            std::time::Duration::from_millis(25),
            std::time::Duration::from_millis(75),
        );
        let control = services.clone();
        let app = router(services);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let (mut ws, _) = connect_async(format!("ws://{addr}/v1/gateway"))
            .await
            .expect("connect ws");
        let _ = ws.next().await.unwrap().unwrap(); // Ready
        assert_eq!(control.active_ws_connections(), 1);

        // Stop polling `ws` to simulate a half-open / dead client that stops replying to Pings.
        for _ in 0..25 {
            if control.active_ws_connections() == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            control.active_ws_connections(),
            0,
            "expected idle WebSocket to be reaped by server"
        );
        drop(ws);
    }

    #[tokio::test]
    async fn self_hosted_admin_invites_read_cursors_attachment_gc_and_maintenance() {
        let store = Arc::new(SqliteStore::in_memory().await.unwrap());
        let ws_id = store.ensure_default_workspace().await.unwrap();
        let ch_id = store.list_channels(ws_id).await.unwrap()[0].id;
        let services = ServerServices::from_store(store.clone())
            .with_auth(Arc::new(DbAuthProvider::new(store.clone())))
            .with_authorizer(Arc::new(DbAuthorizer::new(store.clone())));
        let svc_handle = services.clone();
        let app = router(services);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();

        // Register owner (first user) and bob (second user)
        let owner_resp: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "owner",
                "password": "StrongPassword123!",
                "display_name": "Owner",
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();

        let bob_resp: AuthTokenResponse = http
            .post(format!("http://{addr}/v1/auth/register"))
            .json(&serde_json::json!({
                "handle": "bob",
                "password": "StrongPassword123!",
                "display_name": "Bob",
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();

        // Owner creates a second workspace + 1-use invite; Bob accepts it
        let ws2: Workspace = http
            .post(format!("http://{addr}/v1/workspaces"))
            .bearer_auth(&owner_resp.access_token)
            .json(&CreateWorkspaceRequest {
                slug: "ops-team".into(),
                name: "Ops Team".into(),
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();

        let invite: WorkspaceInvite = http
            .post(format!("http://{addr}/v1/workspaces/{}/invites", ws2.id))
            .bearer_auth(&owner_resp.access_token)
            .json(&serde_json::json!({ "max_uses": 1, "expires_in_hours": 24 }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();

        let accepted: AcceptInviteResponse = http
            .post(format!("http://{addr}/v1/invites/{}/accept", invite.code))
            .bearer_auth(&bob_resp.access_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(accepted.workspace_id, ws2.id);

        // Second use of single-use invite must return 404
        let reused = http
            .post(format!("http://{addr}/v1/invites/{}/accept", invite.code))
            .bearer_auth(&bob_resp.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(reused.status(), StatusCode::NOT_FOUND);

        // Read cursor upsert + list
        let cursor: ReadCursor = http
            .put(format!(
                "http://{addr}/v1/workspaces/{ws_id}/channels/{ch_id}/read-cursor"
            ))
            .bearer_auth(&owner_resp.access_token)
            .json(&serde_json::json!({ "last_read_seq": 42 }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cursor.last_read_seq, 42);

        let cursors: Vec<ReadCursor> = http
            .get(format!("http://{addr}/v1/workspaces/{ws_id}/read-cursors"))
            .bearer_auth(&owner_resp.access_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cursors.len(), 1);
        assert_eq!(cursors[0].last_read_seq, 42);

        // Upload + download via channel-scoped /attachments/{id}/download + delete attachment -> physical blob must be GC'd
        let data = b"ephemeral-report".to_vec();
        let sha = nyar_crypto::sha256_hex(&data);
        let init: InitUploadResponse = http
            .post(format!("http://{addr}/v1/workspaces/{ws_id}/blobs/init"))
            .bearer_auth(&owner_resp.access_token)
            .json(&InitUploadRequest {
                filename: "ephemeral.txt".into(),
                mime_type: "text/plain".into(),
                size_bytes: data.len() as u64,
                sha256: sha.clone(),
                channel_id: Some(ch_id),
                encrypted: false,
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        http.put(format!("http://{addr}{}", init.upload_url.unwrap()))
            .bearer_auth(&owner_resp.access_token)
            .body(data)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        http.post(format!(
            "http://{addr}/v1/workspaces/{ws_id}/blobs/{}/complete",
            init.attachment.id
        ))
        .bearer_auth(&owner_resp.access_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

        let dl_att = http
            .get(format!(
                "http://{addr}/v1/workspaces/{ws_id}/attachments/{}/download",
                init.attachment.id
            ))
            .bearer_auth(&owner_resp.access_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(dl_att.as_ref(), b"ephemeral-report");

        let del_resp = http
            .delete(format!(
                "http://{addr}/v1/workspaces/{ws_id}/attachments/{}",
                init.attachment.id
            ))
            .bearer_auth(&owner_resp.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

        // Blob must now return 404 after GC
        let gone = http
            .get(format!("http://{addr}/v1/workspaces/{ws_id}/blobs/{sha}"))
            .bearer_auth(&owner_resp.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(gone.status(), StatusCode::NOT_FOUND);

        // Owner kicks Bob from ws2
        let kick = http
            .delete(format!(
                "http://{addr}/v1/workspaces/{}/members/{}",
                ws2.id, bob_resp.user.id
            ))
            .bearer_auth(&owner_resp.access_token)
            .send()
            .await
            .unwrap();
        assert_eq!(kick.status(), StatusCode::NO_CONTENT);

        // Maintenance GC pass succeeds cleanly
        let report = gc::run_maintenance_once(&svc_handle, &gc::MaintenanceConfig::default())
            .await
            .expect("local lock acquired");
        assert_eq!(report.pruned_tmp_blobs, 0);
    }

    #[tokio::test]
    async fn presence_and_typing_endpoints_broadcast_ephemeral_events() {
        let store = Arc::new(InMemoryStore::default());
        let services = ServerServices::from_store(store.clone());
        let bus = services.bus.clone();
        let app = router(services);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();
        let ws: Workspace = http
            .post(format!("http://{addr}/v1/workspaces"))
            .header("x-nyar-user", "alice")
            .json(&CreateWorkspaceRequest {
                name: "Live".into(),
                slug: "live".into(),
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let ch: Channel = http
            .post(format!("http://{addr}/v1/workspaces/{}/channels", ws.id))
            .header("x-nyar-user", "alice")
            .json(&CreateChannelRequest {
                name: "general".into(),
                kind: nyar_core::ChannelKind::Text,
                encrypted: false,
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();

        let (sink, mut sub) = crate::bus::EventSubscription::channel(16);
        bus.subscribe_workspace(ws.id, sink).await;

        // PUT /presence updates state and emits ephemeral PresenceChanged (seq == 0)
        let put_resp = http
            .put(format!("http://{addr}/v1/workspaces/{}/presence", ws.id))
            .header("x-nyar-user", "alice")
            .json(&UpdatePresenceRequest {
                status: nyar_protocol::PresenceState::Focus,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(put_resp.status(), StatusCode::NO_CONTENT);

        let list: Vec<UserPresence> = http
            .get(format!("http://{addr}/v1/workspaces/{}/presence", ws.id))
            .header("x-nyar-user", "alice")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].handle, "alice");
        assert_eq!(list[0].status, nyar_protocol::PresenceState::Focus);

        let ev1 = sub.recv().await.unwrap();
        match ev1 {
            crate::bus::BusDelivery::Event(p) => {
                assert_eq!(p.event.seq, 0);
                assert!(matches!(
                    p.event.payload,
                    GatewayEvent::PresenceChanged {
                        status: nyar_protocol::PresenceState::Focus,
                        ..
                    }
                ));
            }
            other => panic!("unexpected bus delivery: {other:?}"),
        }

        // POST /typing emits ephemeral TypingStarted (seq == 0)
        let typing_resp = http
            .post(format!(
                "http://{addr}/v1/workspaces/{}/channels/{}/typing",
                ws.id, ch.id
            ))
            .header("x-nyar-user", "alice")
            .send()
            .await
            .unwrap();
        assert_eq!(typing_resp.status(), StatusCode::NO_CONTENT);

        let ev2 = sub.recv().await.unwrap();
        match ev2 {
            crate::bus::BusDelivery::Event(p) => {
                assert_eq!(p.event.seq, 0);
                assert!(matches!(
                    p.event.payload,
                    GatewayEvent::TypingStarted { channel_id, .. } if channel_id == ch.id
                ));
            }
            other => panic!("unexpected bus delivery: {other:?}"),
        }
    }
}
