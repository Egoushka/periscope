#!/usr/bin/env bash
# Fails when a `cargo test` log shows zero passed tests, any ignored (skipped) or failed test, or no `test result:` line.
# Usage: scripts/check-test-results.sh <cargo-test-log>
set -euo pipefail
log="${1:?usage: check-test-results.sh <log>}"
awk '
  /^test result:/ {
    lines++
    for (i = 1; i <= NF; i++) {
      if ($i ~ /^passed;?$/)  passed  += $(i-1)
      if ($i ~ /^failed;?$/)  failed  += $(i-1)
      if ($i ~ /^ignored;?$/) ignored += $(i-1)
    }
  }
  END {
    printf "tests: %d result lines, %d passed, %d failed, %d ignored\n", lines, passed, failed, ignored
    if (lines == 0)  { print "FAIL: no `test result:` line, the suite did not run"; exit 1 }
    if (passed == 0) { print "FAIL: zero tests ran"; exit 1 }
    if (failed > 0)  { print "FAIL: failed tests"; exit 1 }
    if (ignored > 0) { print "FAIL: skipped (ignored) tests"; exit 1 }
  }' "$log"
