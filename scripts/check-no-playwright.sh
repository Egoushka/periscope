#!/usr/bin/env bash
# Acceptance check 11: no Playwright dependency or use in the product (manifests, lockfiles, Dockerfiles,
# source), case-insensitive. docs/, scratch/, scripts/ (this check names its subject) and .github/ are exempt.
# The periscope-test compatibility layer names Playwright deliberately: crates/periscope-test (runner config
# discovery and comparison bench), ts/ (the @periscope/test surface), crates/periscope-engines/src/find.rs (looks
# in Playwright's Chromium cache) and VISION.md. None of them may declare a Playwright dependency.
# package-lock.json is checked for installed packages only: vitest lists @vitest/browser-playwright as an
# optional peer, which is metadata, not an install.
# Usage: scripts/check-no-playwright.sh [root]
set -euo pipefail
root="${1:-.}"
cd "$root"
excludes=(--exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target \
  --exclude-dir=dist --exclude-dir=.angular --exclude-dir=.claude \
  --exclude-dir=docs --exclude-dir=scratch --exclude-dir=scripts --exclude-dir=.github)
compat=(--exclude-dir=periscope-test --exclude-dir=ts --exclude=find.rs --exclude=VISION.md)
hits="$(grep -rIil "${excludes[@]}" "${compat[@]}" --exclude=package-lock.json -e 'playwright' . || true)"
installed="$(grep -rIl "${excludes[@]}" --include=package-lock.json -E '"node_modules/[^"]*playwright' . || true)"
deps="$(grep -rIl "${excludes[@]}" --include=Cargo.toml --include=package.json \
  -E '"[^"]*playwright[^"]*"[[:space:]]*:|^[[:space:]]*[A-Za-z0-9_-]*playwright[A-Za-z0-9_-]*[[:space:]]*=' . || true)"
hits="$(printf '%s\n%s\n%s\n' "$hits" "$installed" "$deps" | sed '/^$/d' | sort -u)"
if [ -n "$hits" ]; then
  echo "FAIL: 'playwright' found in:" >&2
  echo "$hits" >&2
  exit 1
fi
echo "ok: no playwright outside docs/"
