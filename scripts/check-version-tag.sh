#!/usr/bin/env bash
# The workspace version in Cargo.toml equals a release tag: `check-version-tag.sh [VERSION] [ROOT]`.
# With no VERSION it reads the newest v* tag (no tag: nothing to compare, exit 0). v0.1.1 was cut with Cargo.toml at 0.1.0,
# so the binary reported one version and the image tag another.
set -euo pipefail
root="${2:-$(cd "$(dirname "$0")/.." && pwd)}"
want="${1:-}"
if [ -z "$want" ]; then
  want="$(git -C "$root" tag --list 'v*' --sort=-v:refname 2>/dev/null | head -1)"
  [ -n "$want" ] || { echo "check-version-tag: no v* tag to compare"; exit 0; }
fi
want="${want#v}"
have="$(sed -n '/^\[workspace.package\]/,/^\[profile/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")"
[ "$have" = "$want" ] || { echo "check-version-tag: tag v$want but Cargo.toml [workspace.package] says ${have:-nothing}: bump it first" >&2; exit 1; }
echo "check-version-tag: $have"
