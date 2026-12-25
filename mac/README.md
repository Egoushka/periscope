# Periscope for Mac

A Mac window onto the tabs that run on your hub: you see a tab live, take it over with mouse, keyboard and scrolling, and hand it back to the agent.
Design: `docs/specs/2026-12-13-two-products.md`, section 4 (this is slice B-a).

## Parts

- `App/`: the window (Swift, AppKit). `TabContent` is the seam between the window and a tab. `HubTabView` shows a tab on a hub; a tab that runs on this Mac (WebKit, slice B-b) is its second implementation.
- `../crates/periscope-mac`: the hub client, and the control plane inside the app on `~/Library/Application Support/Periscope/control/control.sock`. Only your user can open the socket, and there is no TCP port. `LocalControl::with_connector` takes the Mac's own page driver in B-b; until then the socket answers, but has no engine to open a tab with.
- `../crates/periscope-core`: the wire types that the hub and the app share.
- `Generated/`: the Rust library and its Swift binding (UniFFI), made by `scripts/rust.sh`.

## Build

Needs Xcode 16 or later, `xcodegen` and Rust.

```sh
mac/scripts/app.sh        # mac/build/Periscope.app, signed for this Mac only
```

## Install

The `mac` workflow keeps the app it built as the artifact `periscope-app`: `Periscope.zip`, its digest and the commit. It is for Apple silicon and macOS 14 or later, and signed for no one (ad hoc). Take it from the run of a push to `main`, never from a pull request:

```sh
run=$(gh run list --repo Egoushka/periscope --workflow mac --branch main --event push --status success --limit 1 --json databaseId --jq '.[0].databaseId')
gh run download "$run" --repo Egoushka/periscope -n periscope-app -D periscope-app
(cd periscope-app && shasum -a 256 -c Periscope.zip.sha256) && new=$(mktemp -d) && ditto -x -k periscope-app/Periscope.zip "$new" \
  && rm -rf /Applications/Periscope.app && mv "$new/Periscope.app" /Applications/
```

The old app goes first: unpacked over it, files that a newer build no longer has would stay and break the signature. The artifact is kept for 7 days; after that, run the workflow of that push again.

`gh` puts no quarantine mark on what it downloads, so macOS opens the app. The same zip fetched with a web browser is marked, and macOS refuses it. A Developer ID signature and notarisation come with updates (slice B-j).

## Test

```sh
cargo test -p periscope-core -p periscope-mac
mac/scripts/rust.sh debug && (cd mac && xcodegen generate)
cargo run -p periscope-mac --example fake_hub -- 18999 19000 &
xcodebuild test -project mac/Periscope.xcodeproj -scheme Periscope -destination 'platform=macOS'
```

The `mac` workflow runs the same and keeps the UI test's screenshots.

## Reaching the hub

The app follows this Mac's proxy settings (System Settings, Network, Proxies), also when they are a proxy script (PAC). It asks macOS for the routes to the hub's address for every new connection, so a VPN switched on or off needs no restart. The script sees the hub's origin and no path.

- The routes are tried in the order macOS gives them: SOCKS5 (the proxy resolves the hub's name), an HTTP proxy by `CONNECT`, or direct. Another route is tried only while nothing of a request has been sent. Behind the answer of a proxy script macOS lists a direct way of its own, tried last.
- TLS runs from the app to the hub on every route, and the certificate must name the hub. A wrong certificate ends the try; no other route is tried after it.
- No password is given to a proxy: one that asks for it is reported.
- `http_proxy` and the like are not read. A plain `http` address is this Mac itself and is never proxied.
- A script gets three seconds. Without its answer the hub is tried directly, and an error says that the settings could not be read.

## Sign-in

The app never holds a token of the hub. It makes a P-256 key (in the Secure Enclave when the Mac has one), shows a code of fourteen letters made from that key and opens the hub's page `/devices` in your browser. You sign in there as usual and accept only if the code is the same. The app then names the account that accepted it; continue only if it is yours. After that the app signs a fresh challenge for each sign-in, which lasts 15 minutes and stays in memory. Removing the Mac on that page ends it at once. The endpoints are in [`docs/contract.md`](../docs/contract.md), the reasons in [`docs/specs/2026-12-24-device-key.md`](../docs/specs/2026-12-24-device-key.md).

The hub's address, the device's id and its key are one keychain item named `Periscope hub`. The address must be `https`, except on this Mac itself. An owner token that an earlier build kept there is deleted when the app reads it.
An ad hoc signature changes with every build, so macOS may ask once per build whether the new app may read that item.

## What goes to the page

- Input goes to a page only after you took it over in this window or clicked into it. When the window changes to another tab, or the tab closes, the next page gets nothing until you click it; that click only chooses the page.
- The app's own shortcuts never reach a page. `Command` with a letter that means something in a text (`A`, `B`, `F`, `I`, `K`, `U`, `Y`, `Z`) goes to the page as `Control`.
- While a page has your keys, macOS keeps other programs from reading them (secure event input). Text expanders pause for that time.
- The address shows the scheme when it is not `https`, and always the whole registrable domain. It is empty when the hub can't say where the page is.
- The bar's tooltip gives the link's round trip, the time from your last click or key to the next picture, and the pictures in the last second. The next picture may show something else that moved.
