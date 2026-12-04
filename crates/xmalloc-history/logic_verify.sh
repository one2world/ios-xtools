#!/bin/bash
# Logic-level acceptance:
#   - deterministic lines are compared byte-for-byte;
#   - callTree sibling runs with identical (count,size) are canonicalized
#     before comparison (implementation-defined tie order).
#
# Raw PASS/FAIL is printed separately so a logic PASS never hides a
# byte-level difference.
set -u

ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
REPO="$WORKSPACE"
BIN="${BIN:-$WORKSPACE/target/release/xmalloc_history}"
MEMGRAPH="${MEMGRAPH:-$REPO/tests/fixtures/memgraph/first.memgraph}"
ORIG="${ORIG:-/usr/bin/malloc_history}"
SYMBOLS="${SYMBOLS:-}"
NORM="$ROOT/normalize_calltree.py"
[ -x "$BIN" ] || { echo "missing $BIN" >&2; exit 2; }
[ -x "$ORIG" ] || { echo "missing $ORIG (logic oracle)" >&2; exit 2; }
[ -x "$NORM" ] || { echo "missing $NORM" >&2; exit 2; }

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
PASS=0
FAIL=0

run_case() {
  local desc="$1"; shift
  "$ORIG" "$MEMGRAPH" "$@" > "$TMP/orig" 2>"$TMP/orig.err"; local oc=$?
  if [ -n "$SYMBOLS" ]; then
    "$BIN" "$MEMGRAPH" "$@" --symbols "$SYMBOLS" > "$TMP/mine" 2>"$TMP/mine.err"; local mc=$?
  else
    "$BIN" "$MEMGRAPH" "$@" > "$TMP/mine" 2>"$TMP/mine.err"; local mc=$?
  fi
  local raw=FAIL
  [ "$oc" = "$mc" ] && cmp -s "$TMP/orig" "$TMP/mine" && raw=PASS
  # Every callTree case gets the equal-weight sibling normalization; the
  # non-callTree modes are expected to stay byte-exact anyway.
  "$NORM" < "$TMP/orig" > "$TMP/orig.norm"
  "$NORM" < "$TMP/mine" > "$TMP/mine.norm"
  if [ "$oc" = "$mc" ] && cmp -s "$TMP/orig.norm" "$TMP/mine.norm"; then
    printf 'LOGIC  %-48s raw=%s\n' "$desc" "$raw"
    PASS=$((PASS+1))
  else
    printf 'FAIL   %-48s raw=%s\n' "$desc" "$raw"
    diff -u "$TMP/orig.norm" "$TMP/mine.norm" | sed -n '1,12p' | sed 's/^/       /'
    FAIL=$((FAIL+1))
  fi
}

run_case "allEvents" -allEvents
run_case "allBySize" -allBySize
run_case "allByCount" -allByCount
run_case "callTree" -callTree
run_case "callTree -invert" -callTree -invert
run_case "callTree -chargeSystemLibraries" -callTree -chargeSystemLibraries
run_case "callTree -consolidateAllBySymbol" -callTree -consolidateAllBySymbol
run_case "callTree -consolidateSystemFramesBySymbol" -callTree -consolidateSystemFramesBySymbol
run_case "callTree -collapseRecursion" -callTree -collapseRecursion
run_case "callTree -invert -chargeSystemLibraries" -callTree -invert -chargeSystemLibraries
run_case "callTree -invert -showContent" -callTree -invert -showContent
run_case "callTree -chargeSystemLibraries -showContent" -callTree -chargeSystemLibraries -showContent

echo
echo "symbols: ${SYMBOLS:-<none>}"
echo "== logic acceptance: PASS=$PASS FAIL=$FAIL =="
[ "$FAIL" -eq 0 ]
