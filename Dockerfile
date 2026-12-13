# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder
WORKDIR /src

# Build dependencies first for better layer caching.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release --locked -p nyar-server \
    && strip target/release/nyar-server

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /data nyar

COPY --from=builder /src/target/release/nyar-server /usr/local/bin/nyar-server

USER nyar
WORKDIR /data

ENV NYAR_BIND=0.0.0.0:8080 \
    NYAR_DB_URL=sqlite:///data/nyar.db?mode=rwc \
    NYAR_BLOBS_DIR=/data/blobs \
    RUST_LOG=info

VOLUME ["/data"]
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1

ENTRYPOINT ["/usr/local/bin/nyar-server"]
