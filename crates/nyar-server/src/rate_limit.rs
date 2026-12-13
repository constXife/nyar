use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Configuration for in-memory sliding-window auth rate limiting.
#[derive(Debug, Clone)]
pub struct AuthRateLimitConfig {
    pub window: Duration,
    pub login_per_ip: usize,
    pub login_per_handle: usize,
    pub register_per_ip: usize,
    pub oidc_per_ip: usize,
    /// Only trust `X-Forwarded-For` / `X-Real-IP` when explicitly behind a trusted reverse proxy.
    pub trust_proxy_headers: bool,
    /// Hard cap on tracked keys to prevent unbounded memory growth under spray attacks.
    pub max_buckets: usize,
}

impl Default for AuthRateLimitConfig {
    fn default() -> Self {
        Self {
            window: Duration::from_secs(60),
            login_per_ip: 20,
            login_per_handle: 10,
            register_per_ip: 5,
            oidc_per_ip: 30,
            trust_proxy_headers: false,
            max_buckets: 10_000,
        }
    }
}

impl AuthRateLimitConfig {
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if std::env::var("NYAR_TRUST_PROXY_HEADERS").is_ok_and(|v| v == "1" || v == "true") {
            cfg.trust_proxy_headers = true;
        }
        cfg
    }
}

/// Object-safe rate-limiting seam (in-memory sliding window for self-hosted, Redis/edge for Cloud).
#[async_trait]
pub trait RateLimiter: Send + Sync {
    fn trust_proxy_headers(&self) -> bool;
    fn client_ip(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> String;
    async fn check_login(&self, ip: &str, handle: &str) -> Result<(), u64>;
    async fn check_register(&self, ip: &str) -> Result<(), u64>;
    async fn check_oidc_start(&self, ip: &str) -> Result<(), u64>;

    /// Optional per-actor WebSocket connection admission limit (default: unlimited).
    async fn check_ws_connect(&self, _actor_key: &str) -> Result<(), u64> {
        Ok(())
    }
}

#[async_trait]
impl RateLimiter for AuthRateLimiter {
    fn trust_proxy_headers(&self) -> bool {
        AuthRateLimiter::trust_proxy_headers(self)
    }

    fn client_ip(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> String {
        AuthRateLimiter::client_ip(self, peer, headers)
    }

    async fn check_login(&self, ip: &str, handle: &str) -> Result<(), u64> {
        AuthRateLimiter::check_login(self, ip, handle)
    }

    async fn check_register(&self, ip: &str) -> Result<(), u64> {
        AuthRateLimiter::check_register(self, ip)
    }

    async fn check_oidc_start(&self, ip: &str) -> Result<(), u64> {
        AuthRateLimiter::check_oidc_start(self, ip)
    }
}

/// Sliding-window rate limiter protecting CPU-intensive auth endpoints (Argon2id login/register,
/// OIDC start) against brute-force and DoS attacks.
pub struct AuthRateLimiter {
    config: AuthRateLimitConfig,
    buckets: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl Default for AuthRateLimiter {
    fn default() -> Self {
        Self::new(AuthRateLimitConfig::default())
    }
}

impl AuthRateLimiter {
    pub fn new(config: AuthRateLimitConfig) -> Self {
        Self {
            config,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn trust_proxy_headers(&self) -> bool {
        self.config.trust_proxy_headers
    }

    pub fn client_ip(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> String {
        if self.config.trust_proxy_headers {
            if let Some(ip) = headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(',').next())
                .map(str::trim)
                .and_then(|s| s.parse::<IpAddr>().ok())
            {
                return ip.to_string();
            }
            if let Some(ip) = headers
                .get("x-real-ip")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .and_then(|s| s.parse::<IpAddr>().ok())
            {
                return ip.to_string();
            }
        }
        peer.map(|addr| addr.ip().to_string())
            .unwrap_or_else(|| "unknown".to_string())
    }

    pub fn check_login(&self, ip: &str, handle: &str) -> Result<(), u64> {
        let now = Instant::now();
        self.check_key(&format!("login:ip:{ip}"), self.config.login_per_ip, now)?;
        self.check_key(
            &format!("login:handle:{handle}"),
            self.config.login_per_handle,
            now,
        )
    }

    pub fn check_register(&self, ip: &str) -> Result<(), u64> {
        self.check_key(
            &format!("register:ip:{ip}"),
            self.config.register_per_ip,
            Instant::now(),
        )
    }

    pub fn check_oidc_start(&self, ip: &str) -> Result<(), u64> {
        self.check_key(
            &format!("oidc:ip:{ip}"),
            self.config.oidc_per_ip,
            Instant::now(),
        )
    }

    fn check_key(&self, key: &str, limit: usize, now: Instant) -> Result<(), u64> {
        if limit == 0 {
            return Err(self.config.window.as_secs().max(1));
        }

        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let window = self.config.window;

        if guard.len() >= self.config.max_buckets && !guard.contains_key(key) {
            guard.retain(|_, hits| {
                while hits
                    .front()
                    .is_some_and(|t| now.saturating_duration_since(*t) >= window)
                {
                    hits.pop_front();
                }
                !hits.is_empty()
            });
            if guard.len() >= self.config.max_buckets {
                // Fail closed under extreme key-spray pressure to protect CPU/memory.
                return Err(window.as_secs().max(1));
            }
        }

        let hits = guard.entry(key.to_string()).or_default();
        while hits
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= window)
        {
            hits.pop_front();
        }

        if hits.len() >= limit {
            let oldest = hits.front().copied().unwrap_or(now);
            let elapsed = now.saturating_duration_since(oldest);
            let retry_after = window.saturating_sub(elapsed).as_secs().max(1);
            return Err(retry_after);
        }

        hits.push_back(now);
        Ok(())
    }
}

/// Optional peer `SocketAddr` extractor that never fails when `ConnectInfo` is not installed
/// (e.g. in unit tests using plain `axum::serve`).
#[derive(Debug, Clone, Copy)]
pub struct OptionalPeerAddr(pub Option<SocketAddr>);

impl<S> FromRequestParts<S> for OptionalPeerAddr
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0);
        Ok(Self(addr))
    }
}

/// Builds a `429 Too Many Requests` response with a standard `Retry-After` header.
pub fn too_many_requests(retry_after_secs: u64) -> Response {
    let mut resp = StatusCode::TOO_MANY_REQUESTS.into_response();
    if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        resp.headers_mut().insert(header::RETRY_AFTER, val);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliding_window_enforces_ip_and_handle_limits() {
        let limiter = AuthRateLimiter::new(AuthRateLimitConfig {
            window: Duration::from_secs(60),
            login_per_ip: 5,
            login_per_handle: 2,
            register_per_ip: 2,
            oidc_per_ip: 2,
            trust_proxy_headers: false,
            max_buckets: 100,
        });

        assert!(limiter.check_login("10.0.0.1", "alice").is_ok());
        assert!(limiter.check_login("10.0.0.2", "alice").is_ok());
        // Third attempt on same handle from a different IP is blocked by handle limit.
        assert!(limiter.check_login("10.0.0.3", "alice").is_err());

        // Register limit per IP
        assert!(limiter.check_register("10.0.0.9").is_ok());
        assert!(limiter.check_register("10.0.0.9").is_ok());
        assert!(limiter.check_register("10.0.0.9").is_err());
    }

    #[test]
    fn proxy_headers_are_ignored_unless_trusted() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.5"));
        let peer: SocketAddr = "127.0.0.1:4567".parse().unwrap();

        let untrusted = AuthRateLimiter::new(AuthRateLimitConfig::default());
        assert_eq!(untrusted.client_ip(Some(peer), &headers), "127.0.0.1");

        let trusted = AuthRateLimiter::new(AuthRateLimitConfig {
            trust_proxy_headers: true,
            ..Default::default()
        });
        assert_eq!(trusted.client_ip(Some(peer), &headers), "203.0.113.5");
    }
}
