#!/usr/bin/env bash
# Clean-install check: takes periscope as a stranger would (fresh HOME, empty folder, bare PATH, nothing from
# this checkout). The repo is a docs-and-compose product with no release object of its own: a stranger clones
# it and runs the compose file, so this fetches the default branch. It proves the README names a clone that
# works, every relative Markdown link resolves, every file the README tells you to open exists, every
# setting the README and the configuration page document is read by the code or the compose file, and the compose file is valid with
# the control plane and four engines. With docker on the PATH it also validates the rendered compose file and
# checks that the published images exist, without pulling them. A repo that cannot be fetched is a failure,
# never a skip.
set -euo pipefail

repo=Egoushka/periscope
name=periscope

if [[ -z "${OUTSIDER_CLEAN:-}" ]]; then
  self="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
  work=$(mktemp -d)
  mkdir -p "$work/home" "$work/cwd" "$work/tmp"
  cd "$work/cwd"
  exec env -i HOME="$work/home" TMPDIR="$work/tmp" PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin \
    OUTSIDER_CLEAN=1 OUTSIDER_WORK="$work" bash "$self"
fi
trap 'rm -rf "$OUTSIDER_WORK"' EXIT

step() { printf '\n== %s\n' "$*"; }
die() { printf 'OUTSIDER-FAIL: %s\n' "$*" >&2; exit 1; }
command -v curl >/dev/null || die "curl is not on the bare PATH"
command -v tar >/dev/null || die "tar is not on the bare PATH"

step "fetch the default branch of $repo"
mkdir -p "$HOME/src"
curl -fsSL "https://github.com/$repo/archive/HEAD.tar.gz" -o "$HOME/archive.tar.gz" || die "cannot download $repo: a stranger could not either"
tar -xzf "$HOME/archive.tar.gz" -C "$HOME/src" --strip-components=1
cd "$HOME/src"

step "README names the quick start and a licence"
grep -q "git clone .*github.com/$repo" README.md || die "README does not clone $repo"
grep -q 'cargo build -p periscope' README.md || die "README has no 'cargo build -p periscope' quick start"
grep -rq 'docker compose .*deploy/compose.yaml' README.md docs/guide || die "neither README nor docs/guide starts deploy/compose.yaml"
[[ -f deploy/compose.yaml ]] || die "the quick start needs deploy/compose.yaml, which is not in the repo"
[[ -f LICENSE ]] || die "no LICENSE"

step "every relative Markdown link and every file the README names resolves"
checked=0
while IFS= read -r file; do
  dir=$(dirname "$file")
  while IFS= read -r target; do
    path=${target%%#*}
    [[ -n "$path" ]] || continue
    [[ -e "$dir/$path" ]] || die "$file links $target, which is not in the repo"
    checked=$((checked + 1))
  done < <(grep -o ']([^)]*)' "$file" | sed 's/^](\(.*\))$/\1/' | grep -v -E '^(https?:|mailto:|#)' || true)
done < <(find . -name '*.md' -not -path '*/node_modules/*' | sort)
for path in $(grep -o '`[A-Za-z0-9_./-]*\.\(md\|yaml\)`' README.md | tr -d '`' | sort -u); do
  [[ -e "$path" ]] || die "README names $path, which is not in the repo"
  checked=$((checked + 1))
done
echo "$checked references"

step "every setting the README and the configuration page document is read by the code or the compose file"
for var in $(grep -oh '`PERISCOPE_[A-Z_]*`' README.md docs/guide/configuration.md | tr -d '`' | sort -u); do
  grep -rqs -- "$var" crates deploy || die "the docs name $var, which nothing in crates/ or deploy/ reads"
  echo "ok   $var"
done

step "the compose file has the control plane and the four engines"
for service in periscope chromium firefox moli lightpanda; do
  grep -q "^  $service:" deploy/compose.yaml || die "deploy/compose.yaml has no service '$service'"
  echo "ok   $service"
done

step "first run from the README"
if command -v docker >/dev/null && docker compose version >/dev/null 2>&1; then
  PERISCOPE_PROFILE_KEY=placeholder PERISCOPE_OWNER_TOKEN=placeholder PERISCOPE_AGENT_TOKEN=placeholder \
    docker compose -f deploy/compose.yaml config -q || die "docker compose rejects deploy/compose.yaml"
  echo "compose file renders"
  for image in $(sed -n 's/.*image: \${[A-Z_]*:-\([^}]*\)}.*/\1/p' deploy/compose.yaml | sort -u); do
    docker manifest inspect "$image" >/dev/null 2>&1 || die "the compose file's image $image is not published"
    echo "ok   $image"
  done
else
  echo "compose render and image check not run: docker with the compose plugin is not on the bare PATH"
fi

echo
echo "OUTSIDER-OK: $name: quick start, links, settings and compose file check out from the default branch"
