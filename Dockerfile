# Control plane: Angular UI + ASP.NET Core (.NET 10). Session browsers live in the separate session image.
FROM node:24-trixie-slim AS ui
WORKDIR /ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui/ ./
RUN npm run build

FROM mcr.microsoft.com/dotnet/sdk:10.0 AS build
WORKDIR /src
COPY Directory.Build.pro[p]s Directory.Packages.pro[p]s nuget.confi[g] ./
COPY src/ ./src/
RUN dotnet publish src/Periscope -c Release -o /out
# Playwright .NET only needs its bundled driver (shipped in the publish output) to connect to a remote browser server.

FROM mcr.microsoft.com/dotnet/aspnet:10.0 AS final
ARG VERSION=dev
LABEL org.opencontainers.image.source="https://github.com/Egoushka/periscope" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="${VERSION}"
# Playwright .NET connects to ws://<session>:3000/pw: no browsers here, so never download them.
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 \
    ASPNETCORE_HTTP_PORTS=8080 \
    PERISCOPE_DATA_DIR=/data
# The aspnet image ships neither curl nor wget.
RUN apt-get update \
 && apt-get install -y --no-install-recommends curl \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir /data && chown $APP_UID:$APP_UID /data
WORKDIR /app
COPY --from=build /out ./
COPY --from=ui /ui/dist/periscope/browser ./wwwroot
USER $APP_UID
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=20s --retries=3 \
  CMD curl -fsS http://localhost:8080/healthz || exit 1
ENTRYPOINT ["dotnet", "Periscope.dll"]
