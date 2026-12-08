#!/usr/bin/env bash
# Acceptance check 11: no Playwright anywhere (manifests, lockfiles, Dockerfiles, source), case-insensitive.
# docs/, scratch/, scripts/ (this check names its subject) and .github/ are exempt.
# Usage: scripts/check-no-playwright.sh [root]
set -euo pipefail
root="${1:-.}"
cd "$root"
hits="$(grep -rIil --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target \
  --exclude-dir=dist --exclude-dir=.angular --exclude-dir=.claude \
  --exclude-dir=docs --exclude-dir=scratch --exclude-dir=scripts --exclude-dir=.github \
  -e 'playwright' . || true)"
if [ -n "$hits" ]; then
  echo "FAIL: 'playwright' found in:" >&2
  echo "$hits" >&2
  exit 1
fi
echo "ok: no playwright outside docs/"
