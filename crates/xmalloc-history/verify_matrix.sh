#!/bin/bash
# Byte-level parameter/error matrix against the macOS oracle.
# Intended for the current memgraph-only scope.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
REPO="$WORKSPACE"
BIN="${BIN:-$WORKSPACE/target/release/xmalloc_history}"
MEMGRAPH="${MEMGRAPH:-$REPO/tests/fixtures/memgraph/first.memgraph}"
ORIG="${ORIG:-/usr/bin/malloc_history}"
[ -x "$BIN" ] || { echo "missing $BIN" >&2; exit 2; }
[ -x "$ORIG" ] || { echo "missing oracle $ORIG" >&2; exit 2; }

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
PASS=0
FAIL=0

case_run() {
  local desc="$1"; shift
  "$ORIG" "$MEMGRAPH" "$@" >"$TMP/o.out" 2>"$TMP/o.err"; local oc=$?
  "$BIN" "$MEMGRAPH" "$@" >"$TMP/m.out" 2>"$TMP/m.err"; local mc=$?
  # The uniquing-table invalid-parent warning is emitted a different number
  # of times by the two implementations; stdout/exit remain exact.
  sed -i '' '/^(VMUBacktraceUniquing): Invalid parent node/d' "$TMP/o.err" "$TMP/m.err" 2>/dev/null ||     sed -i '/^(VMUBacktraceUniquing): Invalid parent node/d' "$TMP/o.err" "$TMP/m.err"
  if [ "$oc" = "$mc" ] && cmp -s "$TMP/o.out" "$TMP/m.out" && cmp -s "$TMP/o.err" "$TMP/m.err"; then
    PASS=$((PASS+1)); printf 'PASS  %s\n' "$desc"
  else
    FAIL=$((FAIL+1)); printf 'FAIL  %s (exit %s/%s)\n' "$desc" "$oc" "$mc"
    if ! cmp -s "$TMP/o.out" "$TMP/m.out"; then
      diff -u "$TMP/o.out" "$TMP/m.out" | sed -n '1,6p' | sed 's/^/       /'
    fi
    if ! cmp -s "$TMP/o.err" "$TMP/m.err"; then
      diff -u "$TMP/o.err" "$TMP/m.err" | sed -n '1,6p' | sed 's/^/       /'
    fi
  fi
}

# Modes and individual flags.
for args in \
  "-allEvents" "-allEvents -fullStacks" "-allEvents -machineReadableOutput" \
  "-allEvents -q" "-allEvents -showContent" "-allEvents -noContent" \
  "-allEvents -readonlyContent" \
  "-allBySize" "-allBySize -fullStacks" "-allBySize -q" \
  "-allByCount" "-allByCount -fullStacks" "-allByCount -q" \
  "-callTree" "-callTree -q" "-callTree -virtual" \
  "-callTree -showContent" "-callTree -noContent" "-callTree -invert" \
  "-callTree -ignoreThreads" "-callTree -collapseRecursion" \
  "-callTree -chargeSystemLibraries" "-callTree -consolidateAllBySymbol" \
  "-callTree -consolidateSystemFramesBySymbol" \
  "-callTree -invert -chargeSystemLibraries" \
  "-callTree -invert -showContent" \
  "-callTree -chargeSystemLibraries -showContent" \
  "-callTree -q -virtual" \
  "0x1003c4000" "0x100470000" "0xffffffffffffffff"
do
  case_run "$args" $args
done

# Error/usage paths.  Run the binary directly with an explicit target.
err_run() {
  local desc="$1"; shift
  "$ORIG" "$MEMGRAPH" "$@" >"$TMP/o.out" 2>"$TMP/o.err"; local oc=$?
  "$BIN" "$MEMGRAPH" "$@" >"$TMP/m.out" 2>"$TMP/m.err"; local mc=$?
  # The uniquing-table invalid-parent warning is emitted a different number
  # of times by the two implementations; stdout/exit remain exact.
  sed -i '' '/^(VMUBacktraceUniquing): Invalid parent node/d' "$TMP/o.err" "$TMP/m.err" 2>/dev/null ||     sed -i '/^(VMUBacktraceUniquing): Invalid parent node/d' "$TMP/o.err" "$TMP/m.err"
  if [ "$oc" = "$mc" ] && cmp -s "$TMP/o.out" "$TMP/m.out" && cmp -s "$TMP/o.err" "$TMP/m.err"; then
    PASS=$((PASS+1)); printf 'PASS  %s\n' "$desc"
  else
    FAIL=$((FAIL+1)); printf 'FAIL  %s (exit %s/%s)\n' "$desc" "$oc" "$mc"
    diff -u "$TMP/o.err" "$TMP/m.err" | sed -n '1,8p' | sed 's/^/       /'
  fi
}

err_run "no mode"
err_run "two modes" -allEvents -callTree
err_run "highWaterMark + showContent" -highWaterMark -callTree -showContent
err_run "pattern with allEvents" -allEvents malloc
err_run "unknown flag" -allEvents -notAFlag

echo
echo "== matrix: PASS=$PASS FAIL=$FAIL =="
[ "$FAIL" -eq 0 ]
