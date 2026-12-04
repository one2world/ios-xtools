#!/bin/bash
# Byte-exact xheap acceptance on the checked-in fixtures.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xheap}"
ORIG="${ORIG:-/usr/bin/heap}"
GRAPH="${GRAPH:-$WORKSPACE/tests/fixtures/memgraph/first.memgraph}"
GRAPH3="${GRAPH3:-$WORKSPACE/tests/fixtures/memgraph/third.memgraph}"
GRAPH2="${GRAPH2:-$WORKSPACE/tests/fixtures/memgraph/second.memgraph}"
IPHONE_GRAPH="${IPHONE_GRAPH:-$WORKSPACE/work/ChentangGuard-492.memgraph}"
GOLD="$ROOT/../../tests/golden/xheap"
[ -x "$BIN" ] || { echo "missing $BIN (cargo build --release)" >&2; exit 2; }

TMP=$(mktemp -d /tmp/xheap-verify.XXXXXX)
trap 'chmod -R u+rwX "$TMP" 2>/dev/null || true; rm -rf "$TMP"' EXIT

fail=0
check() {
  local name="$1" args="$2" gold="$3"
  "$BIN" "$GRAPH" $args > "$TMP/verify.out" 2>"$TMP/verify.err"
  if cmp -s "$gold" "$TMP/verify.out"; then
    echo "PASS  $name"
  else
    echo "FAIL  $name ($(diff -u "$gold" "$TMP/verify.out" | wc -l) diff lines)" >&2
    fail=1
  fi
}
check default "" "$GOLD/first-default.txt"
check quiet "-q" "$GOLD/first--q.txt"
check size "-s" "$GOLD/first--s.txt"
check human "-H" "$GOLD/first--H.txt"
check zones "-z" "$GOLD/first--z.txt"
check pattern "--addresses=CGContext" "$GOLD/first-addresses-CGContext.txt"

check3() {
  local name="$1" args="$2" gold="$3"
  "$BIN" "$GRAPH3" $args > "$TMP/verify3.out" 2>"$TMP/verify3.err"
  if cmp -s "$gold" "$TMP/verify3.out"; then echo "PASS  third $name"; else echo "FAIL  third $name" >&2; fail=1; fi
}
check3 default "" "$GOLD/third-default.txt"
check3 quiet "-q" "$GOLD/third-q.txt"
check3 size "-s" "$GOLD/third-s.txt"
check3 human "-H" "$GOLD/third-H.txt"
check3 zones "-z" "$GOLD/third-z.txt"
check3 pattern "--addresses=CGContext" "$GOLD/third--addresses=CGContext.txt"
"$BIN" "$GRAPH3" --addresses=all > "$TMP/verify3addr0.out" 2>"$TMP/verify3addr0.err"
if [ "$(shasum -a 256 "$TMP/verify3addr0.out" | awk '{print $1}')" = "d388b572670dff33381589d75624a614f7414c6e3dba2147c20da7690773bfad" ]; then
  echo "PASS  third addresses default"
else
  echo "FAIL  third addresses default" >&2
  fail=1
fi

check2() {
  local name="$1" args="$2" gold="$3"
  "$BIN" "$GRAPH2" $args > "$TMP/verify2.out" 2>"$TMP/verify2.err"
  if cmp -s "$gold" "$TMP/verify2.out"; then echo "PASS  second $name"; else echo "FAIL  second $name" >&2; fail=1; fi
}
check2 default "" "$GOLD/second-default.txt"
check2 quiet "-q" "$GOLD/second-q.txt"
check2 size "-s" "$GOLD/second-s.txt"
check2 human "-H" "$GOLD/second-H.txt"
check2 zones "-z" "$GOLD/second-z.txt"
check2 pattern "--addresses=CGContext" "$GOLD/second--addresses=CGContext.txt"
"$BIN" "$GRAPH2" --addresses=all > "$TMP/verify2addr0.out" 2>"$TMP/verify2addr0.err"
[ "$(shasum -a 256 "$TMP/verify2addr0.out" | awk '{print $1}')" = "9dde1224670b94d5bcd49a1ee26527d275462778fe71d669ba0f6fb63175427f" ] && echo "PASS  second addresses default" || { echo "FAIL second addresses default" >&2; fail=1; }
"$BIN" "$GRAPH2" --addresses=all -s > "$TMP/verify2addr.out" 2>"$TMP/verify2addr.err"
[ "$(shasum -a 256 "$TMP/verify2addr.out" | awk '{print $1}')" = "2ea54b8b6e5b5a4b052f6e2c4602a3d1fc8b7dae42dce6e580aacbbfb2e2a710" ] && echo "PASS  second addresses" || { echo "FAIL second addresses" >&2; fail=1; }

"$BIN" "$GRAPH3" --addresses=all -s > "$TMP/verify3addr.out" 2>"$TMP/verify3addr.err"
if [ "$(shasum -a 256 "$TMP/verify3addr.out" | awk '{print $1}')" = "0094d748bc6b68dcdc8814bba491ae8e029f49741ce2f611add9416cd64d7d26" ]; then
  echo "PASS  third addresses"
else
  echo "FAIL  third addresses" >&2
  fail=1
fi

"$BIN" "$GRAPH" --addresses=all > "$TMP/verify-addr2.out" 2>"$TMP/verify-addr2.err"
if [ "$(shasum -a 256 "$TMP/verify-addr2.out" | awk '{print $1}')" = "c880da09dc713cb6c21c9ff9ad79ba27d9b43526676892099373791d2a790664" ]; then
  echo "PASS  addresses default"
else
  echo "FAIL  addresses default" >&2
  fail=1
fi
"$BIN" "$GRAPH" --addresses=all -s > "$TMP/verify-addr.out" 2>"$TMP/verify-addr.err"
if [ "$(shasum -a 256 "$TMP/verify-addr.out" | awk '{print $1}')" = "b05ea9d2212ea72fe14a824a416c1d59aa5b9d029cb45645e0a6b0ddc3bdc38f" ]; then
  echo "PASS  addresses"
else
  echo "FAIL  addresses" >&2
  fail=1
fi

# --diffFrom: identical graph and cross-pid error path.
same=$("$BIN" --diffFrom="$GRAPH2" "$GRAPH2" 2>"$TMP/diff.err")
if [ "$same" = "No new objects detected between memgraphs." ]; then
  echo "PASS  diffFrom identical"
else
  echo "FAIL  diffFrom identical" >&2
  fail=1
fi
"$BIN" --diffFrom="$GRAPH" "$GRAPH2" >"$TMP/diff.out" 2>"$TMP/diff.err"
rc=$?
if [ "$rc" = 255 ] && [ ! -s "$TMP/diff.out" ] && grep -Eq '^heap\[[0-9]+\]: \[fatal\] Memgraphs are from different process identifiers \[54819\] and \[428\]$' "$TMP/diff.err"; then
  echo "PASS  diffFrom pid mismatch"
else
  echo "FAIL  diffFrom pid mismatch (rc=$rc)" >&2
  fail=1
fi

"$BIN" -help >/dev/null 2>"$TMP/help-own"
"$ORIG" -help >/dev/null 2>"$TMP/help-orig"
cmp -s "$TMP/help-orig" "$TMP/help-own" && echo "PASS  xheap -help exact" || { echo "FAIL xheap -help" >&2; fail=1; }

for g in "$GRAPH" "$GRAPH2" "$GRAPH3"; do
  for mode in "--noContent" "--readonlyContent" "--guessNonObjects" "-z --guessNonObjects" "-z --showSizes --guessNonObjects" "--sumObjectFields" "--showSizes" "-s --showSizes" "-H -s --showSizes" "-z -H" "-z -H -s" "-z -H -q" "-z -H --showSizes" "-z -H -s --showSizes" "--forkCorpse"; do
    "$BIN" $mode "$g" > "$TMP/mode-own" 2>/dev/null || true
    "$ORIG" $mode "$g" > "$TMP/mode-orig" 2>/dev/null || true
    cmp -s "$TMP/mode-orig" "$TMP/mode-own" || { echo "FAIL xheap $mode $g" >&2; fail=1; }
  done
done
[ "$fail" = 0 ] && echo "PASS  xheap --noContent/--readonlyContent/--guessNonObjects/--sumObjectFields/--showSizes/--forkCorpse/-s combos exact"

for extra in "--noContent" "-s --noContent" "--readonlyContent" "--guessNonObjects" "--showSizes" "--showSizes -H" "--showSizes -s" "--forkCorpse" "-q" "-q -s" "-z" "-z -q" "-z -s" "-z -H"; do
  "$BIN" --addresses=all $extra "$GRAPH" > "$TMP/addr-combo-own" 2>/dev/null || true
  "$ORIG" --addresses=all $extra "$GRAPH" > "$TMP/addr-combo-orig" 2>/dev/null || true
  cmp -s "$TMP/addr-combo-orig" "$TMP/addr-combo-own" || { echo "FAIL xheap --addresses=all $extra" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap --addresses=all flag combinations exact"

# Single-hyphen long options (VMUOptionParser setSingleHyphenLongNames:YES).
for args in "-layouts=CFString" "-addresses=CFString" "-showSizes" "-noContent" "-internal" "-forkCorpse" "-sumObjectFields" "-guessNonObjects"; do
  "$ORIG" "$GRAPH2" $args > "$TMP/single-orig" 2>"$TMP/single-orig.e"; orc=$?
  "$BIN" "$GRAPH2" $args > "$TMP/single-own" 2>"$TMP/single-own.e"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/single-orig" "$TMP/single-own" && cmp -s "$TMP/single-orig.e" "$TMP/single-own.e" || { echo "FAIL xheap single-dash $args" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap single-dash long options exact"

# Self-generated same-PID graphs for symlink, copy, and genuine overlapping --diffFrom.
python3 - "$GRAPH" "$GRAPH3" "$TMP/first-pid.memgraph" "$TMP/third-54819.memgraph" <<'PY'
import plistlib, sys

def patch_pid(src, dst, pid):
    with open(src, "rb") as f:
        pl = plistlib.load(f)
    for obj in pl.get("$objects", []):
        if isinstance(obj, dict) and "pid" in obj:
            obj["pid"] = pid
    with open(dst, "wb") as f:
        plistlib.dump(pl, f, fmt=plistlib.FMT_BINARY)

patch_pid(sys.argv[1], sys.argv[3], 54819)
patch_pid(sys.argv[2], sys.argv[4], 54819)
PY

ln -sf "$TMP/first-pid.memgraph" "$TMP/same-link.memgraph"
"$ORIG" "$TMP/first-pid.memgraph" --diffFrom "$TMP/same-link.memgraph" >"$TMP/link-o" 2>"$TMP/link-oe"; orc=$?
"$BIN" "$TMP/first-pid.memgraph" --diffFrom "$TMP/same-link.memgraph" >"$TMP/link-x" 2>"$TMP/link-xe"; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/link-o" "$TMP/link-x" && cmp -s "$TMP/link-oe" "$TMP/link-xe" || { echo "FAIL  xheap symlink same-inode diffFrom" >&2; fail=1; }
echo "PASS  xheap symlink same-inode diffFrom exact"

cp "$GRAPH2" "$TMP/second-copy.memgraph"
for pair in \
  "$GRAPH2 --diffFrom=$TMP/second-copy.memgraph" \
  "$TMP/third-54819.memgraph --diffFrom=$GRAPH2" \
  "$GRAPH2 --diffFrom=$TMP/third-54819.memgraph" \
  "$TMP/third-54819.memgraph --diffFrom=$GRAPH2 -z" \
  "$TMP/third-54819.memgraph --diffFrom=$GRAPH2 --addresses=all" \
  "$TMP/third-54819.memgraph --diffFrom=$GRAPH2 --showSizes --sumObjectFields --guessNonObjects" \
  "$TMP/third-54819.memgraph --diffFrom=$GRAPH2 --layouts=all" \
  "$TMP/first-pid.memgraph --diffFrom=$GRAPH2" \
  "$GRAPH2 --diffFrom=$TMP/first-pid.memgraph"; do
  "$ORIG" $pair >"$TMP/df-o" 2>"$TMP/df-oe"; orc=$?
  "$BIN" $pair >"$TMP/df-x" 2>"$TMP/df-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/df-oe" >"$TMP/df-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/df-xe" >"$TMP/df-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/df-o" "$TMP/df-x" && cmp -s "$TMP/df-oe.n" "$TMP/df-xe.n" || { echo "FAIL  xheap overlapping diffFrom ($pair)" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap overlapping --diffFrom exact"

"$ORIG" "$TMP/ no-such.memgraph" >"$TMP/miss-o" 2>"$TMP/miss-oe"; orc=$?
"$BIN" "$TMP/ no-such.memgraph" >"$TMP/miss-x" 2>"$TMP/miss-xe"; xrc=$?
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/miss-oe" >"$TMP/miss-oe.n"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/miss-xe" >"$TMP/miss-xe.n"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/miss-oe.n" "$TMP/miss-xe.n" && echo "PASS  xheap missing graph error" || { echo "FAIL  xheap missing graph error" >&2; fail=1; }

mkdir -p "$TMP/graph-dir.memgraph"; printf 'not a graph\n' >"$TMP/bad.memgraph"; : >"$TMP/empty.memgraph"
for p in "$TMP/graph-dir.memgraph" "$TMP/bad.memgraph" "$TMP/empty.memgraph"; do
  "$ORIG" "$p" >"$TMP/bad-o" 2>"$TMP/bad-oe"; orc=$?
  "$BIN" "$p" >"$TMP/bad-x" 2>"$TMP/bad-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/bad-oe" >"$TMP/bad-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/bad-xe" >"$TMP/bad-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/bad-oe.n" "$TMP/bad-xe.n" || { echo "FAIL  xheap invalid graph $p" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap invalid graph errors"

for t in 999999 xheap-no-such-process; do
  "$ORIG" "$t" >"$TMP/proc-o" 2>"$TMP/proc-oe"; orc=$?
  "$BIN" "$t" >"$TMP/proc-x" 2>"$TMP/proc-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/proc-oe" >"$TMP/proc-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/proc-xe" >"$TMP/proc-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/proc-oe.n" "$TMP/proc-xe.n" || { echo "FAIL  xheap missing process $t" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap missing process errors"

cp "$GRAPH" "$TMP/perm.memgraph"; chmod 000 "$TMP/perm.memgraph"
"$ORIG" "$TMP/perm.memgraph" >"$TMP/perm-o" 2>"$TMP/perm-oe"; orc=$?
"$BIN" "$TMP/perm.memgraph" >"$TMP/perm-x" 2>"$TMP/perm-xe"; xrc=$?
chmod 644 "$TMP/perm.memgraph"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/perm-oe" >"$TMP/perm-oe.n"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/perm-xe" >"$TMP/perm-xe.n"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/perm-oe.n" "$TMP/perm-xe.n" && echo "PASS  xheap permission error" || { echo "FAIL  xheap permission error" >&2; fail=1; }

for args in "" "-bogus" "-bogus $GRAPH" "$GRAPH -bogus"; do
  "$ORIG" $args >"$TMP/usage-o" 2>"$TMP/usage-oe"; orc=$?
  "$BIN" $args >"$TMP/usage-x" 2>"$TMP/usage-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/usage-o" "$TMP/usage-x" && cmp -s "$TMP/usage-oe" "$TMP/usage-xe" || { echo "FAIL  xheap usage $args" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap missing target/unknown option exact"

for opt in "--addresses=" "--diffFrom="; do
  "$ORIG" "$GRAPH" $opt >"$TMP/empty-o" 2>"$TMP/empty-oe"; orc=$?
  "$BIN" "$GRAPH" $opt >"$TMP/empty-x" 2>"$TMP/empty-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/empty-o" "$TMP/empty-x" && cmp -s "$TMP/empty-oe" "$TMP/empty-xe" || { echo "FAIL  xheap empty option $opt" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap empty option values exact"

mkdir -p "$TMP/diffdir.memgraph"; printf 'not a graph\n' >"$TMP/diffbad.memgraph"
for p in "$TMP/diffbad.memgraph" "$TMP/diffdir.memgraph" "$TMP/diffmissing.memgraph"; do
  "$ORIG" "$GRAPH" --diffFrom="$p" >"$TMP/db-o" 2>"$TMP/db-oe"; orc=$?
  "$BIN" "$GRAPH" --diffFrom="$p" >"$TMP/db-x" 2>"$TMP/db-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/db-oe" >"$TMP/db-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/db-xe" >"$TMP/db-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/db-oe.n" "$TMP/db-xe.n" || { echo "FAIL  xheap diffFrom error $p" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap diffFrom errors exact"

for opt in "--addresses" "--diffFrom"; do
  "$ORIG" "$GRAPH" $opt >"$TMP/space-o" 2>"$TMP/space-oe"; orc=$?
  "$BIN" "$GRAPH" $opt >"$TMP/space-x" 2>"$TMP/space-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/space-o" "$TMP/space-x" && cmp -s "$TMP/space-oe" "$TMP/space-xe" || { echo "FAIL  xheap space option $opt" >&2; fail=1; }
done
"$ORIG" "$GRAPH" --addresses CGContext >"$TMP/space-a-o" 2>"$TMP/space-a-oe"
"$BIN" "$GRAPH" --addresses CGContext >"$TMP/space-a-x" 2>"$TMP/space-a-xe"
cmp -s "$TMP/space-a-o" "$TMP/space-a-x" && cmp -s "$TMP/space-a-oe" "$TMP/space-a-xe" || { echo "FAIL  xheap --addresses space value" >&2; fail=1; }
[ "$fail" = 0 ] && echo "PASS  xheap space option forms exact"

for p in 'CF.*' 'CFString|NSObject' '.*' '[' '^CF' 'Foo\' 'CFString)' 'CFString*' '123' '0abc' '1Foo' 'CFString[64]' 'CFString[64-128]' 'CFString[64-]' 'CFString[-64]' 'CFString[bad]' 'CFString)[64]' 'CFString[16G]' 'CFString[100G]' 'CFString[1G]' 'CFString[16kb]' 'CFString[1k-2M]' 'CFString[32-16]' 'CFString[-]' 'CFString[17]' 'Foo(bar))' 'Foo((bar)' 'Foo)bar(' 'CFString)' '(Foo)' '(CF|NS)String' 'CF(String|Data)' 'CFString$' 'CFString^' '(CF|NS)String[64]' '(CF|NS)String[64-128]'; do
  "$ORIG" "$GRAPH" --addresses="$p" >"$TMP/re-o" 2>"$TMP/re-oe"; orc=$?
  "$BIN" "$GRAPH" --addresses="$p" >"$TMP/re-x" 2>"$TMP/re-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/re-o" "$TMP/re-x" && cmp -s "$TMP/re-oe" "$TMP/re-xe" || { echo "FAIL  xheap address regex $p" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap address regex exact"

for args in "--addresses=CFString[64] -z" "--addresses=CF.* -z" "--addresses=CF.* -z -s" "--addresses=CFString[64] -H"; do
  "$ORIG" "$GRAPH" $args >"$TMP/az-o" 2>"$TMP/az-oe"; orc=$?
  "$BIN" "$GRAPH" $args >"$TMP/az-x" 2>"$TMP/az-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/az-o" "$TMP/az-x" && cmp -s "$TMP/az-oe" "$TMP/az-xe" || { echo "FAIL  xheap addresses combo $args" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap addresses size/zone combos exact"

for args in "-z --addresses=CFString[64]" "--addresses=CFString[64] -s" "-z -H --addresses=CF.*" "--addresses=all -z -s" "--addresses=all -q -s"; do
  "$ORIG" "$GRAPH" $args >"$TMP/combo-o" 2>"$TMP/combo-oe"; orc=$?
  "$BIN" "$GRAPH" $args >"$TMP/combo-x" 2>"$TMP/combo-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/combo-o" "$TMP/combo-x" && cmp -s "$TMP/combo-oe" "$TMP/combo-xe" || { echo "FAIL  xheap combo $args" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap option combos exact"

"$ORIG" "$GRAPH" --diffFrom="$GRAPH2" >"$TMP/diff-o" 2>"$TMP/diff-oe"; orc=$?
"$BIN" "$GRAPH" --diffFrom="$GRAPH2" >"$TMP/diff-x" 2>"$TMP/diff-xe"; xrc=$?
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/diff-oe" >"$TMP/diff-oe.n"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/diff-xe" >"$TMP/diff-xe.n"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/diff-o" "$TMP/diff-x" && cmp -s "$TMP/diff-oe.n" "$TMP/diff-xe.n" && echo "PASS  xheap cross-pid diffFrom exact" || { echo "FAIL  xheap diffFrom" >&2; fail=1; }

# --layouts=all across all fixtures (and iPhone memgraph if available) + pattern/diagnostic checks.
layout_graphs=("$GRAPH" "$GRAPH2" "$GRAPH3")
[ -f "$IPHONE_GRAPH" ] && layout_graphs+=("$IPHONE_GRAPH")
for g in "${layout_graphs[@]}"; do
  "$ORIG" "$g" --layouts=all >"$TMP/lay-all-o" 2>"$TMP/lay-all-oe"; orc=$?
  "$BIN" "$g" --layouts=all >"$TMP/lay-all-x" 2>"$TMP/lay-all-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/lay-all-o" "$TMP/lay-all-x" && cmp -s "$TMP/lay-all-oe" "$TMP/lay-all-xe" || { echo "FAIL  xheap --layouts=all $g" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap --layouts=all exact (${#layout_graphs[@]} graphs)"

for pat in AGXA11Device ATAudioSessionClientImpl AVAudioSessionCallbackDispatcher CFString NSMutableArray 'AGX::TileDispatchVertexProgramKey' CustomBufferAllocator; do
  "$ORIG" "$GRAPH" --layouts="$pat" >"$TMP/lay-o" 2>"$TMP/lay-oe"; orc=$?
  "$BIN" "$GRAPH" --layouts="$pat" >"$TMP/lay-x" 2>"$TMP/lay-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/lay-o" "$TMP/lay-x" && cmp -s "$TMP/lay-oe" "$TMP/lay-xe" || { echo "FAIL  xheap layouts $pat" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap layouts patterns exact"

for p in "" "123" "foo[" "CFString)"; do
  "$ORIG" "$GRAPH" --layouts="$p" >"$TMP/lay-bad-o" 2>"$TMP/lay-bad-oe"; orc=$?
  "$BIN" "$GRAPH" --layouts="$p" >"$TMP/lay-bad-x" 2>"$TMP/lay-bad-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/lay-bad-o" "$TMP/lay-bad-x" && cmp -s "$TMP/lay-bad-oe" "$TMP/lay-bad-xe" || { echo "FAIL  xheap layouts invalid '$p'" >&2; fail=1; }
done
[ "$fail" = 0 ] && echo "PASS  xheap layouts invalid diagnostics exact"

[ "$fail" = 0 ] && echo "== xheap acceptance: PASS ==" || echo "== xheap acceptance: FAIL =="
exit "$fail"
