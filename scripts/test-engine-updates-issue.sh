#!/usr/bin/env bash
# engine-updates-issue.sh against a fake gh that holds issues in a file and runs the real jq filter.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
d="$(mktemp -d)"; trap 'rm -rf "$d"' EXIT
mkdir "$d/bin"
cat > "$d/bin/gh" <<'G'
#!/usr/bin/env bash
set -euo pipefail
db="$FAKE/db.json"; cmd="$2"; shift 2
put() { jq "$@" "$db" > "$db.new"; mv "$db.new" "$db"; }
arg() { local want="$1"; shift; while [ $# -gt 0 ]; do [ "$1" != "$want" ] || { printf '%s' "$2"; return; }; shift; done; }
case "$cmd" in
  list) jq -r "$(arg --jq "$@")" "$db" ;;
  view) jq -r --argjson n "$1" '.[] | select(.number == $n) | .body' "$db" ;;
  create) echo create >> "$FAKE/log"; put --arg t "$TITLE" --rawfile b "$(arg --body-file "$@")" '. + [{number: (length + 1), title: $t, state: "OPEN", author: {login: "app/github-actions"}, body: ($b | rtrimstr("\n"))}]' ;;
  edit) echo edit >> "$FAKE/log"; f="$(arg --body-file "$@")"; if [ -n "$f" ]; then b="$(cat "$f")"; else b="$(arg --body "$@")"; fi
    put --argjson n "$1" --arg b "$b" 'map(if .number == $n then .body = $b else . end)' ;;
  close) echo close >> "$FAKE/log"; put --argjson n "$1" 'map(if .number == $n then .state = "CLOSED" else . end)' ;;
  reopen) [ ! -e "$FAKE/no-reopen" ] || exit 1; echo reopen >> "$FAKE/log"; put --argjson n "$1" 'map(if .number == $n then .state = "OPEN" else . end)' ;;
  *) echo "fake gh: $cmd" >&2; exit 9 ;;
esac
G
chmod +x "$d/bin/gh"
export FAKE="$d" TITLE="Chromium is missing security fixes" PATH="$d/bin:$PATH"
# A person's issue with the same title is never touched.
echo '[{"number":1,"title":"Chromium is missing security fixes","state":"OPEN","author":{"login":"someone"},"body":"mine"}]' > "$d/db.json"
echo one > "$d/one"; echo two > "$d/two"
step() { # name, expected gh writes, missing, body
  : > "$d/log"; "$here/engine-updates-issue.sh" "$3" "$4" >/dev/null
  got="$(paste -sd, "$d/log")"
  [ "$got" = "$2" ] || { echo "FAILED $1: expected '$2', got '$got'" >&2; exit 1; }
}
step "nothing missing, no issue" "" 0 "$d/none"
step "first gap opens one" "create" 1 "$d/one"
step "the next hour changes nothing" "" 1 "$d/one"
step "a new gap edits it" "edit" 1 "$d/two"
"$d/bin/gh" issue close 2
step "closed by hand stays closed" "" 1 "$d/two"
step "a new gap reopens it" "reopen,edit" 1 "$d/one"
"$d/bin/gh" issue close 2
touch "$d/no-reopen"; : > "$d/log"
if "$here/engine-updates-issue.sh" 1 "$d/two" >/dev/null 2>&1; then echo "FAILED: a failed reopen passed" >&2; exit 1; fi
rm "$d/no-reopen"
step "a failed reopen is tried again" "reopen,edit" 1 "$d/two"
step "caught up closes it" "edit,close" 0 "$d/none"
step "still caught up" "" 0 "$d/none"
step "the same gap after a rollback reopens it" "reopen,edit" 1 "$d/one"
[ "$(jq -r '.[0].body' "$d/db.json")" = mine ] && [ "$(jq length "$d/db.json")" = 2 ]
echo "engine-updates-issue: ok"
