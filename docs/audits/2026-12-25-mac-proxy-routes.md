Verdict: PASS at 69eb773

# Security review: the Mac app connects through the Mac's proxy settings, 2026-12-25

One independent review of the app's connector (`crates/periscope-mac/src/route.rs`, `mac/**/MacRoutes.swift`): the routes macOS gives (SOCKS5, HTTP CONNECT, direct) for pairing, signed-in requests and the live socket. The change is on main as e897d48; commits after 69eb773 on its branch changed only tests and the README.

## What held

- TLS: every https route wraps in TLS against the hub's own name before any HTTP byte. A proxy that faked a reply after CONNECT got only a ClientHello. Plain http is loopback only and never uses a proxy.
- Hostile proxy: a silent CONNECT, a silent SOCKS server and an endless `100 Continue` end at 5 s with the socket closed. Endless headers are refused. Six silent routes end at 12.2 s. A late settings answer is dropped at 4 s.
- Sent once: a request is written to one route and not tried again on another. The only resend is the earlier one after a 401. No redirect is followed, so the token stays on its origin.
- Disclosure: errors name no proxy and no token, the debug form of a route hides its hosts, and no logging was added.
- Dependencies: one new runtime crate, `tokio-socks` 0.5.3 (MIT). TLS stays rustls.

## Limits

- A proxy script served over plain http from another host may be blocked by App Transport Security. The test serves its script from 127.0.0.1 and cannot show this; pairing would then fail with "This Mac's proxy settings could not be read".
- When a script fails or times out, the app tries the direct route. TLS still protects it; `mac/README.md` says so.
- A proxy that itself wants TLS (`HTTPS host:port` in a script) is not supported and fails.
- A pooled connection that died during sleep or a network change can fail one request before the pool clears. A changed proxy setting applies to new connections only.
- A proxy script with an endless loop may hold a lookup thread; the Rust side gives up at 4 s. Not tested.

## Checks

All 43 `periscope-mac` tests, hostile-proxy probes, and five guards removed one at a time: a wrong certificate ends the try, TLS on proxied routes, send once, loopback never proxied, and the 4 MiB answer cap. Each removal made a test fail.

## Not covered

The reviewer ran no Swift. The Swift side was compiled and tested by the pull request's Mac build. A real proxy script, sleep and network switching on a Mac were not tried.
