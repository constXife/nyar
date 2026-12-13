use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::RwLock;

#[derive(Debug, Error)]
pub enum OidcError {
    #[error("OIDC is not configured on this server")]
    NotConfigured,
    #[error("invalid or expired OIDC state")]
    InvalidState,
    #[error("OIDC discovery/exchange error: {0}")]
    Upstream(String),
}

/// Configuration for any standard OIDC provider (Rauthy, Authentik, Keycloak, Google, Okta, Entra ID).
#[derive(Debug, Clone)]
pub struct OidcConfig {
    /// Logical provider id persisted in `user_identities.provider_id` (e.g. `"rauthy"`).
    pub provider_id: String,
    /// Issuer base URL (e.g. `https://auth.home.example/auth/v1`).
    pub issuer_url: String,
    pub client_id: String,
    /// Optional for public PKCE clients (Rauthy supports both public PKCE and confidential clients).
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    /// Scopes requested from IdP (defaults to `"openid profile email"`).
    pub scopes: String,
}

impl OidcConfig {
    /// Reads OIDC configuration from environment variables (`NYAR_OIDC_ISSUER`, `NYAR_OIDC_CLIENT_ID`,
    /// `NYAR_OIDC_REDIRECT_URI`, optional `NYAR_OIDC_CLIENT_SECRET`, `NYAR_OIDC_PROVIDER_ID`).
    pub fn from_env() -> Option<Self> {
        let issuer_url = std::env::var("NYAR_OIDC_ISSUER").ok()?;
        let client_id = std::env::var("NYAR_OIDC_CLIENT_ID").ok()?;
        let redirect_uri = std::env::var("NYAR_OIDC_REDIRECT_URI").ok()?;
        let client_secret = std::env::var("NYAR_OIDC_CLIENT_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let provider_id = std::env::var("NYAR_OIDC_PROVIDER_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "oidc".to_string());
        let scopes = std::env::var("NYAR_OIDC_SCOPES")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "openid profile email".to_string());

        Some(Self {
            provider_id,
            issuer_url: issuer_url.trim_end_matches('/').to_string(),
            client_id,
            client_secret,
            redirect_uri,
            scopes,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
struct DiscoveryDocument {
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingAuthState {
    pub code_verifier: String,
    pub desktop_port: Option<u16>,
    pub expires_at: DateTime<Utc>,
}

/// Object-safe ephemeral state store for OIDC PKCE/CSRF flows.
/// Self-hosted uses [`InMemoryOidcStateStore`]; Cloud plugs in Redis/DB so callbacks
/// succeed across any stateless node without sticky sessions.
#[async_trait]
pub trait OidcStateStore: Send + Sync {
    async fn insert(&self, state: String, pending: PendingAuthState) -> Result<(), OidcError>;
    async fn take(&self, state: &str) -> Result<Option<PendingAuthState>, OidcError>;
}

/// Single-node in-memory OIDC state store for self-hosted deployments.
#[derive(Default)]
pub struct InMemoryOidcStateStore {
    states: RwLock<HashMap<String, PendingAuthState>>,
}

#[async_trait]
impl OidcStateStore for InMemoryOidcStateStore {
    async fn insert(&self, state: String, pending: PendingAuthState) -> Result<(), OidcError> {
        let now = Utc::now();
        let mut guard = self.states.write().await;
        guard.retain(|_, v| v.expires_at > now);
        guard.insert(state, pending);
        Ok(())
    }

    async fn take(&self, state: &str) -> Result<Option<PendingAuthState>, OidcError> {
        Ok(self.states.write().await.remove(state))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcStartResponse {
    pub authorize_url: String,
    pub state: String,
}

#[derive(Debug, Deserialize)]
struct TokenExchangeResponse {
    access_token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OidcUserInfo {
    pub sub: String,
    #[serde(default)]
    pub preferred_username: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

/// Standards-compliant OIDC Authorization Code + PKCE (S256) adapter.
#[derive(Clone)]
pub struct OidcAdapter {
    config: OidcConfig,
    http: reqwest::Client,
    discovery: Arc<RwLock<Option<DiscoveryDocument>>>,
    state_store: Arc<dyn OidcStateStore>,
}

impl OidcAdapter {
    pub fn new(config: OidcConfig) -> Self {
        Self::with_state_store(config, Arc::new(InMemoryOidcStateStore::default()))
    }

    pub fn with_state_store(config: OidcConfig, state_store: Arc<dyn OidcStateStore>) -> Self {
        Self {
            config,
            http: reqwest::Client::new(),
            discovery: Arc::new(RwLock::new(None)),
            state_store,
        }
    }

    pub fn provider_id(&self) -> &str {
        &self.config.provider_id
    }

    async fn discover(&self) -> Result<DiscoveryDocument, OidcError> {
        if let Some(doc) = self.discovery.read().await.clone() {
            return Ok(doc);
        }
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.config.issuer_url.trim_end_matches('/')
        );
        let doc: DiscoveryDocument = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| OidcError::Upstream(e.to_string()))?
            .error_for_status()
            .map_err(|e| OidcError::Upstream(e.to_string()))?
            .json()
            .await
            .map_err(|e| OidcError::Upstream(e.to_string()))?;

        *self.discovery.write().await = Some(doc.clone());
        Ok(doc)
    }

    /// Generates an Authorization Code + PKCE (S256) redirect URL and stores single-use CSRF state.
    /// When `desktop_port` is set (non-privileged loopback port >= 1024), the callback redirects
    /// the browser to `http://127.0.0.1:{desktop_port}/callback` for 1-click native desktop sign-in.
    pub async fn start_login(
        &self,
        desktop_port: Option<u16>,
    ) -> Result<OidcStartResponse, OidcError> {
        let doc = self.discover().await?;
        let state = nyar_crypto::generate_prefixed_token("");
        let code_verifier = nyar_crypto::generate_prefixed_token("");
        let code_challenge = pkce_s256_challenge(&code_verifier);
        let validated_port = desktop_port.filter(|&p| p >= 1024);

        // Store single-use PKCE/CSRF state (10-minute TTL).
        let now = Utc::now();
        self.state_store
            .insert(
                state.clone(),
                PendingAuthState {
                    code_verifier,
                    desktop_port: validated_port,
                    expires_at: now + Duration::minutes(10),
                },
            )
            .await?;

        let mut url = reqwest::Url::parse(&doc.authorization_endpoint)
            .map_err(|e| OidcError::Upstream(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.config.client_id)
            .append_pair("redirect_uri", &self.config.redirect_uri)
            .append_pair("scope", &self.config.scopes)
            .append_pair("state", &state)
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256");

        Ok(OidcStartResponse {
            authorize_url: url.to_string(),
            state,
        })
    }

    /// Consumes single-use `state`, exchanges `code` + PKCE `code_verifier`, and fetches `/userinfo`.
    /// Returns `(userinfo, desktop_port)` so native desktop clients can receive a loopback redirect.
    pub async fn exchange_callback(
        &self,
        code: &str,
        state: &str,
    ) -> Result<(OidcUserInfo, Option<u16>), OidcError> {
        let pending = self
            .state_store
            .take(state)
            .await?
            .ok_or(OidcError::InvalidState)?;
        if pending.expires_at <= Utc::now() {
            return Err(OidcError::InvalidState);
        }

        let doc = self.discover().await?;
        let mut form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", self.config.redirect_uri.clone()),
            ("client_id", self.config.client_id.clone()),
            ("code_verifier", pending.code_verifier),
        ];
        if let Some(ref secret) = self.config.client_secret {
            form.push(("client_secret", secret.clone()));
        }

        let token_resp: TokenExchangeResponse = self
            .http
            .post(&doc.token_endpoint)
            .form(&form)
            .send()
            .await
            .map_err(|e| OidcError::Upstream(e.to_string()))?
            .error_for_status()
            .map_err(|e| OidcError::Upstream(e.to_string()))?
            .json()
            .await
            .map_err(|e| OidcError::Upstream(e.to_string()))?;

        let userinfo: OidcUserInfo = self
            .http
            .get(&doc.userinfo_endpoint)
            .bearer_auth(&token_resp.access_token)
            .send()
            .await
            .map_err(|e| OidcError::Upstream(e.to_string()))?
            .error_for_status()
            .map_err(|e| OidcError::Upstream(e.to_string()))?
            .json()
            .await
            .map_err(|e| OidcError::Upstream(e.to_string()))?;

        Ok((userinfo, pending.desktop_port))
    }
}

pub fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}
