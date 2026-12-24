#!/usr/bin/env bash
# Fails when APP was signed so that any program of the user may attach to it and read the owner token from its memory.
set -euo pipefail
rights=$(codesign -d --entitlements - --xml "$1" 2>/dev/null || true)
if grep -q get-task-allow <<<"$rights"; then
  echo "$1 is signed with get-task-allow" >&2
  exit 1
fi
codesign -dv "$1" 2>&1 | grep -q 'flags=.*runtime' || { echo "$1 has no hardened runtime" >&2; exit 1; }
echo "$1 is closed to other programs"
