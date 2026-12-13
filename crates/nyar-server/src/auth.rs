use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::HeaderMap;
use chrono::Utc;
use nyar_core::{ActorRef, AuthContext, EntityId, Permissions, evaluate_rbac};
use nyar_db::{AuthStore, RbacStore};
use thiserror::Error;

pub const SESSION_TOKEN_PREFIX: &str = "nyar_sess_";
pub const APP_TOKEN_PREFIX: &str = "nyar_app_";

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("missing or invalid credentials")]
    Unauthorized,
    #[error("auth provider error: {0}")]
    Internal(String),
}

/// Server-level registration policy for local accounts.
#[derive(Debug, Clone)]
pub enum RegistrationPolicy {
    Open,
    /// Requires matching invite code (stored as SHA-256 hash, compared in constant time).
    InviteOnly {
        invite_code_hash: String,
    },
    /// Local registration disabled (e.g. SSO/SCIM-only Enterprise deployments).
    Disabled,
}

impl RegistrationPolicy {
    pub fn invite_only(code: &str) -> Self {
        Self::InviteOnly {
            invite_code_hash: nyar_crypto::sha256_hex(code.as_bytes()),
        }
    }

    pub fn allows(&self, provided_invite: Option<&str>) -> bool {
        match self {
            Self::Open => true,
            Self::Disabled => false,
            Self::InviteOnly { invite_code_hash } => {
                let Some(code) = provided_invite else {
                    return false;
                };
                let candidate_hash = nyar_crypto::sha256_hex(code.as_bytes());
                constant_time_eq(candidate_hash.as_bytes(), invite_code_hash.as_bytes())
            }
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// Object-safe authentication seam ("who is calling?").
/// OSS uses `DbAuthProvider` (hashed sessions + App tokens); Cloud/EE plugs in OIDC, SAML, or STS JWT.
#[async_trait]
pub trait AuthProvider: Send + Sync {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<AuthContext, AuthError>;
}

/// Object-safe authorization seam ("is this caller allowed?").
/// OSS uses RBAC + Channel Overrides + Capability/STS Scopes; Cloud/EE can plug in ABAC (Cedar/CEL).
#[async_trait]
pub trait Authorizer: Send + Sync {
    async fn authorize(
        &self,
        ctx: &AuthContext,
        workspace_id: EntityId,
        required_perm: u64,
        channel_id: Option<EntityId>,
    ) -> bool;

    /// Optional cache-invalidation hook invoked after RBAC mutations (role changes, overrides,
    /// member additions/removals). Single-node `DbAuthorizer` uses the default no-op; Cloud
    /// `CachedAuthorizer` evicts local entries and broadcasts invalidation via NATS.
    async fn invalidate_workspace(&self, _workspace_id: EntityId) {}
}

/// Production-ready fail-closed auth provider backed by `AuthStore` (`nyar_sess_*` + `nyar_app_*`).
/// Only SHA-256 hashes are looked up; raw tokens are never stored in the database.
#[derive(Clone)]
pub struct DbAuthProvider {
    auth_store: Arc<dyn AuthStore>,
}

impl DbAuthProvider {
    pub fn new(auth_store: Arc<dyn AuthStore>) -> Self {
        Self { auth_store }
    }
}

#[async_trait]
impl AuthProvider for DbAuthProvider {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<AuthContext, AuthError> {
        let token = extract_bearer_token(headers).ok_or(AuthError::Unauthorized)?;
        let token_hash = nyar_crypto::sha256_hex(token.as_bytes());
        let now = Utc::now();

        if token.starts_with(SESSION_TOKEN_PREFIX) {
            let sess = self
                .auth_store
                .get_session_by_hash(&token_hash)
                .await
                .map_err(|e| AuthError::Internal(e.to_string()))?
                .ok_or(AuthError::Unauthorized)?;
            if sess.revoked_at.is_some() || sess.expires_at <= now {
                return Err(AuthError::Unauthorized);
            }
            // Throttled last_seen_at update (at most once every 5 minutes) to avoid write amplification.
            if now.signed_duration_since(sess.last_seen_at) >= chrono::Duration::minutes(5) {
                let _ = self
                    .auth_store
                    .touch_session_last_seen(&token_hash, now)
                    .await;
            }
            let user = self
                .auth_store
                .get_user_by_id(sess.user_id)
                .await
                .map_err(|e| AuthError::Internal(e.to_string()))?
                .ok_or(AuthError::Unauthorized)?;
            return Ok(AuthContext {
                actor: ActorRef::User {
                    id: user.id,
                    handle: user.handle,
                },
                workspace_id: None,
                role_ids: Vec::new(),
                token_scopes: Some(u64::MAX),
                allowed_channels: None,
            });
        }

        if token.starts_with(APP_TOKEN_PREFIX) {
            let tok = self
                .auth_store
                .get_app_token_by_hash(&token_hash)
                .await
                .map_err(|e| AuthError::Internal(e.to_string()))?
                .ok_or(AuthError::Unauthorized)?;
            if tok.revoked_at.is_some() || tok.expires_at.is_some_and(|exp| exp <= now) {
                return Err(AuthError::Unauthorized);
            }
            return Ok(AuthContext {
                actor: ActorRef::App {
                    app_id: tok.app_id,
                    installation_id: tok.installation_id,
                    name: tok.name,
                    category: None,
                    delegated_by: None,
                },
                workspace_id: Some(tok.workspace_id),
                role_ids: Vec::new(),
                token_scopes: Some(tok.scopes),
                allowed_channels: tok.allowed_channels,
            });
        }

        Err(AuthError::Unauthorized)
    }
}

/// Permissive development auth provider for local `NYAR_DEMO=1` / `NYAR_DEV_AUTH=1` only.
#[derive(Debug, Default, Clone)]
pub struct DevAuthProvider;

#[async_trait]
impl AuthProvider for DevAuthProvider {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<AuthContext, AuthError> {
        let handle = headers
            .get("x-nyar-user")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("dev");
        Ok(AuthContext {
            actor: ActorRef::ephemeral_user(handle),
            workspace_id: None,
            role_ids: Vec::new(),
            token_scopes: Some(u64::MAX),
            allowed_channels: None,
        })
    }
}

/// Bearer-token auth provider backed by an in-memory map (useful for unit tests).
#[derive(Debug, Default, Clone)]
pub struct StaticTokenAuthProvider {
    tokens: Arc<HashMap<String, AuthContext>>,
}

impl StaticTokenAuthProvider {
    pub fn new(tokens: HashMap<String, AuthContext>) -> Self {
        Self {
            tokens: Arc::new(tokens),
        }
    }
}

#[async_trait]
impl AuthProvider for StaticTokenAuthProvider {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<AuthContext, AuthError> {
        let token = extract_bearer_token(headers).ok_or(AuthError::Unauthorized)?;
        self.tokens
            .get(token)
            .cloned()
            .ok_or(AuthError::Unauthorized)
    }
}

/// Default capability/scope authorizer enforcing workspace scope, channel allowlist, and token scopes.
#[derive(Debug, Default, Clone)]
pub struct DefaultAuthorizer;

#[async_trait]
impl Authorizer for DefaultAuthorizer {
    async fn authorize(
        &self,
        ctx: &AuthContext,
        workspace_id: EntityId,
        required_perm: u64,
        channel_id: Option<EntityId>,
    ) -> bool {
        if let Some(scoped_ws) = ctx.workspace_id
            && scoped_ws != workspace_id
        {
            return false;
        }
        if let (Some(allowed), Some(ch_id)) = (&ctx.allowed_channels, channel_id)
            && !allowed.contains(&ch_id)
        {
            return false;
        }
        let scopes = ctx.token_scopes.unwrap_or(Permissions::DEFAULT_MEMBER);
        (scopes & required_perm) == required_perm
    }
}

/// Persistent RBAC + channel-override + App/STS capability authorizer backed by `RbacStore`.
/// Fail-closed: users with no roles in a workspace are denied (`false`).
#[derive(Clone)]
pub struct DbAuthorizer {
    rbac: Arc<dyn RbacStore>,
}

impl DbAuthorizer {
    pub fn new(rbac: Arc<dyn RbacStore>) -> Self {
        Self { rbac }
    }
}

#[async_trait]
impl Authorizer for DbAuthorizer {
    async fn authorize(
        &self,
        ctx: &AuthContext,
        workspace_id: EntityId,
        required_perm: u64,
        channel_id: Option<EntityId>,
    ) -> bool {
        match &ctx.actor {
            ActorRef::App { .. } => {
                DefaultAuthorizer
                    .authorize(ctx, workspace_id, required_perm, channel_id)
                    .await
            }
            ActorRef::User { id, .. } => {
                let Ok(mut role_ids) = self.rbac.list_member_role_ids(workspace_id, *id).await
                else {
                    return false;
                };
                for extra in &ctx.role_ids {
                    if !role_ids.contains(extra) {
                        role_ids.push(*extra);
                    }
                }
                if role_ids.is_empty() {
                    return false;
                }
                let Ok(roles) = self.rbac.list_roles(workspace_id).await else {
                    return false;
                };
                let overrides = match channel_id {
                    Some(ch_id) => match self.rbac.list_channel_overrides(ch_id).await {
                        Ok(ovs) => ovs,
                        Err(_) => return false,
                    },
                    None => Vec::new(),
                };
                let effective = AuthContext {
                    actor: ctx.actor.clone(),
                    workspace_id: ctx.workspace_id,
                    role_ids,
                    token_scopes: ctx.token_scopes,
                    allowed_channels: ctx.allowed_channels.clone(),
                };
                evaluate_rbac(
                    &effective,
                    workspace_id,
                    &roles,
                    &overrides,
                    required_perm,
                    channel_id,
                )
            }
        }
    }
}
