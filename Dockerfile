# Multi-stage build for self-hosted QingYu Web (Rust server + WASM client)
FROM rust:slim-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    brotli \
    ca-certificates \
    clang \
    curl \
    gzip \
    lld \
    pkg-config \
    zsh \
    && rm -rf /var/lib/apt/lists/*

# wasm-opt from Binaryen's own release: bookworm packages version 108, years behind the Rust toolchain.
RUN ver=version_134.a arch=$(uname -m) \
    && case "$arch" in \
        x86_64) sum=1d36402f83ccef82f7d53ed5cc4a1f55b73b4e9e141e469397cdcdc33d46f6dd ;; \
        aarch64) sum=9dee1c7735f4aaff2a18bd62b6087147f49dff66e709de436ffa7560a208c4df ;; \
        *) echo "no Binaryen release for $arch" >&2; exit 1 ;; \
    esac \
    && curl -fsSL -o /tmp/binaryen.tar.gz "https://github.com/WebAssembly/binaryen/releases/download/$ver/binaryen-$ver-$arch-linux.tar.gz" \
    && echo "$sum  /tmp/binaryen.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/binaryen.tar.gz -C /usr/local/bin --strip-components=2 --wildcards '*/bin/wasm-opt' \
    && rm /tmp/binaryen.tar.gz \
    && wasm-opt --version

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
# The web profile's fat LTO takes more than the 6 GB a small server or a Docker VM has.
ENV CARGO_PROFILE_WEB_LTO=thin CARGO_PROFILE_WEB_CODEGEN_UNITS=16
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
