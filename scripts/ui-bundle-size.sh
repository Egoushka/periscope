#!/usr/bin/env bash
# Acceptance check 15: print the UI's initial bundle size, i.e. the js and css files index.html loads at start.
# Usage: scripts/ui-bundle-size.sh [ui/dist/periscope/browser]
set -euo pipefail
dir="${1:-ui/dist/periscope/browser}"
index="$dir/index.html"
[ -f "$index" ] || { echo "FAIL: $index not found" >&2; exit 1; }
raw=0; gz=0; n=0
while read -r ref; do
  f="$dir/${ref#/}"
  [ -f "$f" ] || continue
  r=$(stat -c %s "$f"); g=$(gzip -9 -c "$f" | wc -c)
  printf '  %-40s %9d B raw %9d B gzip\n' "$ref" "$r" "$g"
  raw=$((raw + r)); gz=$((gz + g)); n=$((n + 1))
done < <(grep -oE '(src|href)="[^"]+\.(js|css)"' "$index" | sed -E 's/^[a-z]+="//; s/"$//' | sort -u)
[ "$n" -gt 0 ] || { echo "FAIL: index.html references no js or css" >&2; exit 1; }
echo "UI initial bundle: $n files, $raw bytes raw, $gz bytes gzip"
