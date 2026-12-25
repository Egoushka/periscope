#!/usr/bin/env bash
# Self-test of check-version-tag.sh: it passes on a match and can fail.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
d="$(mktemp -d)"; trap 'rm -rf "$d"' EXIT
printf '[workspace]\nmembers = []\n\n[workspace.package]\nedition = "2024"\nversion = "1.2.3"\n\n[profile.dev]\ndebug = 0\n' > "$d/Cargo.toml"
lock() { # VERSION_OF_OUR_SECOND_CRATE
  printf 'version = 4\n\n[[package]]\nname = "a"\nversion = "1.2.3"\n\n[[package]]\nname = "a-e2e"\nversion = "%s"\ndependencies = [\n "z",\n]\n\n[[package]]\nname = "z"\nversion = "9.9.9"\nsource = "registry+x"\n' "$1" > "$d/Cargo.lock"
}
lock 1.2.3
mkdir "$d/ts"
npm_files() { # PACKAGE LOCK LOCK_ROOT
  printf '{\n  "name": "x",\n  "version": "%s",\n  "type": "module"\n}\n' "$1" > "$d/ts/package.json"
  printf '{\n  "name": "x",\n  "version": "%s",\n  "packages": {\n    "": {\n      "name": "x",\n      "version": "%s"\n    },\n    "node_modules/y": {\n      "version": "9.9.9"\n    }\n  }\n}\n' "$2" "$3" > "$d/ts/package-lock.json"
}
npm_files 1.2.3 1.2.3 1.2.3
"$here/check-version-tag.sh" 1.2.3 "$d" >/dev/null
"$here/check-version-tag.sh" v1.2.3 "$d" >/dev/null
if "$here/check-version-tag.sh" 1.2.4 "$d" >/dev/null 2>&1; then echo "FAILED: a differing tag passed"; exit 1; fi
lock 1.2.2
if "$here/check-version-tag.sh" 1.2.3 "$d" >/dev/null 2>&1; then echo "FAILED: a crate left behind in Cargo.lock passed"; exit 1; fi
lock 1.2.3
for v in "1.2.4 1.2.3 1.2.3" "1.2.3 1.2.4 1.2.3" "1.2.3 1.2.3 1.2.4"; do
  # shellcheck disable=SC2086
  npm_files $v
  if "$here/check-version-tag.sh" 1.2.3 "$d" >/dev/null 2>&1; then echo "FAILED: differing npm versions passed: $v"; exit 1; fi
done
rm "$d/ts/package-lock.json"; printf '{}\n' > "$d/ts/package.json"
if "$here/check-version-tag.sh" 1.2.3 "$d" >/dev/null 2>&1; then echo "FAILED: missing npm versions passed"; exit 1; fi
# the repo itself: the manifests equal each other and the newest tag
"$here/check-version-tag.sh" >/dev/null
echo "ok"
