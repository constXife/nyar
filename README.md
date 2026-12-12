# nyar

Lightweight open-source team messenger and ops hub in Rust: team chat, persistent RBAC, Live Cards for operational workflows, and native clients on top of a shared cross-platform Rust core.

## Self-Hosting (Docker Compose)

`nyar-server` runs as a single binary backed by SQLite (WAL + FTS5) and local blob storage — no external database or message broker required.

```bash
cp .env.example .env
# Edit .env (set NYAR_INVITE_CODE and/or OIDC settings)
docker compose up -d --build
```

Put a reverse proxy (Caddy, Nginx, or Traefik) in front of `127.0.0.1:8080` with TLS enabled and WebSocket proxying for `/v1/gateway`, and keep `NYAR_TRUST_PROXY_HEADERS=1` in `.env` so auth rate limiting uses the real client IP.

### Connecting OIDC (Rauthy, Authentik, Keycloak)

1. Create an OIDC client in your IdP (public PKCE `S256` client or confidential client).
2. Add a single redirect URI: `https://nyar.example.com/v1/auth/oidc/callback`.
3. Set `NYAR_OIDC_ISSUER`, `NYAR_OIDC_CLIENT_ID`, `NYAR_OIDC_REDIRECT_URI`, and `NYAR_OIDC_PROVIDER_ID=rauthy` in `.env` and restart `nyar-server`.
4. In the native COSMIC client, click **Continue with Rauthy** — the client opens your browser and captures the session automatically via a one-shot loopback callback.

## Native Desktop Client (COSMIC)

```bash
cd apps/cosmic
NYAR_SERVER=https://nyar.example.com cargo run --release
```

Sessions are stored locally in `$XDG_CONFIG_HOME/nyar/session.json` (`0600`).

## Development

```bash
mise run check   # fmt, clippy, and workspace tests
mise run dev     # start nyar-server (demo mode) + native COSMIC client
```
