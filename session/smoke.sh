#!/usr/bin/env bash
# Builds the session image, then per engine: starts it, waits for a Playwright connect on ws://localhost:3000/pw
# and for Neko on :8080 to answer 200. SKIP_BUILD=1 reuses an image already tagged $IMAGE.
set -euo pipefail

IMAGE="${IMAGE:-periscope-session:ci}"
here="$(cd "$(dirname "$0")" && pwd)"
engines="${ENGINES:-chromium firefox webkit}"
cid=""
cleanup() { [ -z "$cid" ] || { docker logs "$cid" 2>&1 | tail -n 40 || true; docker rm -f "$cid" >/dev/null 2>&1 || true; }; }
trap cleanup EXIT

[ "${SKIP_BUILD:-0}" = "1" ] || docker build -t "$IMAGE" "$here"

# Runs inside the container, where the playwright module lives: connect, open a page, read it back.
check='
const pw = require("playwright");
(async () => {
  const b = await pw[process.env.ENGINE].connect("ws://localhost:3000/pw");
  const p = await (await b.newContext()).newPage();
  await p.goto("data:text/html,<title>periscope-ok</title>");
  if ((await p.title()) !== "periscope-ok") throw new Error("page did not render");
  await b.close();
})().catch((e) => { console.error(e); process.exit(1); });
'

for engine in $engines; do
  echo "== $engine"
  cid="$(docker run -d --shm-size=1g -e ENGINE="$engine" \
    -e NEKO_MEMBER_MULTIUSER_USER_PASSWORD=smoke-user -e NEKO_MEMBER_MULTIUSER_ADMIN_PASSWORD=smoke-admin \
    -p 127.0.0.1::8080 -p 127.0.0.1::3000 "$IMAGE")"
  web="$(docker port "$cid" 8080/tcp | head -n1)"
  ws="$(docker port "$cid" 3000/tcp | head -n1)"
  ok=0
  for _ in $(seq 1 120); do
    if docker exec -w /opt/periscope -e ENGINE="$engine" -i "$cid" node -e "$check" >/dev/null 2>&1; then ok=1; break; fi
    sleep 1
  done
  [ "$ok" = 1 ] || { echo "FAIL: $engine did not accept a Playwright connect"; exit 1; }
  # the published port must be reachable from the host as well (the control plane connects from outside)
  (exec 3<>"/dev/tcp/${ws%:*}/${ws##*:}") || { echo "FAIL: ws port not reachable from host"; exit 1; }
  code="000"
  for _ in $(seq 1 60); do
    code="$(curl -s -o /dev/null -w '%{http_code}' "http://$web/" || true)"
    [ "$code" = 200 ] && break
    sleep 1
  done
  [ "$code" = 200 ] || { echo "FAIL: neko on :8080 answered $code"; exit 1; }
  docker rm -f "$cid" >/dev/null; cid=""
  echo "ok: $engine"
done
echo "smoke passed"
