# periscope session image

Neko base `ghcr.io/m1k1o/neko/base:3.2.0` (Debian trixie, amd64) + Node 24 + `xdotool` + openbox + Playwright 1.65.2 with chromium, firefox and webkit (`playwright install --with-deps`, browsers in `/ms-playwright`).

- Neko web client + API: `:8080`, multiuser provider. Passwords from `NEKO_MEMBER_MULTIUSER_USER_PASSWORD` / `NEKO_MEMBER_MULTIUSER_ADMIN_PASSWORD` (Neko defaults `neko`/`admin` if unset, so always set them). The base image starts only Xorg, pulseaudio and neko: no browser of its own.
- Browser server: `ws://<container>:3000/pw`, started by supervisord program `periscope-browser` (`/opt/periscope/server.js`) once the X display answers. `ENGINE` picks chromium|firefox|webkit (default chromium). It binds `0.0.0.0` and the protocol has no auth: keep port 3000 on the session docker network, never publish it.
- Display: Neko's `DISPLAY=:99.0`. Everything (Xorg, openbox, the headed browser) runs as user `neko`, so the browser draws on the display Neko streams, and Neko input and `xdotool` use the same X input path.
- E2E "human" typing: `docker exec -u neko -e DISPLAY=:99.0 <container> xdotool type --delay 50 "text"` (also `key`, `mousemove`, `click`).
- Give the container `--shm-size=1g` (or more). Label `periscope.session=true`.
- Playwright client and server must match major.minor: the .NET builder pins `Microsoft.Playwright` 1.65.x. Change the server with `--build-arg PLAYWRIGHT_VERSION=`.
- `session/smoke.sh` builds the image and checks each engine accepts a Playwright connect and Neko answers 200; CI runs it.
