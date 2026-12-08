#!/bin/bash
# Fixture-agnostic acceptance & macOS differential verification for xmalloc_history.
# Usage:
#   bash crates/xmalloc-history/verify.sh           # fast mode
#   bash crates/xmalloc-history/verify.sh --full    # full modifier & error matrix
set -u

FULL=0
[ "${1:-}" = "--full" ] && FULL=1

ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xmalloc_history}"
ORIG="${ORIG:-/usr/bin/malloc_history}"
[ ! -x "$BIN" ] && [ -x "$BIN.exe" ] && BIN="$BIN.exe"
[ -x "$BIN" ] || { echo "error: missing $BIN" >&2; exit 2; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/xmh-verify.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

PASS=0; FAIL=0; SKIP=0
pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
fail() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$1" >&2; }
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }

echo "== xmalloc_history acceptance =="

# 1. Portable CLI & error diagnostics (no memgraph required)
"$BIN" >"$TMP/noarg.out" 2>"$TMP/noarg.err"
if [ "$?" -eq 255 ] && grep -q "no process id or name specified" "$TMP/noarg.err"; then
  pass "cli: missing target exit 255"
else
  fail "cli: missing target exit 255"
fi

printf 'INVALID_DATA' >"$TMP/bad.memgraph"
"$BIN" "$TMP/bad.memgraph" -allBySize >"$TMP/bad.out" 2>"$TMP/bad.err"
if [ "$?" -eq 255 ] && grep -q "unable to read input graph" "$TMP/bad.err"; then
  pass "cli: invalid memgraph format rejected"
else
  fail "cli: invalid memgraph format rejected"
fi

# 2. Differential verification against /usr/bin/malloc_history on user-placed fixtures
GRAPHS=()
for name in first.memgraph second.memgraph third.memgraph iphone.memgraph; do
  [ -f "$WORKSPACE/tests/fixtures/memgraph/$name" ] && GRAPHS+=("$WORKSPACE/tests/fixtures/memgraph/$name")
done

if [ "${#GRAPHS[@]}" -eq 0 ]; then
  skip "memgraph differential checks (no *.memgraph in tests/fixtures/memgraph/)"
elif [ ! -x "$ORIG" ]; then
  skip "memgraph differential checks (/usr/bin/malloc_history unavailable)"
else
  diff_case() {
    local g="$1" desc="$2"; shift 2
    "$ORIG" "$g" "$@" >"$TMP/o.out" 2>"$TMP/o.err"; local oc=$?
    "$BIN" "$g" "$@" >"$TMP/m.out" 2>"$TMP/m.err"; local mc=$?
    sed -i '' '/^(VMUBacktraceUniquing): Invalid parent node/d' "$TMP/o.err" "$TMP/m.err" 2>/dev/null || true
    if [ "$oc" = "$mc" ] && cmp -s "$TMP/o.out" "$TMP/m.out"; then
      pass "$desc"
    else
      fail "$desc (exit $oc vs $mc)"
      diff -u "$TMP/o.out" "$TMP/m.out" | head -n 8 >&2 || true
    fi
  }

  for g in "${GRAPHS[@]}"; do
    bn=$(basename "$g")
    # Skip graphs captured without MallocStackLogging (exit 249 on both)
    "$ORIG" "$g" -allBySize >"$TMP/probe.out" 2>"$TMP/probe.err"
    if [ "$?" -eq 249 ]; then
      "$BIN" "$g" -allBySize >/dev/null 2>&1
      [ "$?" -eq 249 ] && pass "$bn: no-MSL exit 249 exact" || fail "$bn: no-MSL exit 249"
      continue
    fi

    diff_case "$g" "$bn: -allBySize" -allBySize
    diff_case "$g" "$bn: -allByCount" -allByCount
    diff_case "$g" "$bn: -callTree" -callTree
    # -allEvents works on lite snapshots or full-stack DISKLOGS snapshots
    "$ORIG" "$g" -allEvents >"$TMP/ae.out" 2>/dev/null
    if [ "$?" -eq 0 ]; then
      diff_case "$g" "$bn: -allEvents" -allEvents
    fi

    if [ "$FULL" -eq 1 ]; then
      for flags in \
        "-allBySize -q" "-allBySize -fullStacks" \
        "-allByCount -q" \
        "-callTree -q" "-callTree -virtual" "-callTree -invert" \
        "-callTree -showContent" "-callTree -noContent" \
        "-callTree -collapseRecursion" "-callTree -chargeSystemLibraries" \
        "-callTree -consolidateAllBySymbol" "-callTree -consolidateSystemFramesBySymbol" \
        "-callTree -invert -chargeSystemLibraries" "-callTree malloc[16-]"
      do
        # shellcheck disable=SC2086
        diff_case "$g" "$bn: $flags" $flags
      done
      # Error usage checks
      diff_case "$g" "$bn: usage no-mode"
      diff_case "$g" "$bn: two-modes error" -allBySize -callTree
      diff_case "$g" "$bn: hwm+showContent error" -highWaterMark -callTree -showContent
    fi
  done
fi

echo "== xmalloc_history summary: PASS=$PASS FAIL=$FAIL SKIP=$SKIP =="
[ "$FAIL" -eq 0 ]
