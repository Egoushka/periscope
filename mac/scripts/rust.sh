#!/usr/bin/env bash
# Builds the Rust side and its Swift binding into mac/Generated. Usage: mac/scripts/rust.sh [debug|release]
set -euo pipefail
cd "$(dirname "$0")/../.."
profile="${1:-debug}"
# The app's own minimum, or the linker warns about newer objects.
export MACOSX_DEPLOYMENT_TARGET=14.0
flags=(-p periscope-mac --locked)
[ "$profile" = release ] && flags+=(--release)
cargo build "${flags[@]}" --lib
# The generator is a host tool: always a debug build, and its feature stays out of the app's library.
cargo build -p periscope-mac --locked --features bindgen --bin uniffi-bindgen --target-dir target/bindgen
out=mac/Generated
rm -rf "$out"
mkdir -p "$out/ffi"
target/bindgen/debug/uniffi-bindgen generate "target/$profile/libperiscope_mac.a" --language swift --out-dir "$out"
mv "$out"/*.h "$out/ffi/"
cat "$out"/*.modulemap > "$out/ffi/module.modulemap"
rm "$out"/*.modulemap
cp "target/$profile/libperiscope_mac.a" "$out/"
