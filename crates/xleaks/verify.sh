#!/bin/bash
# Fixture-agnostic acceptance & macOS differential verification for xleaks.
set -u

ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xleaks}"
ORIG="${ORIG:-/usr/bin/leaks}"
[ ! -x "$BIN" ] && [ -x "$BIN.exe" ] && BIN="$BIN.exe"
[ -x "$BIN" ] || { echo "error: missing $BIN" >&2; exit 2; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/xleaks-verify.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

PASS=0; FAIL=0; SKIP=0
pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
fail() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$1" >&2; }
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }

echo "== xleaks acceptance =="

# 1. Portable CLI & error diagnostics
if "$BIN" -help >"$TMP/h.out" 2>&1 && grep -q "Usage: leaks" "$TMP/h.out"; then
  pass "cli: -help"
else
  fail "cli: -help"
fi

if "$BIN" --debug=help >"$TMP/dh.out" 2>&1 && grep -q "histogram" "$TMP/dh.out"; then
  pass "cli: --debug=help"
else
  fail "cli: --debug=help"
fi

"$BIN" >"$TMP/noarg.out" 2>"$TMP/noarg.err"
if [ "$?" -eq 255 ] && grep -q "no process specified" "$TMP/noarg.err"; then
  pass "cli: missing target exit 255"
else
  fail "cli: missing target exit 255"
fi

"$BIN" --outputGraph="$TMP/out.memgraph" "$TMP/nonexistent.memgraph" >"$TMP/og.out" 2>"$TMP/og.err"
if [ "$?" -eq 2 ] && grep -q "unsupported" "$TMP/og.err"; then
  pass "cli: --outputGraph explicitly unsupported in offline mode (exit 2)"
else
  fail "cli: --outputGraph offline rejection"
fi

# 2. Differential verification against /usr/bin/leaks on user-placed fixtures
GRAPHS=()
for name in first.memgraph second.memgraph third.memgraph iphone.memgraph; do
  [ -f "$WORKSPACE/tests/fixtures/memgraph/$name" ] && GRAPHS+=("$WORKSPACE/tests/fixtures/memgraph/$name")
done

if [ "${#GRAPHS[@]}" -eq 0 ]; then
  skip "memgraph differential checks (no *.memgraph in tests/fixtures/memgraph/)"
elif [ ! -x "$ORIG" ]; then
  skip "memgraph differential checks (/usr/bin/leaks unavailable)"
else
  diff_case() {
    local desc="$1"; shift
    "$ORIG" "$@" >"$TMP/o.out" 2>"$TMP/o.err"; local oc=$?
    "$BIN" "$@" >"$TMP/m.out" 2>"$TMP/m.err"; local mc=$?
    sed -E 's/leaks\[[0-9]+\]:/leaks[PID]:/g' "$TMP/o.err" >"$TMP/o.nerr"
    sed -E 's/leaks\[[0-9]+\]:/leaks[PID]:/g' "$TMP/m.err" >"$TMP/m.nerr"
    if [ "$oc" = "$mc" ] && cmp -s "$TMP/o.out" "$TMP/m.out" && cmp -s "$TMP/o.nerr" "$TMP/m.nerr"; then
      pass "$desc"
    else
      fail "$desc (exit $oc vs $mc)"
      diff -u "$TMP/o.out" "$TMP/m.out" | head -n 8 >&2 || true
      diff -u "$TMP/o.nerr" "$TMP/m.nerr" | head -n 8 >&2 || true
    fi
  }

  for g in "${GRAPHS[@]}"; do
    bn=$(basename "$g")
    diff_case "$bn: default" "$g"
    diff_case "$bn: --list" --list "$g"
    diff_case "$bn: --nostacks" --nostacks "$g"
    diff_case "$bn: --groupByType -q" --groupByType -q "$g"
    diff_case "$bn: --autoreleasePools" --autoreleasePools "$g"
    diff_case "$bn: --referenceTree" --referenceTree "$g"
    diff_case "$bn: --dominatorTree" --dominatorTree "$g"
    diff_case "$bn: --debug=histogram" --debug=histogram "$g"
    diff_case "$bn: --traceTree=0x10 (not found)" --traceTree=0x10 "$g"
  done
fi

echo "== xleaks summary: PASS=$PASS FAIL=$FAIL SKIP=$SKIP =="
[ "$FAIL" -eq 0 ]
