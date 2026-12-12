use std::net::SocketAddr;

use nyar_server::{ServerConfig, run_default};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let bind_addr: SocketAddr = std::env::var("NYAR_BIND")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| ServerConfig::default().bind_addr);

    run_default(ServerConfig { bind_addr }).await
}
