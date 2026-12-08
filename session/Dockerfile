# syntax=docker/dockerfile:1
# periscope-session: ONE image that holds the periscope-engined supervisor and all four engines.
# The ENGINE env (chromium|firefox|moli|lightpanda) picks which one a container runs.
# Build from the repository root:  docker build -f session/Dockerfile -t periscope-session .

# ---------- supervisor ----------
# cargo-chef: the dependency layer only changes with Cargo.toml/Cargo.lock. Same rustc as the CI toolchain (RUST_VERSION in ci.yml).
FROM lukemathwalker/cargo-chef:0.1.78-rust-1.100.1-bookworm AS chef
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake pkg-config \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS rust
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --profile dist --locked -p periscope-engined --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --profile dist --locked -p periscope-engined \
 && mkdir -p /out \
 && cp target/dist/periscope-engined /out/periscope-engined

# ---------- engine downloads, each pinned and checked against a published or recorded sha256 ----------
FROM debian:bookworm-slim AS fetch
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl unzip xz-utils \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /dl

# chrome-headless-shell from Chrome for Testing (not full Chrome). The sha256 is of the zip as downloaded on 2026-12-08.
ARG CHROME_VERSION=158.0.8127.107
ARG CHROME_SHA256=a471489f6d63a8bf235009d2a74f4465e9adff3c79eb8620602775a284b999af
RUN curl --proto '=https' --tlsv1.2 -fsSL -o chs.zip \
      "https://storage.googleapis.com/chrome-for-testing-public/${CHROME_VERSION}/linux64/chrome-headless-shell-linux64.zip" \
 && echo "${CHROME_SHA256}  chs.zip" | sha256sum -c - \
 && unzip -q chs.zip -d /opt \
 && mv /opt/chrome-headless-shell-linux64 /opt/chromium \
 && rm chs.zip

# Firefox from Mozilla's release server; the sha256 is the one in Mozilla's SHA256SUMS for this release.
ARG FIREFOX_VERSION=161.0.1
ARG FIREFOX_SHA256=9ea2b36e5d7e5d2b73893d632dee3a74a6d3f35216a2f609b938cb1a8f5f91e9
RUN curl --proto '=https' --tlsv1.2 -fsSL -o firefox.tar.xz \
      "https://ftp.mozilla.org/pub/firefox/releases/${FIREFOX_VERSION}/linux-x86_64/en-US/firefox-${FIREFOX_VERSION}.tar.xz" \
 && echo "${FIREFOX_SHA256}  firefox.tar.xz" | sha256sum -c - \
 && tar -xJf firefox.tar.xz -C /opt \
 && rm firefox.tar.xz

# moli (Apache-2.0 OR MIT); the sha256 is the release asset digest GitHub publishes.
ARG MOLI_VERSION=v1.1.31
ARG MOLI_SHA256=53fdb093864b67a645225cedf95f91ffd0243b000984ab80a48ddbdb43828f8b
RUN curl --proto '=https' --tlsv1.2 -fsSL -o moli.tar.gz \
      "https://github.com/lexmount/moli/releases/download/${MOLI_VERSION}/moli-x86_64-unknown-linux-gnu.tar.gz" \
 && echo "${MOLI_SHA256}  moli.tar.gz" | sha256sum -c - \
 && mkdir -p /opt/moli /licenses/moli \
 && tar -xzf moli.tar.gz -C /opt/moli --strip-components=1 \
 && cp -r /opt/moli/LICENSE-APACHE /opt/moli/LICENSE-MIT /opt/moli/licenses /licenses/moli/ \
 && install -m 0755 /opt/moli/moli /opt/moli-bin \
 && rm moli.tar.gz

# Lightpanda (AGPL-3.0): the unmodified upstream release binary, run as its own process and never linked into periscope.
# Its LICENSE ships in the image under /licenses/lightpanda together with a pointer to the exact source.
ARG LIGHTPANDA_VERSION=1.0.7
ARG LIGHTPANDA_SHA256=955491863b0eec8c92a2093697205d331a8944174965ba3f772c67492e3a4d16
ARG LIGHTPANDA_LICENSE_SHA256=8486a10c4393cee1c25392769ddd3b2d6c242d6ec7928e1414efff7dfb2f07ef
RUN curl --proto '=https' --tlsv1.2 -fsSL -o lightpanda \
      "https://github.com/lightpanda-io/browser/releases/download/${LIGHTPANDA_VERSION}/lightpanda-x86_64-linux" \
 && echo "${LIGHTPANDA_SHA256}  lightpanda" | sha256sum -c - \
 && install -m 0755 lightpanda /opt/lightpanda-bin \
 && mkdir -p /licenses/lightpanda \
 && curl --proto '=https' --tlsv1.2 -fsSL -o /licenses/lightpanda/LICENSE \
      "https://raw.githubusercontent.com/lightpanda-io/browser/${LIGHTPANDA_VERSION}/LICENSE" \
 && echo "${LIGHTPANDA_LICENSE_SHA256}  /licenses/lightpanda/LICENSE" | sha256sum -c - \
 && printf 'Unmodified upstream binary lightpanda %s (AGPL-3.0).\nSource: https://github.com/lightpanda-io/browser/tree/%s\nBinary: https://github.com/lightpanda-io/browser/releases/tag/%s\n' \
      "${LIGHTPANDA_VERSION}" "${LIGHTPANDA_VERSION}" "${LIGHTPANDA_VERSION}" > /licenses/lightpanda/SOURCE \
 && rm lightpanda

# ---------- runtime ----------
FROM debian:bookworm-slim AS runtime
# Shared libraries of chrome-headless-shell (its deb.deps) and Firefox (GTK3 is linked even when headless). No X server.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates fonts-liberation fonts-dejavu-core \
      libasound2 libatk-bridge2.0-0 libatk1.0-0 libatspi2.0-0 libcairo2 libcups2 libdbus-1-3 libdbus-glib-1-2 \
      libdrm2 libexpat1 libgbm1 libgdk-pixbuf-2.0-0 libglib2.0-0 libgtk-3-0 libnspr4 libnss3 libpango-1.0-0 \
      libpangocairo-1.0-0 libudev1 libvulkan1 libx11-6 libx11-xcb1 libxcb1 libxcomposite1 libxcursor1 libxdamage1 \
      libxext6 libxfixes3 libxi6 libxkbcommon0 libxrandr2 libxrender1 libxt6 libxtst6 \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --create-home --home-dir /home/engine --shell /usr/sbin/nologin engine

COPY --from=fetch /opt/chromium /opt/chromium
COPY --from=fetch /opt/firefox /opt/firefox
COPY --from=fetch /opt/moli-bin /usr/local/bin/moli
COPY --from=fetch /opt/lightpanda-bin /usr/local/bin/lightpanda
COPY --from=fetch /licenses /licenses
COPY --from=rust /out/periscope-engined /usr/local/bin/periscope-engined

# Where periscope-engined finds each engine.
ENV CHROMIUM_BIN=/opt/chromium/chrome-headless-shell \
    FIREFOX_BIN=/opt/firefox/firefox \
    MOLI_BIN=/usr/local/bin/moli \
    LIGHTPANDA_BIN=/usr/local/bin/lightpanda \
    MOZ_HEADLESS=1 \
    MOZ_DISABLE_CONTENT_SANDBOX=1 \
    HOME=/home/engine

# Fail the build when an engine cannot start: a missing shared library, or a binary that does not run.
# Firefox loads its bundled libraries from its own directory, so the check must look there too.
RUN set -eu; \
    for f in /opt/chromium/chrome-headless-shell /opt/firefox/firefox /opt/firefox/libxul.so \
             /usr/local/bin/moli /usr/local/bin/lightpanda /usr/local/bin/periscope-engined; do \
      if LD_LIBRARY_PATH="$(dirname "$f")" ldd "$f" 2>&1 | grep 'not found'; then echo "missing shared library for $f" >&2; exit 1; fi; \
    done
USER engine
RUN set -eu; \
    /opt/chromium/chrome-headless-shell --version; \
    /opt/firefox/firefox --version; \
    /usr/local/bin/moli --help > /dev/null; \
    /usr/local/bin/lightpanda version

ARG VERSION=dev
LABEL org.opencontainers.image.title="periscope-session" \
      org.opencontainers.image.description="periscope engine supervisor with chromium-headless-shell, Firefox, moli and Lightpanda" \
      org.opencontainers.image.source="https://github.com/Egoushka/periscope" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="${VERSION}"
# 9222: the engine's debugging protocol (CDP, or WebDriver BiDi for firefox). 9223: /stats and /healthz.
EXPOSE 9222 9223
ENTRYPOINT ["/usr/local/bin/periscope-engined"]
