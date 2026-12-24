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

## Test

```sh
cargo test -p periscope-core -p periscope-mac
mac/scripts/rust.sh debug && (cd mac && xcodegen generate)
cargo run -p periscope-mac --example fake_hub -- 18999 19000 &
xcodebuild test -project mac/Periscope.xcodeproj -scheme Periscope -destination 'platform=macOS'
```

The `mac` workflow runs the same and keeps the UI test's screenshots.

## Sign-in

The hub's address and its owner token, kept as one keychain item named `Periscope hub`. The address must be `https`, except on this Mac itself. An agent's token is refused, because it can't take a tab over.
An ad hoc signature changes with every build, so macOS asks once per build whether the new app may read that item.
