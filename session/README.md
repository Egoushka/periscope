# Engine image (`periscope-session`)

One image runs one browser engine per container. The compose file starts four services from it (`deploy/compose.yaml`), each with a different `ENGINE`. The container's PID 1 is `periscope-engined`, which starts the engine, forwards its protocol port, and serves stats.

## Engines

| `ENGINE` | Engine | Version | Protocol | Notes |
| --- | --- | --- | --- | --- |
| `chromium` | chrome-headless-shell | 158.0.8127.107 | CDP | `--remote-debugging-port`, `--no-sandbox` |
| `firefox` | Firefox | 161.0.1 | WebDriver BiDi (`ws://<host>:9222/session`) | `--headless --no-remote` |
| `moli` | moli | v1.1.31 | CDP | `serve --layout` |
| `lightpanda` | Lightpanda | 1.0.7 | CDP | `serve`; AGPL-3.0 |

Discover the CDP endpoint with `GET /json/version`.

## Ports

- **9222**: the protocol port (CDP or BiDi). `periscope-engined` listens on `0.0.0.0:9222` and proxies to the engine, which listens only on `127.0.0.1:9224` inside the container.
- **9223**: stats and health. `GET /stats` returns `{rssBytes, limitBytes}` (RSS of the engine's process tree; `limitBytes` is the cgroup limit or `null`). `GET /healthz` returns 200 when the engine is up.

Ports are not published to the host. The compose file only exposes them on the compose network.

## Environment

- `ENGINE` (required): `chromium`, `firefox`, `moli` or `lightpanda`. Any other value stops the container with exit code 2.
- `ENGINE_BIN` (optional): path to the engine binary. Default: the engine's name on `PATH` (`headless_shell` for chromium, `firefox`, `moli`, `lightpanda`).

The image's Dockerfile also sets `CHROMIUM_BIN`, `FIREFOX_BIN`, `MOLI_BIN` and `LIGHTPANDA_BIN` to the installed paths. `periscope-engined` does not read those names yet; it reads only `ENGINE_BIN`.

## Licences

- periscope and this image's build files: MIT (image label `org.opencontainers.image.licenses`).
- Lightpanda: AGPL-3.0. It is run unmodified as a separate process. Its LICENSE and a pointer to the exact source are in `/licenses/lightpanda` in the image.
- moli: Apache-2.0 OR MIT. Its licence files are in `/licenses/moli`.
- chrome-headless-shell and Firefox: their upstream licences, not yet copied into `/licenses`.
