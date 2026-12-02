# syntax=docker/dockerfile:1
# Single-service image: the Rust server (`soilboring`) serves the API and the built web UI.
# Used by docker-compose.yml and by hosts that run one container per app (e.g. Render).

# 1) The web UI (frontend/dist).
FROM node:22-alpine AS ui
WORKDIR /ui
COPY frontend/package*.json ./
RUN npm ci
COPY frontend .
# The UI always calls its own origin; the page's Content-Security-Policy (connect-src 'self')
# relies on that.
ENV VITE_API_URL=""
RUN npm run build

# 2) The server binary (release profile of Cargo.toml, exact versions from Cargo.lock).
FROM rust:1.97-slim-bookworm AS server
WORKDIR /build
# Download the dependencies in their own layer, so a source change does not download them again.
COPY Cargo.toml Cargo.lock ./
COPY server/Cargo.toml server/Cargo.toml
RUN mkdir -p api server/src \
    && echo 'fn main() {}' > api/index.rs \
    && echo 'fn main() {}' > server/src/main.rs \
    && touch server/src/lib.rs \
    && cargo fetch --locked \
    && rm -rf api server/src
COPY api api
COPY server/src server/src
COPY server/data server/data
RUN cargo build --release --locked --package soilboring-server --bin soilboring \
    && install -m 0755 target/release/soilboring /usr/local/bin/soilboring

# 3) Runtime: the binary, the UI and an unprivileged user. TLS roots (Postgres, SMTP, AI server)
# and time zone data are compiled into the binary, so no extra packages are needed.
FROM debian:bookworm-slim
ENV DATA_DIR=/app/data \
    FRONTEND_DIST=/app/ui
RUN useradd --system --uid 10001 --user-group --home-dir /app --shell /usr/sbin/nologin app \
    && mkdir -p /app/data \
    && chown app:app /app/data
COPY --from=server /usr/local/bin/soilboring /usr/local/bin/soilboring
COPY --from=ui /ui/dist /app/ui
COPY --chmod=0755 scripts/docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
WORKDIR /app
USER app
EXPOSE 8000
# Hosts such as Render pass the port in $PORT (default 8000); the check uses the same variable.
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["soilboring", "healthcheck"]
ENTRYPOINT ["docker-entrypoint.sh"]
CMD ["soilboring", "serve"]
