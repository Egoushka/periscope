# Periscope session image: Neko (Xorg + WebRTC live view) plus a Playwright browser server on Neko's X display.
# Neko base is Debian trixie, amd64 and arm64; periscope ships amd64.
ARG NEKO_VERSION=3.2.0
ARG NODE_IMAGE=node:24-trixie-slim

FROM ${NODE_IMAGE} AS node

FROM ghcr.io/m1k1o/neko/base:${NEKO_VERSION}

# The Playwright .NET client in the control plane must be the same major.minor as this server.
ARG PLAYWRIGHT_VERSION=1.65.2
ENV PLAYWRIGHT_BROWSERS_PATH=/ms-playwright \
    ENGINE=chromium

LABEL periscope.session="true" \
      org.opencontainers.image.source="https://github.com/Egoushka/periscope" \
      org.opencontainers.image.licenses="MIT"

COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
 && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx

RUN apt-get update \
 && apt-get install -y --no-install-recommends xdotool openbox \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/periscope
COPY package.json ./
RUN npm install --omit=dev --save-exact "playwright@${PLAYWRIGHT_VERSION}" \
 && npx playwright install --with-deps chromium firefox webkit \
 && chmod -R a+rX /ms-playwright \
 && rm -rf /var/lib/apt/lists/* /root/.npm

COPY server.js ./
# Supervisord reads /etc/neko/supervisord/*.conf: neko's own conf has no browser, ours adds openbox and the browser server.
COPY supervisord.conf /etc/neko/supervisord/periscope.conf
COPY openbox.xml /etc/periscope/openbox.xml

# Neko web + API. Playwright browser server (ws path /pw) is 3000; reachable only on the session network.
EXPOSE 8080 3000
