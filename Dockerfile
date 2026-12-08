# syntax=docker/dockerfile:1
# periscope control plane + UI. Build from the repository root: docker build -t periscope .

# ---------- UI ----------
FROM node:24-bookworm-slim AS ui
ENV NG_CLI_ANALYTICS=false CI=true
WORKDIR /ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui/ ./
COPY scripts/ui-bundle-size.sh /usr/local/bin/ui-bundle-size.sh
RUN npm run build \
 && ui-bundle-size.sh dist/periscope/browser

# ---------- control plane ----------
FROM rust:1.100.1-bookworm AS rust
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake pkg-config \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,id=periscope-target \
    cargo build --release --locked -p periscope \
 && mkdir -p /out/data \
 && cp target/release/periscope /out/periscope
# The runtime image has no OpenSSL: fail here, with a clear message, if the binary wants it (use rustls).
RUN ldd /out/periscope; \
    if ldd /out/periscope | grep -E 'libssl|libcrypto|not found'; then echo "periscope must not link OpenSSL (use rustls)" >&2; exit 1; fi

# ---------- runtime ----------
FROM gcr.io/distroless/cc-debian12:nonroot
ARG VERSION=dev
LABEL org.opencontainers.image.title="periscope" \
      org.opencontainers.image.description="a browser that agents and a person share: control plane, MCP and UI" \
      org.opencontainers.image.source="https://github.com/Egoushka/periscope" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="${VERSION}"
COPY --from=rust /out/periscope /usr/local/bin/periscope
COPY --from=rust --chown=65532:65532 /out/data /data
COPY --from=ui /ui/dist/periscope/browser /wwwroot
COPY LICENSE /licenses/periscope/LICENSE
ENV PERISCOPE_WWWROOT=/wwwroot \
    PERISCOPE_DATA_DIR=/data \
    PERISCOPE_LISTEN=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/periscope"]
