#!/usr/bin/env bash
# Clean-install check: acts as a stranger on a bare machine. Fresh HOME, an empty working directory, a bare PATH, nothing
# from this checkout. A stranger installs periscope from its published release: the control-plane image that the release
# tag pushes to ghcr.io. This finds the latest published release, then proves the image for that version can be pulled
# anonymously (its manifest answers), and that the release names the version the image carries.
# Exit 0 only when every step worked. No published release is a failure, not a skip.
# Optional: GH_TOKEN raises the GitHub API rate limit; it is never required.
set -euo pipefail

REPO=Egoushka/periscope
IMAGE=egoushka/periscope

fail() { echo "OUTSIDER-FAIL: $*" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME="$work/home"
mkdir -p "$HOME" "$work/empty"
cd "$work/empty"
export PATH=/usr/local/bin:/usr/bin:/bin
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME

command -v curl >/dev/null || fail "curl is required on the machine"

auth=()
[ -z "${GH_TOKEN:-}" ] || auth=(-H "Authorization: Bearer $GH_TOKEN")

echo "== latest release of $REPO"
code=$(curl -sS -o "$work/latest.json" -w '%{http_code}' ${auth[@]+"${auth[@]}"} \
  -H 'Accept: application/vnd.github+json' "https://api.github.com/repos/$REPO/releases/latest") \
  || fail "could not reach the GitHub API"
case "$code" in
  200) ;;
  404) fail "$REPO has no published release yet; there is nothing to install" ;;
  403 | 429) fail "GitHub API rate limit (HTTP $code); set GH_TOKEN and retry" ;;
  *) fail "GitHub API answered HTTP $code" ;;
esac
tag=$(sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' "$work/latest.json" | head -n 1)
[ -n "$tag" ] || fail "the latest release has no tag_name"
version=${tag#v}
echo "latest: $tag"

echo "== the control-plane image for $version can be pulled anonymously"
token=$(curl -fsS "https://ghcr.io/token?scope=repository:$IMAGE:pull" | sed -n 's/.*"token": *"\([^"]*\)".*/\1/p') \
  || fail "ghcr.io gave no anonymous pull token for $IMAGE"
[ -n "$token" ] || fail "ghcr.io gave no anonymous pull token for $IMAGE"
code=$(curl -sS -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $token" \
  -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json, application/vnd.docker.distribution.manifest.list.v2+json' \
  "https://ghcr.io/v2/$IMAGE/manifests/$version") || fail "could not reach ghcr.io"
[ "$code" = 200 ] || fail "ghcr.io/$IMAGE:$version answered HTTP $code; the release has no image to run"
echo "ghcr.io/$IMAGE:$version is published"
