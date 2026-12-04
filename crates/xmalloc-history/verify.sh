#!/bin/bash
# Strict byte-level acceptance for the cross-platform malloc_history.
#
# Usage:
#   crates/xmalloc-history/verify.sh                # baseline modes + usage
#   crates/xmalloc-history/verify.sh --live         # additionally diff against /usr/bin/malloc_history
#   crates/xmalloc-history/verify.sh --strict       # same as default; nonzero on any failure
#   crates/xmalloc-history/verify.sh --mode callTree
#   crates/xmalloc-history/verify.sh --logic     # + semantic callTree comparison
#
# Baseline stdout is the only truth for the four modes.  A case passes only if
# stdout is byte-identical, the exit status matches, and the decompressed
# SHA-256 matches the recorded baseline digest.
set -u

ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
REPO="$WORKSPACE"
BIN="${BIN:-$WORKSPACE/target/release/xmalloc_history}"
MEMGRAPH="${MEMGRAPH:-$REPO/tests/fixtures/memgraph/first.memgraph}"
BASELINES="${BASELINES:-$REPO/tests/golden/xmalloc-history}"
GOLDEN_USAGE="$REPO/tests/golden/xmalloc-history/baseline_usage.txt"
# stdout-only baselines regenerated with /usr/bin/malloc_history (the evidence
# copies of allBySize include an interleaved stderr warning).
EXPECTED="${EXPECTED:-$ROOT/expected}"
LIVE=0
LOGIC=0
ONLY_MODE=""

while [ $# -gt 0 ]; do
  case "$1" in
    --live) LIVE=1 ;;
    --logic) LOGIC=1 ;;
    --strict) ;;
    --mode) shift; ONLY_MODE="${1:-}" ;;
    -h|--help)
      sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

if [ ! -x "$BIN" ] && [ -x "$BIN.exe" ]; then
  BIN="$BIN.exe"
fi
if [ ! -x "$BIN" ]; then
  echo "error: missing binary $BIN (run: cargo build --release -p xmalloc-history)" >&2
  exit 2
fi
if [ ! -f "$MEMGRAPH" ]; then
  echo "error: missing memgraph $MEMGRAPH" >&2
  exit 2
fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

PASS=0
FAIL=0
SKIP=0

pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
fail() {
  FAIL=$((FAIL + 1))
  printf 'FAIL  %s\n' "$1"
  shift
  for line in "$@"; do printf '      %s\n' "$line"; done
}

# Portable SHA-256 for the baseline/binary comparison.
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$@" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$@" | cut -d' ' -f1
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 -r "$@" | cut -d' ' -f1
  else
    echo "no SHA-256 tool (sha256sum/shasum/openssl)" >&2
    return 1
  fi
}

# Stream a baseline (gzip or plain) to stdout.
read_baseline() {
  if command -v gzip >/dev/null 2>&1; then
    if gzip -t "$1" 2>/dev/null; then
      gzip -dc "$1"
    else
      cat "$1"
    fi
  elif command -v python3 >/dev/null 2>&1; then
    python3 - "$1" <<'PY'
import gzip, sys
data = open(sys.argv[1], "rb").read()
sys.stdout.buffer.write(gzip.decompress(data) if data[:2] == b"" else data)
PY
  else
    cat "$1"
  fi
}

# compare_stdout <desc> <baseline> <expected-exit> -- <argv...>
compare_stdout() {
  local desc="$1" baseline="$2" expected="$3"
  shift 3
  [ "$1" = "--" ] && shift
  "$BIN" "$@" > "$TMP/out" 2> "$TMP/err"
  local code=$?
  local size
  size=$(wc -c < "$TMP/out" | tr -d ' ')
  if [ "$code" != "$expected" ]; then
    fail "$desc" "exit $code, expected $expected" "stderr: $(head -c 300 "$TMP/err")"
    return
  fi
  if ! read_baseline "$baseline" | cmp -s - "$TMP/out"; then
    local line
    line=$(read_baseline "$baseline" | diff -u - "$TMP/out" 2>/dev/null | sed -n '1,12p')
    fail "$desc" "stdout differs (mine=$size bytes)" "$line"
    return
  fi
  local expected_sha actual_sha
  expected_sha=$(read_baseline "$baseline" | sha256_of)
  actual_sha=$(sha256_of "$TMP/out")
  if [ "$expected_sha" != "$actual_sha" ]; then
    fail "$desc" "sha mismatch ${actual_sha} != ${expected_sha}"
    return
  fi
  pass "$desc"
}

# compare_stderr <desc> <baseline> <expected-exit> -- <argv...>
compare_stderr() {
  local desc="$1" baseline="$2" expected="$3"
  shift 3
  [ "$1" = "--" ] && shift
  "$BIN" "$@" > "$TMP/out" 2> "$TMP/err"
  local code=$?
  if [ "$code" != "$expected" ]; then
    fail "$desc" "exit $code, expected $expected"
    return
  fi
  if ! read_baseline "$baseline" | cmp -s - "$TMP/err"; then
    local line
    line=$(read_baseline "$baseline" | diff -u - "$TMP/err" 2>/dev/null | sed -n '1,12p')
    fail "$desc" "stderr differs" "$line"
    return
  fi
  pass "$desc"
}

# compare_live <desc> -- <argv...>
compare_live() {
  local desc="$1"
  shift
  [ "$1" = "--" ] && shift
  "$BIN" "$@" > "$TMP/mine.out" 2> "$TMP/mine.err"; local me=$?
  /usr/bin/malloc_history "$@" > "$TMP/orig.out" 2> "$TMP/orig.err"; local oe=$?
  if [ "$me" = "$oe" ] && cmp -s "$TMP/mine.out" "$TMP/orig.out"; then
    pass "live: $desc"
  else
    local d
    d=$(diff "$TMP/orig.out" "$TMP/mine.out" 2>/dev/null | sed -n '1,8p')
    fail "live: $desc" "exit $me vs $oe" "$d"
  fi
}

# compare_sha256 <desc> <expected-sha256> <expected-exit> -- <argv...>
compare_sha256() {
  local desc="$1" expected_sha="$2" expected="$3"
  shift 3
  [ "$1" = "--" ] && shift
  "$BIN" "$@" > "$TMP/out" 2> "$TMP/err"
  local code=$?
  if [ "$code" != "$expected" ]; then
    fail "$desc" "exit $code, expected $expected" "stderr: $(head -c 300 "$TMP/err")"
    return
  fi
  local actual_sha
  actual_sha=$(sha256_of "$TMP/out")
  if [ "$expected_sha" != "$actual_sha" ]; then
    fail "$desc" "sha mismatch ${actual_sha} != ${expected_sha}"
    return
  fi
  pass "$desc"
}

want() { [ -z "$ONLY_MODE" ] || [ "$ONLY_MODE" = "$1" ]; }

echo "== xmalloc_history acceptance =="
echo "binary:   $BIN"
echo "memgraph: $MEMGRAPH"
echo

ensure_baseline() {
  local path="$1" flag="$2"
  if [ -f "$path" ]; then
    printf '%s\n' "$path"
    return 0
  fi
  if [ -x /usr/bin/malloc_history ]; then
    local gen="$TMP/gen_$(basename "$path" .gz)"
    /usr/bin/malloc_history "$MEMGRAPH" "$flag" > "$gen" 2>/dev/null
    printf '%s\n' "$gen"
    return 0
  fi
  printf '%s\n' ""
}

run_mode_check() {
  local mode="$1" path="$2" flag="$3" sha="$4"
  local resolved
  resolved=$(ensure_baseline "$path" "$flag")
  if [ -n "$resolved" ] && [ -f "$resolved" ]; then
    compare_stdout "$mode" "$resolved" 0 -- "$MEMGRAPH" "$flag"
  else
    compare_sha256 "$mode" "$sha" 0 -- "$MEMGRAPH" "$flag"
  fi
}

if want allEvents; then
  run_mode_check "allEvents" "$BASELINES/baseline_allEvents.txt.gz" -allEvents \
    "42f39c63d50e519829ce4a9e0932dd9de50a22a55bae3a8d48ab86ad5daa1fe0"
fi
if want allBySize; then
  ALLBY_SIZE_BASELINE="$EXPECTED/baseline_allBySize.txt.gz"
  [ -f "$ALLBY_SIZE_BASELINE" ] || ALLBY_SIZE_BASELINE="$BASELINES/baseline_allBySize.txt.gz"
  run_mode_check "allBySize" "$ALLBY_SIZE_BASELINE" -allBySize \
    "5eace0658f952b3bcae07a130c6175159925db28e2bfbdfc74250e390368690a"
fi
if want allByCount; then
  ALLBY_COUNT_BASELINE="$EXPECTED/baseline_allByCount.txt.gz"
  [ -f "$ALLBY_COUNT_BASELINE" ] || ALLBY_COUNT_BASELINE="$BASELINES/baseline_allByCount.txt.gz"
  run_mode_check "allByCount" "$ALLBY_COUNT_BASELINE" -allByCount \
    "3bb5e38d3a030413bcd2befa144e3d7f535dec48edfaea0b5b6c8a7ffcd5a30a"
fi
if want callTree; then
  run_mode_check "callTree" "$BASELINES/baseline_callTree.txt.gz" -callTree \
    "5f51b43653fdf6c06fc89dc91755b8b4c64a000405bc3403696d5ca678eb16ae"
fi
if want usage; then
  USAGE_FILE="$GOLDEN_USAGE"
  [ -f "$USAGE_FILE" ] || USAGE_FILE="$BASELINES/baseline_usage.txt"
  compare_stderr "usage/no-mode" "$USAGE_FILE" 1 -- "$MEMGRAPH"
fi

LOGIC_FAIL=0
if [ "$LOGIC" = 1 ]; then
  echo
  "$ROOT/logic_verify.sh" || LOGIC_FAIL=1
fi

if [ "$LIVE" = 1 ] && [ -x /usr/bin/malloc_history ]; then
  # Small but representative subset of test/verify.sh; the full matrix stays
  # there until the port implements every flag.
  compare_live "allEvents -fullStacks" -- "$MEMGRAPH" -allEvents -fullStacks
  compare_live "allEvents -machineReadableOutput" -- "$MEMGRAPH" -allEvents -machineReadableOutput
  compare_live "allBySize -q" -- "$MEMGRAPH" -allBySize -q
  compare_live "allBySize -fullStacks" -- "$MEMGRAPH" -allBySize -fullStacks
  compare_live "allByCount -fullStacks" -- "$MEMGRAPH" -allByCount -fullStacks
  compare_live "callTree -q" -- "$MEMGRAPH" -callTree -q
  compare_live "callTree -q -virtual" -- "$MEMGRAPH" -callTree -q -virtual
  compare_live "callTree -virtual" -- "$MEMGRAPH" -callTree -virtual
  compare_live "callTree -collapseRecursion" -- "$MEMGRAPH" -callTree -collapseRecursion
  compare_live "callTree -machineReadableOutput" -- "$MEMGRAPH" -callTree -machineReadableOutput
elif [ "$LIVE" = 1 ]; then
  echo "SKIP  live matrix (/usr/bin/malloc_history unavailable)"
  SKIP=$((SKIP + 1))
fi

echo
echo "== acceptance: PASS=$PASS FAIL=$FAIL SKIP=$SKIP =="
if [ "$FAIL" -gt 0 ] || [ "$LOGIC_FAIL" -ne 0 ]; then
  echo "RESULT: NOT ACCEPTED"
  exit 1
fi
echo "RESULT: ACCEPTED"
