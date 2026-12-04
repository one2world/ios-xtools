#!/bin/bash
# Current-milestone acceptance on macOS:
#   - cargo test
#   - no Apple-runtime dependency audit
#   - first graph exact + logic
#   - optional third/second graphs with authoritative sidecars
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
cd "$ROOT"
FAIL=0

echo "== cargo test =="
cargo test || FAIL=1

echo
echo "== no Apple runtime dependency =="
./verify_no_macos.sh || FAIL=1

echo
echo "== first graph =="
./verify.sh --logic || FAIL=1

if [ -n "${THIRD_GRAPH:-}" ]; then
  echo
  echo "== multi-graph =="
  FIRST_GRAPH="${FIRST_GRAPH:-$ROOT/../../tests/fixtures/memgraph/first.memgraph}" \
  THIRD_GRAPH="$THIRD_GRAPH" THIRD_SYMBOLS="${THIRD_SYMBOLS:-}" \
  ./verify_multi.sh || FAIL=1
fi

echo
[ "$FAIL" -eq 0 ] && echo "RESULT: MACOS ACCEPTANCE PASSED" || echo "RESULT: MACOS ACCEPTANCE FAILED"
exit "$FAIL"
