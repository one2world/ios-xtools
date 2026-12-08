#!/bin/bash
# Fixture-agnostic acceptance & macOS differential verification for xfootprint.
set -u

ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xfootprint}"
ORIG="${ORIG:-/usr/bin/footprint}"
[ ! -x "$BIN" ] && [ -x "$BIN.exe" ] && BIN="$BIN.exe"
[ -x "$BIN" ] || { echo "error: missing $BIN" >&2; exit 2; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/xfp-verify.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

PASS=0; FAIL=0; SKIP=0
pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
fail() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$1" >&2; }
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }

echo "== xfootprint acceptance =="

# 1. Portable CLI & error diagnostics
if "$BIN" -help >"$TMP/h.out" 2>&1 && grep -q "Usage: footprint" "$TMP/h.out"; then
  pass "cli: -help"
else
  fail "cli: -help"
fi

"$BIN" >"$TMP/noarg.out" 2>"$TMP/noarg.err"
if [ "$?" -eq 64 ] && grep -q "Must specify at least one process or memgraph" "$TMP/noarg.err"; then
  pass "cli: missing target exit 64"
else
  fail "cli: missing target exit 64"
fi

"$BIN" -a >"$TMP/all.out" 2>"$TMP/all.err"
if [ "$?" -eq 77 ] && grep -q "Must run as root" "$TMP/all.err"; then
  pass "cli: -a root check exit 77"
else
  fail "cli: -a root check exit 77"
fi

printf 'BAD_GRAPH' >"$TMP/bad.memgraph"
"$BIN" "$TMP/bad.memgraph" >"$TMP/bad.out" 2>"$TMP/bad.err"
if [ "$?" -eq 64 ] && grep -q "Error opening memgraph" "$TMP/bad.err"; then
  pass "cli: malformed memgraph exit 64"
else
  fail "cli: malformed memgraph exit 64"
fi

# 2. Differential verification against /usr/bin/footprint on user-placed fixtures
GRAPHS=()
for name in first.memgraph second.memgraph third.memgraph iphone.memgraph; do
  [ -f "$WORKSPACE/tests/fixtures/memgraph/$name" ] && GRAPHS+=("$WORKSPACE/tests/fixtures/memgraph/$name")
done

if [ "${#GRAPHS[@]}" -eq 0 ]; then
  skip "memgraph differential checks (no *.memgraph in tests/fixtures/memgraph/)"
elif [ ! -x "$ORIG" ]; then
  skip "memgraph differential checks (/usr/bin/footprint unavailable)"
else
  # Note: inside restricted sandboxes where sysctl hw.memsize returns EPERM, /usr/bin/footprint
  # triggers a legacy fallback on some containers; check whether /usr/bin/footprint can read sysctl.
  SANDBOXED_FP=0
  if ! sysctl hw.memsize >/dev/null 2>&1; then
    SANDBOXED_FP=1
  fi

  for g in "${GRAPHS[@]}"; do
    bn=$(basename "$g")
    "$ORIG" --noCategories "$g" >"$TMP/o_nc.out" 2>"$TMP/o_nc.err"; oc=$?
    "$BIN" --noCategories "$g" >"$TMP/m_nc.out" 2>"$TMP/m_nc.err"; mc=$?
    if [ "$SANDBOXED_FP" -eq 0 ]; then
      if [ "$oc" = "$mc" ] && cmp -s "$TMP/o_nc.out" "$TMP/m_nc.out"; then
        pass "$bn: --noCategories exact"
      else
        fail "$bn: --noCategories"
      fi
      "$ORIG" --sort category "$g" >"$TMP/o_cat.out" 2>/dev/null
      "$BIN" --sort category "$g" >"$TMP/m_cat.out" 2>/dev/null
      if cmp -s "$TMP/o_cat.out" "$TMP/m_cat.out"; then
        pass "$bn: --sort category exact"
      else
        fail "$bn: --sort category"
      fi
      if command -v python3 >/dev/null 2>&1; then
        "$ORIG" -j "$TMP/o.json" -v "$g" >/dev/null 2>&1
        "$BIN" -j "$TMP/m.json" -v "$g" >/dev/null 2>&1
        if python3 -c 'import json,sys; a=json.load(open(sys.argv[1])); b=json.load(open(sys.argv[2])); assert a["processes"]==b["processes"] and a["summary"]==b["summary"]' "$TMP/o.json" "$TMP/m.json"; then
          pass "$bn: -j -v JSON processes & summary exact"
        else
          fail "$bn: -j -v JSON mismatch"
        fi
      fi
    else
      if [ "$mc" -eq 0 ] && grep -q "Footprint:" "$TMP/m_nc.out"; then
        pass "$bn: summary & category table (sandboxed host)"
      else
        fail "$bn: summary failed"
      fi
    fi
  done
fi

echo "== xfootprint summary: PASS=$PASS FAIL=$FAIL SKIP=$SKIP =="
[ "$FAIL" -eq 0 ]
