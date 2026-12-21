# syntax=docker/dockerfile:1

# 1) frontend (discarded after build)
FROM node:24-alpine AS web
WORKDIR /web
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

# 2) backend: static musl binary
FROM rust:1-alpine AS api
RUN apk add --no-cache musl-dev gcc
WORKDIR /src
COPY backend/Cargo.toml backend/Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src target/release/ariawebui* target/release/deps/ariawebui*
COPY backend/src ./src
RUN cargo build --release --locked

# 3) runtime: alpine + aria2 only
FROM alpine:3.22
RUN apk add --no-cache aria2 ca-certificates tini \
 && adduser -D -u 1000 -h /home/app app \
 && mkdir -p /config/uploads /downloads \
 && chown -R app:app /config /downloads
WORKDIR /app
COPY --from=api /src/target/release/ariawebui /usr/local/bin/ariawebui
COPY --from=web /web/dist /app/static
ENV APP_PORT=8080 CONFIG_DIR=/config DOWNLOAD_DIR=/downloads STATIC_DIR=/app/static \
    MAX_CONCURRENT_DOWNLOADS=3
VOLUME ["/config", "/downloads"]
EXPOSE 8080
USER app
ENTRYPOINT ["tini", "--"]
CMD ["ariawebui", "serve"]
