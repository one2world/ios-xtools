#!/bin/bash
# Cross-platform acceptance gate (runs on Linux, Windows Git Bash, and macOS).
# Verifies golden files, SHA-256 digests, and CLI diagnostics without requiring
# macOS /usr/bin/* system binaries.
set -eu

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
  [ -x "$b" ] || [ -f "$b" ] || { echo "missing release binary: $b (run cargo build --release --workspace)" >&2; exit 2; }
done

G1="$ROOT/tests/fixtures/memgraph/first.memgraph"
G2="$ROOT/tests/fixtures/memgraph/second.memgraph"
G3="$ROOT/tests/fixtures/memgraph/third.memgraph"
GOLD="$ROOT/tests/golden"

TMP=$(mktemp -d "${TMPDIR:-/tmp}/ios-xtools-portable.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

fail=0
check_cmp() {
  local label="$1" expected="$2" actual="$3"
  if cmp -s "$expected" "$actual"; then
    echo "PASS  $label"
  else
    echo "FAIL  $label" >&2
    diff -u "$expected" "$actual" | head -n 12 >&2 || true
    fail=1
  fi
}

# 1. xmalloc_history (first/second/third SHA-256 + usage golden)
BIN="$XMH" bash "$ROOT/crates/xmalloc-history/verify.sh" || fail=1
BIN="$XMH" bash "$ROOT/crates/xmalloc-history/verify_extra_graphs.sh" || fail=1

# 2. xheap golden checks across first / second / third
for pair in \
  "first:$G1:$GOLD/xheap/first-default.txt:" \
  "first -q:$G1:$GOLD/xheap/first--q.txt:-q" \
  "first -s:$G1:$GOLD/xheap/first--s.txt:-s" \
  "first -H:$G1:$GOLD/xheap/first--H.txt:-H" \
  "first -z:$G1:$GOLD/xheap/first--z.txt:-z" \
  "first CGContext:$G1:$GOLD/xheap/first-addresses-CGContext.txt:--addresses=CGContext" \
  "second:$G2:$GOLD/xheap/second-default.txt:" \
  "second -H:$G2:$GOLD/xheap/second-H.txt:-H" \
  "third:$G3:$GOLD/xheap/third-default.txt:" \
  "third -z:$G3:$GOLD/xheap/third-z.txt:-z"
do
  IFS=':' read -r label graph gold arg <<< "$pair"
  if [ -n "$arg" ]; then
    "$XHEAP" "$graph" "$arg" >"$TMP/xheap.out" 2>/dev/null
  else
    "$XHEAP" "$graph" >"$TMP/xheap.out" 2>/dev/null
  fi
  check_cmp "xheap $label" "$gold" "$TMP/xheap.out"
done

# 3. xleaks golden checks across first / second / third
for pair in \
  "first default:$G1:$GOLD/xleaks/first-default.txt:" \
  "first --list:$G1:$GOLD/xleaks/first-list.txt:--list --nostacks" \
  "first --nostacks:$G1:$GOLD/xleaks/first-nostacks.txt:--nostacks" \
  "second default:$G2:$GOLD/xleaks/second-default.txt:" \
  "second --list:$G2:$GOLD/xleaks/second-list.txt:--list --nostacks" \
  "third default:$G3:$GOLD/xleaks/third-default.txt:" \
  "third --list:$G3:$GOLD/xleaks/third-list.txt:--list --nostacks"
do
  IFS=':' read -r label graph gold args <<< "$pair"
  set +e
  # shellcheck disable=SC2086
  "$XLEAKS" "$graph" $args >"$TMP/xleaks.out" 2>/dev/null
  set -e
  check_cmp "xleaks $label" "$gold" "$TMP/xleaks.out"
done

# 4. xvmmap golden checks across first / second / third
for pair in \
  "first -summary:$G1:$GOLD/xvmmap/first-summary.txt" \
  "second -summary:$G2:$GOLD/xvmmap/second-summary.txt" \
  "third -summary:$G3:$GOLD/xvmmap/third-summary.txt"
do
  IFS=':' read -r label graph gold <<< "$pair"
  "$XVMMAP" "$graph" -summary >"$TMP/xvmmap.out" 2>/dev/null
  check_cmp "xvmmap $label" "$gold" "$TMP/xvmmap.out"
done

# 5. xfootprint JSON & summary smoke across first / second / third
for g in "$G1" "$G2" "$G3"; do
  bname=$(basename "$g")
  "$XFP" --sort category "$g" >"$TMP/xfp-$bname.txt"
  grep -q "Footprint:" "$TMP/xfp-$bname.txt" || { echo "FAIL  xfootprint $bname summary" >&2; fail=1; }
  "$XFP" -j "$TMP/xfp-$bname.json" -v "$g" >/dev/null
  [ -s "$TMP/xfp-$bname.json" ] || { echo "FAIL  xfootprint $bname json" >&2; fail=1; }
  echo "PASS  xfootprint $bname summary & JSON"
done

# 6. xsymbols & cross-platform --symbols acceptance
BIN_DIR="$ROOT/target/release" bash "$ROOT/crates/xsymbols/verify.sh" || fail=1

# 7. xmsl-collector CLI validation
BIN="$XMSL" bash "$ROOT/crates/xmsl-collector/verify.sh" || fail=1

exit "$fail"
