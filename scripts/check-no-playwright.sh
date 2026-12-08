#!/usr/bin/env bash
# Acceptance check 11: no Playwright anywhere (manifests, lockfiles, Dockerfiles, source), case-insensitive.
# docs/, scratch/, scripts/ (this check names its subject) and .github/ are exempt.
# package-lock.json is checked for installed packages only: vitest lists @vitest/browser-playwright as an
# optional peer, which is metadata, not an install.
# Usage: scripts/check-no-playwright.sh [root]
set -euo pipefail
root="${1:-.}"
cd "$root"
excludes=(--exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target \
  --exclude-dir=dist --exclude-dir=.angular --exclude-dir=.claude \
  --exclude-dir=docs --exclude-dir=scratch --exclude-dir=scripts --exclude-dir=.github)
hits="$(grep -rIil "${excludes[@]}" --exclude=package-lock.json -e 'playwright' . || true)"
installed="$(grep -rIl "${excludes[@]}" --include=package-lock.json -E '"node_modules/[^"]*playwright' . || true)"
hits="$(printf '%s\n%s\n' "$hits" "$installed" | sed '/^$/d')"
if [ -n "$hits" ]; then
  echo "FAIL: 'playwright' found in:" >&2
  echo "$hits" >&2
  exit 1
fi
echo "ok: no playwright outside docs/"
