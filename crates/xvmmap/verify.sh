#!/bin/bash
# Fixture-agnostic acceptance & macOS differential verification for xvmmap.
set -u

ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xvmmap}"
ORIG="${ORIG:-/usr/bin/vmmap}"
[ ! -x "$BIN" ] && [ -x "$BIN.exe" ] && BIN="$BIN.exe"
[ -x "$BIN" ] || { echo "error: missing $BIN" >&2; exit 2; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/xvmmap-verify.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

PASS=0; FAIL=0; SKIP=0
pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
fail() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$1" >&2; }
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }

echo "== xvmmap acceptance =="

# 1. Portable CLI & error diagnostics
if "$BIN" -help >"$TMP/h.out" 2>&1 && grep -q "Usage: vmmap" "$TMP/h.out"; then
  pass "cli: -help"
else
  fail "cli: -help"
fi

"$BIN" >"$TMP/noarg.out" 2>"$TMP/noarg.err"
if [ "$?" -eq 255 ] && grep -q "no process specified" "$TMP/noarg.err"; then
  pass "cli: missing target exit 255"
else
  fail "cli: missing target exit 255"
fi

printf 'BAD_GRAPH' >"$TMP/bad.memgraph"
"$BIN" "$TMP/bad.memgraph" >"$TMP/bad.out" 2>"$TMP/bad.err"
if [ "$?" -eq 255 ] && grep -q "unable to read input graph" "$TMP/bad.err"; then
  pass "cli: malformed memgraph rejected"
else
  fail "cli: malformed memgraph rejected"
fi

# 2. Differential verification against /usr/bin/vmmap on user-placed fixtures
GRAPHS=()
for name in first.memgraph second.memgraph third.memgraph iphone.memgraph; do
  [ -f "$WORKSPACE/tests/fixtures/memgraph/$name" ] && GRAPHS+=("$WORKSPACE/tests/fixtures/memgraph/$name")
done

if [ "${#GRAPHS[@]}" -eq 0 ]; then
  skip "memgraph differential checks (no *.memgraph in tests/fixtures/memgraph/)"
elif [ ! -x "$ORIG" ]; then
  skip "memgraph differential checks (/usr/bin/vmmap unavailable)"
else
  diff_case() {
    local desc="$1"; shift
    "$ORIG" "$@" >"$TMP/o.out" 2>"$TMP/o.err"; local oc=$?
    "$BIN" "$@" >"$TMP/m.out" 2>"$TMP/m.err"; local mc=$?
    if [ "$oc" = "$mc" ] && cmp -s "$TMP/o.out" "$TMP/m.out"; then
      pass "$desc"
    else
      fail "$desc (exit $oc vs $mc)"
      diff -u "$TMP/o.out" "$TMP/m.out" | head -n 8 >&2 || true
    fi
  }

  for g in "${GRAPHS[@]}"; do
    bn=$(basename "$g")
    diff_case "$bn: default" "$g"
    diff_case "$bn: -summary" -summary "$g"
    diff_case "$bn: -summary -pages" -summary -pages "$g"
    diff_case "$bn: -v" -v "$g"
    diff_case "$bn: -noCoalesce -allSplitLibs" -noCoalesce -allSplitLibs "$g"
    diff_case "$bn: -interleaved -w" -interleaved -w "$g"
    diff_case "$bn: -stacks" -stacks "$g"
  done
fi

echo "== xvmmap summary: PASS=$PASS FAIL=$FAIL SKIP=$SKIP =="
[ "$FAIL" -eq 0 ]
