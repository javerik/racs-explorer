#!/usr/bin/env bash
# Runs the workspace tests once with coverage and writes the reports GitLab reads (issue #29):
#   junit.xml     test results (cargo-nextest, profile `ci` in .config/nextest.toml)
#   coverage.xml  line coverage, Cobertura (cargo-llvm-cov)
# and prints "line coverage: NN.NN%" for the job's `coverage:` regex. Fails when a test fails or
# line coverage is below MIN_LINES (default 80). tools/progress-site is its own workspace and not measured.
# Needs cargo-nextest, cargo-llvm-cov and the llvm-tools-preview rustup component.
set -uo pipefail

MIN_LINES="${MIN_LINES:-80}"
cd "$(dirname "$0")/.."

tests=0
cargo llvm-cov nextest --workspace --profile ci --no-report || tests=$?

# cargo-llvm-cov builds in <target>/llvm-cov-target; nextest puts the report under nextest/ci there.
junit="$(find "${CARGO_TARGET_DIR:-target}" -path '*/nextest/ci/junit.xml' -newer .config/nextest.toml \
  -printf '%T@ %p\n' 2>/dev/null | sort -n | tail -1 | cut -d' ' -f2-)"
if [ -n "$junit" ]; then
  cp "$junit" junit.xml
else
  echo "no JUnit report found under ${CARGO_TARGET_DIR:-target}" >&2
fi

report=0
cargo llvm-cov report --cobertura --output-path coverage.xml || report=$?
cargo llvm-cov report --summary-only > coverage-summary.txt || report=$?
cat coverage-summary.txt
lines="$(awk '/^TOTAL/ { sub("%", "", $10); print $10 }' coverage-summary.txt)"

if [ "$tests" -ne 0 ]; then
  echo "tests failed (exit $tests)" >&2
  exit "$tests"
fi
if [ "$report" -ne 0 ] || [ -z "$lines" ]; then
  echo "coverage report failed" >&2
  exit 1
fi
echo "line coverage: ${lines}%"
if awk -v l="$lines" -v m="$MIN_LINES" 'BEGIN { exit !(l < m) }'; then
  echo "line coverage ${lines}% is below the minimum of ${MIN_LINES}%" >&2
  exit 1
fi
