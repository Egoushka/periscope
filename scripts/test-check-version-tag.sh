#!/usr/bin/env bash
# Self-test of check-version-tag.sh: it passes on a match and can fail.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
d="$(mktemp -d)"; trap 'rm -rf "$d"' EXIT
printf '[workspace]\nmembers = []\n\n[workspace.package]\nedition = "2024"\nversion = "1.2.3"\n\n[profile.dev]\ndebug = 0\n' > "$d/Cargo.toml"
"$here/check-version-tag.sh" 1.2.3 "$d" >/dev/null
"$here/check-version-tag.sh" v1.2.3 "$d" >/dev/null
if "$here/check-version-tag.sh" 1.2.4 "$d" >/dev/null 2>&1; then echo "FAILED: a differing tag passed"; exit 1; fi
# the repo itself: the manifest equals the newest tag
"$here/check-version-tag.sh" >/dev/null
echo "ok"
