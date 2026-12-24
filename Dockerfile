# ---- web page ----
FROM --platform=$BUILDPLATFORM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS ui
WORKDIR /src
COPY package.json package-lock.json vite.config.js ./
RUN npm ci
COPY resources/ resources/
RUN npm run build

# ---- server ----
# Built on the machine's own processor and cross-compiled, because compiling Rust under emulation takes hours.
FROM --platform=$BUILDPLATFORM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
ARG TARGETARCH
ARG BUILDARCH
RUN set -eu; \
    packages="cmake make gcc g++ libc6-dev"; \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then packages="$packages crossbuild-essential-$TARGETARCH"; fi; \
    apt-get update; apt-get install -y --no-install-recommends $packages; \
    case "$TARGETARCH" in \
        amd64) rustup target add x86_64-unknown-linux-gnu ;; \
        arm64) rustup target add aarch64-unknown-linux-gnu ;; \
        *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
RUN set -eu; \
    case "$TARGETARCH" in amd64) target=x86_64-unknown-linux-gnu ;; arm64) target=aarch64-unknown-linux-gnu ;; esac; \
    cargo build --release --locked --bin nzbforge --target "$target"; \
    cp "target/$target/release/nzbforge" /nzbforge

# ---- image ----
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
ENV APP_ENV=production \
    APP_DEBUG=false \
    APP_BASE_PATH=/app \
    LOG_CHANNEL=stderr \
    SESSION_DRIVER=cookie \
    CACHE_STORE=memory \
    DB_CONNECTION=sqlite \
    DATABASE_URL=sqlite:////data/nzbforge.db
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 1000 nzbforge && mkdir /data && chown nzbforge /data
WORKDIR /app
COPY --from=build /nzbforge /app/nzbforge
COPY resources/views/ resources/views/
COPY --from=ui /src/public/build/ public/build/
COPY --chmod=755 docker/nzbforge.sh /usr/local/bin/nzbforge
COPY --chmod=755 docker/python.sh /usr/local/bin/python
USER nzbforge
VOLUME /data
EXPOSE 8000
# Web page, API and header scanner in one process.
HEALTHCHECK --interval=60s --timeout=30s --start-period=120s --retries=5 CMD ["nzbforge", "health"]
CMD ["nzbforge", "start"]
