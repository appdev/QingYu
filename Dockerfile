# Multi-stage build for self-hosted QingYu Web (Rust server + WASM client)
FROM rust:slim-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    binaryen \
    ca-certificates \
    clang \
    gzip \
    lld \
    pkg-config \
    zsh \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src

# Install the pinned toolchain and wasm32 target first for better layer caching.
COPY rust-toolchain.toml ./
RUN rustup target add wasm32-unknown-unknown

# Install wasm-bindgen-cli matching Cargo.lock.
COPY Cargo.lock ./
RUN ver=$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/version = "\(.*\)"/\1/p') \
    && cargo install --locked wasm-bindgen-cli --version "$ver" --root "/root/.local/wasm-bindgen-$ver"

COPY . .

ENV CC_wasm32_unknown_unknown=clang
RUN SELFHOST=1 web/build.sh /out/web \
    && cargo build --release --locked -p quiet_web_server \
    && cp target/release/quiet_web_server /out/quiet_web_server

FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 --shell /usr/sbin/nologin qingyu \
    && mkdir -p /app/web /data/library \
    && chown -R qingyu:qingyu /app /data

COPY --from=builder /out/quiet_web_server /usr/local/bin/quiet_web_server
COPY --from=builder --chown=qingyu:qingyu /out/web /app/web

USER qingyu
WORKDIR /data

ENV QUIET_WEB_ASSETS=/app/web \
    QUIET_WEB_LIBRARY=/data/library \
    QUIET_WEB_LISTEN=0.0.0.0:8787

EXPOSE 8787
VOLUME ["/data/library"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8787/healthz || exit 1

ENTRYPOINT ["/usr/local/bin/quiet_web_server"]
