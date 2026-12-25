#!/usr/bin/env bash
# One version everywhere: Cargo.toml [workspace.package], every crate of ours in Cargo.lock, ts/package.json, ts/package-lock.json and the release tag.
# `check-version-tag.sh [VERSION] [ROOT]`. With no VERSION it reads the newest v* tag; with no tag at all only the files
# are compared. v0.1.1 was cut with Cargo.toml at 0.1.0, so the binary reported one version and the image tag another.
set -euo pipefail
root="${2:-$(cd "$(dirname "$0")/.." && pwd)}"
want="${1:-}"
have="$(sed -n '/^\[workspace.package\]/,/^\[profile/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")"
[ -n "$have" ] || { echo "check-version-tag: no version in Cargo.toml [workspace.package]" >&2; exit 1; }

same() { # LABEL VERSION
  [ "$2" = "$have" ] || { echo "check-version-tag: $1 says ${2:-nothing} but Cargo.toml says $have" >&2; exit 1; }
}
# The indentation picks the package's own field: npm writes both files with two spaces.
field() { sed -n "s/^$2\"version\": \"\([^\"]*\)\",\{0,1\}\$/\1/p" "$root/$1" 2>/dev/null | head -1 || true; }
# A crate of ours has no `source` line in the lock file. One left behind fails every `--locked` build (first v0.1.2 tag).
[ -f "$root/Cargo.lock" ] || { echo "check-version-tag: no Cargo.lock" >&2; exit 1; }
while read -r crate version; do
  same "Cargo.lock $crate" "$version"
done < <(awk -v RS= '/^\[\[package\]\]/ && !/\nsource = / { gsub(/"/, ""); print $4, $7 }' "$root/Cargo.lock")
same "ts/package.json" "$(field ts/package.json '  ')"
same "ts/package-lock.json" "$(field ts/package-lock.json '  ')"
same "ts/package-lock.json packages[\"\"]" "$(field ts/package-lock.json '      ')"

if [ -z "$want" ]; then
  want="$(git -C "$root" tag --list 'v*' --sort=-v:refname 2>/dev/null | head -1)"
  [ -n "$want" ] || { echo "check-version-tag: $have, no v* tag to compare"; exit 0; }
fi
want="${want#v}"
[ "$have" = "$want" ] || { echo "check-version-tag: tag v$want but the files say $have: bump them first" >&2; exit 1; }
echo "check-version-tag: $have"
