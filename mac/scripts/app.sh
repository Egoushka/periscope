#!/usr/bin/env bash
# Builds Periscope.app, signed for this Mac only (ad hoc), into mac/build/. Needs Xcode 16 or later, xcodegen and Rust.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/rust.sh release
xcodegen generate --quiet
xcodebuild -project Periscope.xcodeproj -scheme Periscope -configuration Release -derivedDataPath build/derived build | tail -5
rm -rf build/Periscope.app
cp -R build/derived/Build/Products/Release/Periscope.app build/
codesign --verify --strict build/Periscope.app
scripts/closed.sh build/Periscope.app
echo "mac/build/Periscope.app"
