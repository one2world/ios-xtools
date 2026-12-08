#!/bin/bash
# Cross-platform acceptance gate (Linux, Windows Git Bash, and macOS).
# Always validates CLI diagnostics, malformed-input handling, Breakpad/XSYM symbol
# store packaging, and collector CLI rules. When user-supplied .memgraph fixtures
# are placed in tests/fixtures/memgraph/, also runs full offline analysis & stripped-
# symbol recovery across all tools.
#
# Usage:
#   bash scripts/verify-portable.sh
#   bash scripts/verify-portable.sh --require-fixtures
set -u

REQUIRE_FIXTURES=0
if [ "${1:-}" = "--require-fixtures" ]; then
  REQUIRE_FIXTURES=1
fi

ROOT=$(cd "$(dirname "$0")/.." && pwd)
EXT=""
if [ -f "$ROOT/target/release/xmalloc_history.exe" ]; then
  EXT=".exe"
fi

XMH="$ROOT/target/release/xmalloc_history$EXT"
XHEAP="$ROOT/target/release/xheap$EXT"
XLEAKS="$ROOT/target/release/xleaks$EXT"
XVMMAP="$ROOT/target/release/xvmmap$EXT"
XFP="$ROOT/target/release/xfootprint$EXT"
XSYM="$ROOT/target/release/xsymbols$EXT"
XMSL="$ROOT/target/release/xmsl-collector$EXT"

for b in "$XMH" "$XHEAP" "$XLEAKS" "$XVMMAP" "$XFP" "$XSYM" "$XMSL"; do
  [ -x "$b" ] || [ -f "$b" ] || {
    echo "missing release binary: $b (run: cargo build --release --workspace)" >&2
    exit 2
  }
done

TMP=$(mktemp -d "${TMPDIR:-/tmp}/ios-xtools-portable.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

PASS=0
FAIL=0
SKIP=0
pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
fail() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$1" >&2; }
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }

echo "== ios-xtools portable acceptance =="

# 1. CLI usage & malformed-input rejection across all 5 analysis tools (no memgraph required)
printf 'NOT_A_MEMGRAPH_PAYLOAD' >"$TMP/bad.memgraph"

"$XMH" >"$TMP/xmh.err" 2>&1
if [ "$?" -eq 255 ] && grep -q "no process id or name specified" "$TMP/xmh.err"; then
  pass "xmalloc_history: missing target exit 255"
else
  fail "xmalloc_history: missing target diagnostic"
fi

"$XMH" "$TMP/bad.memgraph" -callTree >"$TMP/xmh_bad.out" 2>"$TMP/xmh_bad.err"
if [ "$?" -eq 255 ] && grep -q "unable to read input graph" "$TMP/xmh_bad.err"; then
  pass "xmalloc_history: rejects malformed memgraph"
else
  fail "xmalloc_history: malformed memgraph diagnostic"
fi

if "$XHEAP" -help >"$TMP/xheap_h.out" 2>&1 && grep -q "Usage: heap" "$TMP/xheap_h.out"; then
  pass "xheap: -help"
else
  fail "xheap: -help"
fi

if "$XLEAKS" -help >"$TMP/xleaks_h.out" 2>&1 && grep -q "Usage: leaks" "$TMP/xleaks_h.out"; then
  pass "xleaks: -help"
else
  fail "xleaks: -help"
fi

if "$XVMMAP" -help >"$TMP/xvmmap_h.out" 2>&1 && grep -q "Usage: vmmap" "$TMP/xvmmap_h.out"; then
  pass "xvmmap: -help"
else
  fail "xvmmap: -help"
fi

if "$XFP" -help >"$TMP/xfp_h.out" 2>&1 && grep -q "Usage: footprint" "$TMP/xfp_h.out"; then
  pass "xfootprint: -help"
else
  fail "xfootprint: -help"
fi

# 2. xsymbols CLI, Breakpad .sym store, dSYM DWARF, and optional stripped-memgraph recovery
if BIN_DIR="$ROOT/target/release" bash "$ROOT/crates/xsymbols/verify.sh"; then
  pass "xsymbols: acceptance suite"
else
  fail "xsymbols: acceptance suite"
fi

# 3. xmsl-collector CLI validation
if BIN="$XMSL" bash "$ROOT/crates/xmsl-collector/verify.sh"; then
  pass "xmsl-collector: CLI validation"
else
  fail "xmsl-collector: CLI validation"
fi

# 4. User-placed .memgraph portable smoke tests (tests/fixtures/memgraph/*.memgraph)
FIXTURE_DIR="$ROOT/tests/fixtures/memgraph"
FOUND_GRAPHS=()
for name in first.memgraph second.memgraph third.memgraph iphone.memgraph; do
  if [ -f "$FIXTURE_DIR/$name" ]; then
    FOUND_GRAPHS+=("$FIXTURE_DIR/$name")
  fi
done

if [ "${#FOUND_GRAPHS[@]}" -eq 0 ]; then
  if [ "$REQUIRE_FIXTURES" -eq 1 ]; then
    fail "memgraph fixtures missing in tests/fixtures/memgraph/ (--require-fixtures)"
  else
    skip "user memgraph analysis checks (place first.memgraph / second.memgraph / third.memgraph in tests/fixtures/memgraph/)"
  fi
else
  for g in "${FOUND_GRAPHS[@]}"; do
    bname=$(basename "$g")
    # xheap
    if "$XHEAP" -s -H "$g" >"$TMP/heap-$bname.txt" 2>/dev/null && grep -q "COUNT" "$TMP/heap-$bname.txt"; then
      pass "xheap ($bname): summary & humanReadable"
    else
      fail "xheap ($bname): summary & humanReadable"
    fi
    # xleaks
    "$XLEAKS" --nostacks "$g" >"$TMP/leaks-$bname.txt" 2>/dev/null
    lrc=$?
    if { [ "$lrc" -eq 0 ] || [ "$lrc" -eq 1 ]; } && grep -q "leaks for" "$TMP/leaks-$bname.txt"; then
      pass "xleaks ($bname): leak scan & reference graph"
    else
      fail "xleaks ($bname): leak scan (rc=$lrc)"
    fi
    # xvmmap
    if "$XVMMAP" -summary "$g" >"$TMP/vmmap-$bname.txt" 2>/dev/null && grep -q "REGION TYPE" "$TMP/vmmap-$bname.txt"; then
      pass "xvmmap ($bname): region summary"
    else
      fail "xvmmap ($bname): region summary"
    fi
    # xfootprint
    if "$XFP" --sort category -j "$TMP/fp-$bname.json" "$g" >"$TMP/fp-$bname.txt" 2>/dev/null \
      && grep -q "Footprint:" "$TMP/fp-$bname.txt" && [ -s "$TMP/fp-$bname.json" ]; then
      pass "xfootprint ($bname): category table & JSON export"
    else
      fail "xfootprint ($bname): category table & JSON export"
    fi
    # xmalloc_history (when graph carries stackLogReader)
    "$XMH" "$g" -callTree -q >"$TMP/mh-$bname.txt" 2>"$TMP/mh-$bname.err"
    mrc=$?
    if [ "$mrc" -eq 0 ] && grep -q "Call graph:" "$TMP/mh-$bname.txt"; then
      pass "xmalloc_history ($bname): -callTree"
    elif [ "$mrc" -eq 249 ]; then
      skip "xmalloc_history ($bname): graph captured without MallocStackLogging"
    else
      fail "xmalloc_history ($bname): -callTree (rc=$mrc)"
    fi
  done
fi

echo
echo "== portable summary: PASS=$PASS FAIL=$FAIL SKIP=$SKIP =="
[ "$FAIL" -eq 0 ]
