# Self-Hosted Deployment (`nyar-server`)

`nyar-server` ships as a single zero-dependency Rust binary backed by SQLite (WAL + FTS5) and content-addressed local blob storage (`/data/blobs`).

## Quick Start (Docker Compose)

1. Copy the example environment file and adjust settings (set `NYAR_INVITE_CODE` for a private server):

   ```bash
   cd deploy
   cp .env.example .env
   ```

2. Build and start the server:

   ```bash
   docker compose up -d --build
   ```

3. Verify liveness and readiness:

   ```bash
   curl -fsS http://127.0.0.1:8080/healthz
   curl -fsS http://127.0.0.1:8080/readyz
   ```

4. Place Caddy (see `Caddyfile.example`) or Nginx in front of `127.0.0.1:8080` for automatic TLS and set `NYAR_TRUST_PROXY_HEADERS=true`.

## Backups

Use SQLite's online backup API (safe while `nyar-server` is running in WAL mode) together with `/data/blobs`:

```bash
# Consistent online snapshot of SQLite database
sqlite3 /path/to/data/nyar.db ".backup '/path/to/backups/nyar-$(date -u +%Y%m%d).db'"

# Sync content-addressed blobs
rsync -a /path/to/data/blobs/ /path/to/backups/blobs/
```

## Background Maintenance

`nyar-server` automatically runs an hourly maintenance pass that:
- prunes `workspace_events` older than `NYAR_EVENT_RETENTION_DAYS` (default `14`),
- prunes expired/revoked sessions older than 7 days,
- removes stale `pending` uploads and abandoned `/data/blobs/<ws>/tmp/*` files older than 24 hours.
