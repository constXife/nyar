use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::HeaderMap;
use nyar_core::{ActorRef, AuthContext, EntityId, Permissions};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("missing or invalid credentials")]
    Unauthorized,
    #[error("auth provider error: {0}")]
    Internal(String),
}

/// Object-safe authentication seam ("who is calling?").
/// OSS uses local sessions / App tokens; Cloud/EE plugs in OIDC, SAML, or STS JWT verification.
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
}

/// Permissive development auth provider for local `NYAR_DEMO=1` / unauthenticated self-hosted testing.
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

/// Bearer-token auth provider backed by an in-memory map (useful for App tokens & tests).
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
        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(AuthError::Unauthorized)?;
        let token = auth
            .strip_prefix("Bearer ")
            .ok_or(AuthError::Unauthorized)?;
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
