#!/usr/bin/env bash
# Keep one issue in step with engine-updates.py. Usage: TITLE=… GH_REPO=… engine-updates-issue.sh 0|1 BODY_FILE
set -euo pipefail
missing="$1" body="$2"
: "${TITLE:?}"
caught_up="The pinned Chromium has every Critical and High fix of stable."

# Filtered here, not with --author: gh sends that as a login that matches no bot and answers with an empty list.
found="$(gh issue list --state all --limit 1000 --json number,title,state,author \
  --jq 'map(select(.title == env.TITLE and .author.login == "app/github-actions")) | max_by(.number) // empty | "\(.number) \(.state)"')"
read -r n state <<<"$found" || true

if [ "$missing" = 1 ]; then
  if [ -z "$n" ]; then
    gh issue create --title "$TITLE" --body-file "$body"
  elif [ "$(gh issue view "$n" --json body --jq .body)" != "$(cat "$body")" ]; then
    # Reopen first: the next run compares bodies, so a reopen that failed after the edit would never be tried again.
    [ "$state" = OPEN ] || gh issue reopen "$n"
    gh issue edit "$n" --body-file "$body"
  fi
elif [ -n "$n" ] && [ "$state" = OPEN ]; then
  gh issue edit "$n" --body "$caught_up"
  gh issue close "$n"
fi
