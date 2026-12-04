#!/bin/bash
# Multi-graph semantic acceptance.
#
#   FIRST_GRAPH=first.memgraph \
#   THIRD_GRAPH=/tmp/third.memgraph \
#   THIRD_SYMBOLS=third.tsv \
#   crates/xmalloc-history/verify_multi.sh
#
# A graph is optional; at least one must be set.  Sidecars are authoritative
# name/owner/content backups, not generated from the port's own output.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
FAIL=0

run_one() {
  local name="$1" graph="$2" symbols="$3"
  [ -n "$graph" ] || return 0
  if [ ! -f "$graph" ]; then
    echo "SKIP  $name: missing $graph" >&2
    return 0
  fi
  echo
  echo "== $name: $graph =="
  if [ -n "$symbols" ]; then
    MEMGRAPH="$graph" SYMBOLS="$symbols" "$ROOT/logic_verify.sh" || FAIL=1
  else
    MEMGRAPH="$graph" "$ROOT/logic_verify.sh" || FAIL=1
  fi
}

run_one first "${FIRST_GRAPH:-}" "${FIRST_SYMBOLS:-}"
run_one third "${THIRD_GRAPH:-}" "${THIRD_SYMBOLS:-}"
run_one second "${SECOND_GRAPH:-}" "${SECOND_SYMBOLS:-}"

if [ -z "${FIRST_GRAPH:-}${THIRD_GRAPH:-}${SECOND_GRAPH:-}" ]; then
  echo "set FIRST_GRAPH / THIRD_GRAPH / SECOND_GRAPH" >&2
  exit 2
fi
exit "$FAIL"
