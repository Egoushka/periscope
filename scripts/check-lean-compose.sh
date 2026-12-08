#!/usr/bin/env bash
# Acceptance check 14: the v0 compose files and the Dockerfiles contain no docker socket, no neko, no playwright.
# Usage: scripts/check-lean-compose.sh [root]
set -euo pipefail
root="${1:-.}"
cd "$root"
files=()
for f in deploy/*.yaml deploy/*.yml Dockerfile session/Dockerfile; do
  [ -f "$f" ] && files+=("$f")
done
[ -f deploy/compose.yaml ] || { echo "FAIL: deploy/compose.yaml missing" >&2; exit 1; }
[ -f Dockerfile ] && [ -f session/Dockerfile ] || { echo "FAIL: a Dockerfile is missing" >&2; exit 1; }
if grep -n -i -E 'docker\.sock|neko|playwright' "${files[@]}" >&2; then
  echo "FAIL: forbidden word in the files above" >&2
  exit 1
fi
echo "ok: ${#files[@]} files are lean"
