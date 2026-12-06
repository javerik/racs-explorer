#!/usr/bin/env bash
# Fails when a tracked file names the products and vendor racs-explorer must not refer to (#44):
# the former reference application, its SDK and libraries, or the vendor's short name as a word.
# Allowed exceptions are listed in scripts/clean-room-allow.txt (one `path:pattern` regex per line).
set -euo pipefail
cd "$(dirname "$0")/.."

words='cxexplorer|cx3d|cxsdk|cx_sdk|at-solutionpackage|automation technology|automationtechnology'
allow=scripts/clean-room-allow.txt

# git grep exits 1 for "no match"; anything above is an error (not a repository, "dubious ownership"
# in a CI container) and must fail the check instead of passing it with no hits.
tracked_grep() {
  local rc=0
  git grep -n -I "$@" -- . ':!scripts/check-clean-room.sh' || rc=$?
  if [ "$rc" -gt 1 ]; then
    echo "clean-room check: git grep failed (exit $rc)" >&2
    return "$rc"
  fi
}
hits="$( { tracked_grep -i -E "$words" || exit
           tracked_grep -P "\bAT('s)?\b" || exit; } | sort -u )"
if [ -f "$allow" ] && [ -n "$hits" ]; then
  hits="$(printf '%s\n' "$hits" | grep -v -E -f <(grep -v -E '^\s*(#|$)' "$allow") || true)"
fi
if [ -n "$hits" ]; then
  printf '%s\n' "$hits"
  echo "clean-room check: $(printf '%s\n' "$hits" | wc -l) line(s) above name the former reference product or vendor" >&2
  exit 1
fi
echo "clean-room check: ok"
