#!/bin/bash
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xleaks}"
ORIG="${ORIG:-/usr/bin/leaks}"
GRAPH="${GRAPH:-$WORKSPACE/tests/fixtures/memgraph/first.memgraph}"
GRAPH2="$WORKSPACE/tests/fixtures/memgraph/second.memgraph"
GRAPH3="$WORKSPACE/tests/fixtures/memgraph/third.memgraph"

TMP=$(mktemp -d "${TMPDIR:-/tmp}/xleaks-verify.XXXXXX")
cleanup() {
  chmod -R u+rwX "$TMP" 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT

"$BIN" "$GRAPH" --list --nostacks > "$TMP/verify.out" 2>"$TMP/verify.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/first-list.txt" "$TMP/verify.out" || { echo "FAIL xleaks --list"; exit 1; }
"$BIN" "$GRAPH" --nostacks > "$TMP/verify-n.out" 2>"$TMP/verify-n.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/first-nostacks.txt" "$TMP/verify-n.out" || { echo "FAIL xleaks --nostacks"; exit 1; }
echo "PASS  xleaks --list exact"
echo "PASS  xleaks --nostacks exact"

"$BIN" "$GRAPH" > "$TMP/verify-d.out" 2>"$TMP/verify-d.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/first-default.txt" "$TMP/verify-d.out" || { echo "FAIL xleaks default"; exit 1; }
echo "PASS  xleaks default exact"

"$BIN" "$GRAPH3" --list --nostacks > "$TMP/verify3.out" 2>"$TMP/verify3.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/third-list.txt" "$TMP/verify3.out" || { echo "FAIL xleaks third --list"; exit 1; }
"$BIN" "$GRAPH3" --nostacks > "$TMP/verify3n.out" 2>"$TMP/verify3n.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/third-nostacks.txt" "$TMP/verify3n.out" || { echo "FAIL xleaks third --nostacks"; exit 1; }
echo "PASS  xleaks third --list exact"
echo "PASS  xleaks third --nostacks exact"
"$BIN" "$GRAPH3" > "$TMP/verify3d.out" 2>"$TMP/verify3d.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/third-default.txt" "$TMP/verify3d.out" || { echo "FAIL xleaks third default"; exit 1; }
echo "PASS  xleaks third default exact"

"$BIN" "$GRAPH2" --list --nostacks > "$TMP/verify2.out" 2>"$TMP/verify2.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/second-list.txt" "$TMP/verify2.out" || { echo "FAIL xleaks second --list"; exit 1; }
"$BIN" "$GRAPH2" --nostacks > "$TMP/verify2n.out" 2>"$TMP/verify2n.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/second-nostacks.txt" "$TMP/verify2n.out" || { echo "FAIL xleaks second --nostacks"; exit 1; }
"$BIN" "$GRAPH2" > "$TMP/verify2d.out" 2>"$TMP/verify2d.err" || true
cmp -s "$WORKSPACE/tests/golden/xleaks/second-default.txt" "$TMP/verify2d.out" || { echo "FAIL xleaks second default"; exit 1; }
echo "PASS  xleaks second --list exact"
echo "PASS  xleaks second --nostacks exact"
echo "PASS  xleaks second default exact"

"$BIN" -q "$GRAPH" > "$TMP/verify-q.out" 2>/dev/null || true
"$ORIG" -q "$GRAPH" > "$TMP/orig-q.out" 2>/dev/null || true
cmp -s "$TMP/orig-q.out" "$TMP/verify-q.out" || { echo "FAIL xleaks -q"; exit 1; }
echo "PASS  xleaks -q exact"

"$BIN" -q --list --nostacks "$GRAPH" > "$TMP/verify-ql.out" 2>/dev/null || true
"$ORIG" -q --list --nostacks "$GRAPH" > "$TMP/orig-ql.out" 2>/dev/null || true
cmp -s "$TMP/orig-ql.out" "$TMP/verify-ql.out" || { echo "FAIL xleaks -q --list --nostacks"; exit 1; }
echo "PASS  xleaks -q --list --nostacks exact"

"$BIN" "$GRAPH" >/dev/null 2>/dev/null; own_rc=$?
"$ORIG" "$GRAPH" >/dev/null 2>/dev/null; orig_rc=$?
[ "$own_rc" = "$orig_rc" ] || { echo "FAIL xleaks exit status $own_rc vs $orig_rc"; exit 1; }
echo "PASS  xleaks exit status exact"

for mode in "-nosources" "-fullStacks" "--vmalso" "--vmonly" "--novm" "--rawNames" "--processInfo" "-s"; do
  "$BIN" $mode "$GRAPH" > "$TMP/mod-own" 2>/dev/null; own_rc=$?
  "$ORIG" $mode "$GRAPH" > "$TMP/mod-orig" 2>/dev/null; orig_rc=$?
  [ "$own_rc" = "$orig_rc" ] && cmp -s "$TMP/mod-orig" "$TMP/mod-own" || { echo "FAIL xleaks $mode"; exit 1; }
done
echo "PASS  xleaks modifiers exact"

for graph in "$GRAPH" "$GRAPH2" "$GRAPH3"; do
  "$BIN" --groupByType "$graph" > "$TMP/g-own" 2>/dev/null || true
  "$ORIG" --groupByType "$graph" > "$TMP/g-orig" 2>/dev/null || true
  cmp -s "$TMP/g-orig" "$TMP/g-own" || { echo "FAIL xleaks --groupByType $graph"; exit 1; }
  "$BIN" --groupByType --nostacks "$graph" > "$TMP/gn-own" 2>/dev/null || true
  "$ORIG" --groupByType --nostacks "$graph" > "$TMP/gn-orig" 2>/dev/null || true
  cmp -s "$TMP/gn-orig" "$TMP/gn-own" || { echo "FAIL xleaks --groupByType --nostacks $graph"; exit 1; }
done
echo "PASS  xleaks --groupByType exact"

# Synthesize a self-contained same-PID memgraph inside $TMP for --diffFrom testing
python3 - "$GRAPH" "$GRAPH2" "$TMP/first-same-pid.memgraph" <<'PY'
import sys, plistlib, struct
g1, g2, dst = sys.argv[1], sys.argv[2], sys.argv[3]
with open(g2, "rb") as f:
    raw2 = f.read()
off2, len2 = struct.unpack("<QQ", raw2[0x10:0x20])
pid2 = plistlib.loads(raw2[off2:off2+len2])["details"]["processGraphInfo"]["pid"]
with open(g1, "rb") as f:
    pl1 = plistlib.loads(f.read())
pl1["details"]["processGraphInfo"]["pid"] = pid2
with open(dst, "wb") as f:
    plistlib.dump(pl1, f, fmt=plistlib.FMT_BINARY)
PY

for pair in "--diffFrom=$GRAPH2 $TMP/first-same-pid.memgraph" "--diffFrom=$TMP/first-same-pid.memgraph $GRAPH2"; do
  # shellcheck disable=SC2086
  "$BIN" $pair > "$TMP/diff-own" 2>/dev/null; own_rc=$?
  # shellcheck disable=SC2086
  "$ORIG" $pair > "$TMP/diff-orig" 2>/dev/null; orig_rc=$?
  [ "$own_rc" = "$orig_rc" ] && cmp -s "$TMP/diff-orig" "$TMP/diff-own" || { echo "FAIL xleaks --diffFrom same pid ($pair)"; exit 1; }
done
echo "PASS  xleaks --diffFrom same pid exact"

"$BIN" --diffFrom="$GRAPH2" "$GRAPH" >/dev/null 2>"$TMP/diff-own.err"; own=$?
"$ORIG" --diffFrom="$GRAPH2" "$GRAPH" >/dev/null 2>"$TMP/diff-orig.err"; orig=$?
[ "$own" = "$orig" ] || { echo "FAIL xleaks --diffFrom pid exit $own vs $orig"; exit 1; }
grep -q 'Memgraphs are from different process identifiers' "$TMP/diff-own.err" || { echo "FAIL xleaks --diffFrom pid message"; exit 1; }
echo "PASS  xleaks --diffFrom pid mismatch"

"$BIN" -h >/dev/null 2>"$TMP/help-own"
"$ORIG" -h >/dev/null 2>"$TMP/help-orig"
cmp -s "$TMP/help-orig" "$TMP/help-own" || { echo "FAIL xleaks -h"; exit 1; }
echo "PASS  xleaks -h exact"

"$BIN" --debug=help >/dev/null 2>"$TMP/dh-own"
"$ORIG" --debug=help >/dev/null 2>"$TMP/dh-orig"
cmp -s "$TMP/dh-orig" "$TMP/dh-own" || { echo "FAIL xleaks --debug=help"; exit 1; }
echo "PASS  xleaks --debug=help exact"

for mode in "--exclude=main" "-e main"; do
  "$BIN" $mode "$GRAPH" > "$TMP/ex-own" 2>/dev/null || true
  "$ORIG" $mode "$GRAPH" > "$TMP/ex-orig" 2>/dev/null || true
  cmp -s "$TMP/ex-orig" "$TMP/ex-own" || { echo "FAIL xleaks $mode"; exit 1; }
done
echo "PASS  xleaks --exclude exact"

for mode in "--hex" "--noContent" "--readonlyContent" "--fullContent" "--forkCorpse"; do
  "$BIN" "$GRAPH" $mode > "$TMP/c-own" 2>/dev/null || true
  "$ORIG" "$GRAPH" $mode > "$TMP/c-orig" 2>/dev/null || true
  cmp -s "$TMP/c-orig" "$TMP/c-own" || { echo "FAIL xleaks $mode after graph"; exit 1; }
done
echo "PASS  xleaks content/forkCorpse flags exact"

# Autorelease pools (both non-empty iOS pools on first and empty macOS pools on second/third)
for graph in "$GRAPH" "$GRAPH2" "$GRAPH3"; do
  for extra in "" "--groupByType" "-q" "--virtual"; do
    "$ORIG" --autoreleasePools $extra "$graph" >"$TMP/pool-o" 2>"$TMP/pool-oe"; orc=$?
    "$BIN" --autoreleasePools $extra "$graph" >"$TMP/pool-x" 2>"$TMP/pool-xe"; xrc=$?
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/pool-o" "$TMP/pool-x" && cmp -s "$TMP/pool-oe" "$TMP/pool-xe" || { echo "FAIL xleaks --autoreleasePools $extra $graph"; exit 1; }
  done
done
echo "PASS  xleaks --autoreleasePools exact (all fixtures & modifiers)"

# Reference trees and Dominator trees across all 3 repository fixtures
for graph in "$GRAPH" "$GRAPH2" "$GRAPH3"; do
  for extra in "" "--groupByType" "--virtual"; do
    "$ORIG" --referenceTree $extra "$graph" >"$TMP/rt-o" 2>"$TMP/rt-oe"; orc=$?
    "$BIN" --referenceTree $extra "$graph" >"$TMP/rt-x" 2>"$TMP/rt-xe"; xrc=$?
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/rt-o" "$TMP/rt-x" && cmp -s "$TMP/rt-oe" "$TMP/rt-xe" || { echo "FAIL xleaks --referenceTree $extra $graph"; exit 1; }
  done
  for extra in "" "--groupByType" "-q" "--virtual"; do
    "$ORIG" --dominatorTree $extra "$graph" >"$TMP/dt-o" 2>"$TMP/dt-oe"; orc=$?
    "$BIN" --dominatorTree $extra "$graph" >"$TMP/dt-x" 2>"$TMP/dt-xe"; xrc=$?
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/dt-o" "$TMP/dt-x" && cmp -s "$TMP/dt-oe" "$TMP/dt-xe" || { echo "FAIL xleaks --dominatorTree $extra $graph"; exit 1; }
  done
done
"$ORIG" --dominatorTree=NSArray "$GRAPH" >"$TMP/dtf-o" 2>/dev/null; orc=$?
"$BIN" --dominatorTree=NSArray "$GRAPH" >"$TMP/dtf-x" 2>/dev/null; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/dtf-o" "$TMP/dtf-x" || { echo "FAIL xleaks --dominatorTree=NSArray"; exit 1; }
"$ORIG" --dominatorTree=0x7fac0c000 "$GRAPH2" >"$TMP/dta-o" 2>/dev/null; orc=$?
"$BIN" --dominatorTree=0x7fac0c000 "$GRAPH2" >"$TMP/dta-x" 2>/dev/null; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/dta-o" "$TMP/dta-x" || { echo "FAIL xleaks --dominatorTree=0x7fac0c000"; exit 1; }
echo "PASS  xleaks --referenceTree and --dominatorTree exact"

# Debug modes and outputFile
for dbg in "--debug=histogram" "--debug=0x7fac0c000" "--debug=@autoreleasepool content" "--debug=layout"; do
  "$ORIG" "$dbg" "$GRAPH2" >"$TMP/dbg-o" 2>"$TMP/dbg-oe"; orc=$?
  "$BIN" "$dbg" "$GRAPH2" >"$TMP/dbg-x" 2>"$TMP/dbg-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/dbg-o" "$TMP/dbg-x" && cmp -s "$TMP/dbg-oe" "$TMP/dbg-xe" || { echo "FAIL xleaks $dbg"; exit 1; }
done
"$ORIG" --outputFile "$TMP/of-o.txt" "$GRAPH3" >/dev/null 2>/dev/null; orc=$?
"$BIN" --outputFile "$TMP/of-x.txt" "$GRAPH3" >/dev/null 2>/dev/null; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/of-o.txt" "$TMP/of-x.txt" || { echo "FAIL xleaks --outputFile"; exit 1; }
echo "PASS  xleaks --debug and --outputFile exact"

# Trace and traceTree
"$BIN" --trace=0x12359c000 "$GRAPH" > "$TMP/tr-own" 2>/dev/null
"$ORIG" --trace=0x12359c000 "$GRAPH" > "$TMP/tr-orig" 2>/dev/null
cmp -s "$TMP/tr-orig" "$TMP/tr-own" || { echo "FAIL xleaks --trace"; exit 1; }
echo "PASS  xleaks --trace exact"

"$BIN" --traceTree=0x282749cb0 "$GRAPH" > "$TMP/tt-own" 2>/dev/null
"$ORIG" --traceTree=0x282749cb0 "$GRAPH" > "$TMP/tt-orig" 2>/dev/null
cmp -s "$TMP/tt-orig" "$TMP/tt-own" || { echo "FAIL xleaks --traceTree"; exit 1; }
echo "PASS  xleaks --traceTree exact"

for opt in --trace --traceTree; do
  "$ORIG" "$GRAPH2" $opt=0x104e99a80 >"$TMP/nt-o" 2>"$TMP/nt-oe"; orc=$?
  "$BIN" "$GRAPH2" $opt=0x104e99a80 >"$TMP/nt-x" 2>"$TMP/nt-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/nt-o" "$TMP/nt-x" && cmp -s "$TMP/nt-oe" "$TMP/nt-xe" || { echo "FAIL  xleaks nonzero $opt second"; exit 1; }
done
echo "PASS  xleaks nonzero root trace/traceTree exact"

"$BIN" --trace=0x12345678 "$GRAPH" >/dev/null 2>"$TMP/tr-bad"
rc=$?
[ "$rc" = 255 ] || { echo "FAIL xleaks --trace bad address rc=$rc"; exit 1; }
grep -q 'not found in target' "$TMP/tr-bad" || { echo "FAIL xleaks --trace bad message"; exit 1; }
echo "PASS  xleaks --trace invalid address"

# Error diagnostics & edge cases (self-contained in $TMP)
"$ORIG" "$TMP/no-such.memgraph" >"$TMP/miss-o" 2>"$TMP/miss-oe"; orc=$?
"$BIN" "$TMP/no-such.memgraph" >"$TMP/miss-x" 2>"$TMP/miss-xe"; xrc=$?
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/miss-oe" >"$TMP/miss-oe.n"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/miss-xe" >"$TMP/miss-xe.n"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/miss-oe.n" "$TMP/miss-xe.n" || { echo "FAIL  xleaks missing graph error"; exit 1; }
echo "PASS  xleaks missing graph error"

mkdir -p "$TMP/graph-dir.memgraph"
printf 'not a graph\n' >"$TMP/bad.memgraph"
: >"$TMP/empty.memgraph"
for p in "$TMP/graph-dir.memgraph" "$TMP/bad.memgraph" "$TMP/empty.memgraph"; do
  "$ORIG" "$p" >"$TMP/bad-o" 2>"$TMP/bad-oe"; orc=$?
  "$BIN" "$p" >"$TMP/bad-x" 2>"$TMP/bad-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/bad-oe" >"$TMP/bad-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/bad-xe" >"$TMP/bad-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/bad-oe.n" "$TMP/bad-xe.n" || { echo "FAIL  xleaks invalid graph $p"; exit 1; }
done
echo "PASS  xleaks invalid graph errors"

for t in 999999 xleaks-no-such-process; do
  "$ORIG" "$t" >"$TMP/proc-o" 2>"$TMP/proc-oe"; orc=$?
  "$BIN" "$t" >"$TMP/proc-x" 2>"$TMP/proc-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/proc-oe" >"$TMP/proc-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/proc-xe" >"$TMP/proc-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/proc-oe.n" "$TMP/proc-xe.n" || { echo "FAIL  xleaks missing process $t"; exit 1; }
done
echo "PASS  xleaks missing process errors"

cp "$GRAPH3" "$TMP/perm.memgraph"
chmod 000 "$TMP/perm.memgraph"
"$ORIG" "$TMP/perm.memgraph" >"$TMP/perm-o" 2>"$TMP/perm-oe"; orc=$?
"$BIN" "$TMP/perm.memgraph" >"$TMP/perm-x" 2>"$TMP/perm-xe"; xrc=$?
chmod 644 "$TMP/perm.memgraph"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/perm-oe" >"$TMP/perm-oe.n"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/perm-xe" >"$TMP/perm-xe.n"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/perm-oe.n" "$TMP/perm-xe.n" || { echo "FAIL  xleaks permission error"; exit 1; }
echo "PASS  xleaks permission error"

cp "$GRAPH3" "$TMP/sample.memgraph"
SAMPLE="$TMP/sample.memgraph"

for args in "" "-bogus" "-bogus $SAMPLE" "$SAMPLE -bogus"; do
  # shellcheck disable=SC2086
  "$ORIG" $args >"$TMP/usage-o" 2>"$TMP/usage-oe"; orc=$?
  # shellcheck disable=SC2086
  "$BIN" $args >"$TMP/usage-x" 2>"$TMP/usage-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/usage-o" "$TMP/usage-x" && cmp -s "$TMP/usage-oe" "$TMP/usage-xe" || { echo "FAIL  xleaks usage $args"; exit 1; }
done
echo "PASS  xleaks missing target/unknown option exact"

for args in "-e" "--exclude" "$GRAPH -e" "$GRAPH --exclude" "$GRAPH --trace=zzz"; do
  eval "set -- $args"
  "$ORIG" "$@" >"$TMP/opte-o" 2>"$TMP/opte-oe"; orc=$?
  "$BIN" "$@" >"$TMP/opte-x" 2>"$TMP/opte-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/opte-o" "$TMP/opte-x" && cmp -s "$TMP/opte-oe" "$TMP/opte-xe" || { echo "FAIL  xleaks option args $args"; exit 1; }
done
echo "PASS  xleaks option argument errors"

mkdir -p "$TMP/diffdir.memgraph"
printf 'not a graph\n' >"$TMP/diffbad.memgraph"
for p in "$TMP/diffbad.memgraph" "$TMP/diffdir.memgraph" "$TMP/diffmissing.memgraph"; do
  "$ORIG" "$GRAPH" --diffFrom="$p" >"$TMP/db-o" 2>"$TMP/db-oe"; orc=$?
  "$BIN" "$GRAPH" --diffFrom="$p" >"$TMP/db-x" 2>"$TMP/db-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/db-oe" >"$TMP/db-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/db-xe" >"$TMP/db-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/db-oe.n" "$TMP/db-xe.n" || { echo "FAIL  xleaks diffFrom error $p"; exit 1; }
done
echo "PASS  xleaks diffFrom errors exact"

"$ORIG" --trace 0x12359c000 "$GRAPH" >"$TMP/sp-tr-orig" 2>/dev/null
"$BIN" --trace 0x12359c000 "$GRAPH" >"$TMP/sp-tr-own" 2>/dev/null
cmp -s "$TMP/sp-tr-orig" "$TMP/sp-tr-own" || { echo "FAIL  xleaks --trace space"; exit 1; }
"$ORIG" --traceTree 0x282749cb0 "$GRAPH" >"$TMP/sp-tt-orig" 2>/dev/null
"$BIN" --traceTree 0x282749cb0 "$GRAPH" >"$TMP/sp-tt-own" 2>/dev/null
cmp -s "$TMP/sp-tt-orig" "$TMP/sp-tt-own" || { echo "FAIL  xleaks --traceTree space"; exit 1; }
for opt in --trace --traceTree; do
  "$ORIG" "$GRAPH" $opt >"$TMP/sp-o" 2>"$TMP/sp-oe"; orc=$?
  "$BIN" "$GRAPH" $opt >"$TMP/sp-x" 2>"$TMP/sp-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/sp-oe" "$TMP/sp-xe" || { echo "FAIL  xleaks $opt missing arg"; exit 1; }
done
echo "PASS  xleaks trace space forms"

for args in "--diffFrom $GRAPH" "--diffFrom=$GRAPH"; do
  # shellcheck disable=SC2086
  "$ORIG" "$GRAPH" $args >"$TMP/same-o" 2>"$TMP/same-oe"; orc=$?
  # shellcheck disable=SC2086
  "$BIN" "$GRAPH" $args >"$TMP/same-x" 2>"$TMP/same-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/same-oe" >"$TMP/same-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/same-xe" >"$TMP/same-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/same-o" "$TMP/same-x" && cmp -s "$TMP/same-oe.n" "$TMP/same-xe.n" || { echo "FAIL  xleaks same-file diffFrom $args"; exit 1; }
done
"$ORIG" "$GRAPH" --diffFrom >"$TMP/df-o" 2>"$TMP/df-oe"; orc=$?
"$BIN" "$GRAPH" --diffFrom >"$TMP/df-x" 2>"$TMP/df-xe"; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/df-oe" "$TMP/df-xe" || { echo "FAIL  xleaks --diffFrom missing arg"; exit 1; }
echo "PASS  xleaks diffFrom same-file/space forms"

ABS_BIN=$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")
( cd "$TMP" && "$ORIG" "$SAMPLE" --diffFrom ./sample.memgraph >"$TMP/rel-o" 2>"$TMP/rel-oe"; echo $? >"$TMP/rel-orc" )
( cd "$TMP" && "$ABS_BIN" "$SAMPLE" --diffFrom ./sample.memgraph >"$TMP/rel-x" 2>"$TMP/rel-xe"; echo $? >"$TMP/rel-xrc" )
[ "$(cat "$TMP/rel-orc")" = "$(cat "$TMP/rel-xrc")" ] && cmp -s "$TMP/rel-o" "$TMP/rel-x" && cmp -s "$TMP/rel-oe" "$TMP/rel-xe" || { echo "FAIL  xleaks relative same-inode diffFrom"; exit 1; }
echo "PASS  xleaks relative same-inode diffFrom exact"

ln -sf "$SAMPLE" "$TMP/same-link.memgraph"
"$ORIG" "$SAMPLE" --diffFrom "$TMP/same-link.memgraph" >"$TMP/link-o" 2>"$TMP/link-oe"; orc=$?
"$BIN" "$SAMPLE" --diffFrom "$TMP/same-link.memgraph" >"$TMP/link-x" 2>"$TMP/link-xe"; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/link-o" "$TMP/link-x" && cmp -s "$TMP/link-oe" "$TMP/link-xe" || { echo "FAIL  xleaks symlink same-inode diffFrom"; exit 1; }
echo "PASS  xleaks symlink same-inode diffFrom exact"

"$ORIG" "$GRAPH" --diffFrom= >"$TMP/empty-o" 2>"$TMP/empty-oe"; orc=$?
"$BIN" "$GRAPH" --diffFrom= >"$TMP/empty-x" 2>"$TMP/empty-xe"; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/empty-o" "$TMP/empty-x" && cmp -s "$TMP/empty-oe" "$TMP/empty-xe" || { echo "FAIL  xleaks empty diffFrom"; exit 1; }
echo "PASS  xleaks empty diffFrom exact"

for form in "--traceTree=0" "--traceTree=2" "--traceTree 10" "--traceTree=0X10" "--traceTree=0x10" "--traceTree=0X" "--traceTree=NSMutableArray"; do
  # shellcheck disable=SC2086
  "$ORIG" "$SAMPLE" $form >"$TMP/tnum-o" 2>"$TMP/tnum-oe"; orc=$?
  # shellcheck disable=SC2086
  "$BIN" "$SAMPLE" $form >"$TMP/tnum-x" 2>"$TMP/tnum-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/tnum-oe" >"$TMP/tnum-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/tnum-xe" >"$TMP/tnum-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/tnum-o" "$TMP/tnum-x" && cmp -s "$TMP/tnum-oe.n" "$TMP/tnum-xe.n" || { echo "FAIL  xleaks numeric/pattern traceTree $form"; exit 1; }
done
echo "PASS  xleaks numeric/pattern traceTree forms exact"

for v in 0x 0x123g 0xzz 12x 123g zz 0x0x; do
  for opt in --trace --traceTree; do
    "$ORIG" "$SAMPLE" $opt=$v >"$TMP/prefix-o" 2>"$TMP/prefix-oe"; orc=$?
    "$BIN" "$SAMPLE" $opt=$v >"$TMP/prefix-x" 2>"$TMP/prefix-xe"; xrc=$?
    sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/prefix-oe" >"$TMP/prefix-oe.n"
    sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/prefix-xe" >"$TMP/prefix-xe.n"
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/prefix-o" "$TMP/prefix-x" && cmp -s "$TMP/prefix-oe.n" "$TMP/prefix-xe.n" || { echo "FAIL  xleaks hex prefix $opt=$v"; exit 1; }
  done
done
echo "PASS  xleaks trace hex prefixes"

for a in 0x1f6246740 0x1f6248368 0x1f6248200 0x10c114001; do
  for opt in --trace --traceTree; do
    "$ORIG" "$GRAPH" $opt=$a >"$TMP/node-o" 2>"$TMP/node-oe"; orc=$?
    "$BIN" "$GRAPH" $opt=$a >"$TMP/node-x" 2>"$TMP/node-xe"; xrc=$?
    sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/node-oe" >"$TMP/node-oe.n"
    sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/node-xe" >"$TMP/node-xe.n"
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/node-o" "$TMP/node-x" && cmp -s "$TMP/node-oe.n" "$TMP/node-xe.n" || { echo "FAIL  xleaks exact node trace $opt=$a"; exit 1; }
  done
done
echo "PASS  xleaks exact node/VM trace"

"$ORIG" "$SAMPLE" --fullStackHistory >"$TMP/fsh-o" 2>"$TMP/fsh-oe"; orc=$?
"$BIN" "$SAMPLE" --fullStackHistory >"$TMP/fsh-x" 2>"$TMP/fsh-xe"; xrc=$?
[ "$orc" = "$xrc" ] && cmp -s "$TMP/fsh-o" "$TMP/fsh-x" && cmp -s "$TMP/fsh-oe" "$TMP/fsh-xe" || { echo "FAIL  xleaks fullStackHistory error"; exit 1; }
echo "PASS  xleaks fullStackHistory error exact"

for f in "--outputGraph" "--outputGraph="; do
  "$ORIG" "$SAMPLE" $f >"$TMP/og-o" 2>"$TMP/og-oe"; orc=$?
  "$BIN" "$SAMPLE" $f >"$TMP/og-x" 2>"$TMP/og-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/og-o" "$TMP/og-x" && cmp -s "$TMP/og-oe" "$TMP/og-xe" || { echo "FAIL  xleaks outputGraph usage $f"; exit 1; }
done
echo "PASS  xleaks outputGraph usage errors exact"

"$BIN" "$SAMPLE" --outputGraph="$TMP/unsupported.memgraph" >"$TMP/og2-o" 2>"$TMP/og2-e"; xrc=$?
[ "$xrc" = 2 ] && grep -q '^\[unsupported\]:' "$TMP/og2-e" || { echo "FAIL  xleaks outputGraph unsupported"; exit 1; }
[ ! -e "$TMP/unsupported.memgraph" ] || { echo "FAIL  xleaks outputGraph wrote a file"; exit 1; }
echo "PASS  xleaks outputGraph explicitly unsupported"

for g in first second third; do
  "$ORIG" "$WORKSPACE/tests/fixtures/memgraph/$g.memgraph" --conservative >"$TMP/cons-o" 2>"$TMP/cons-oe"; orc=$?
  "$BIN" "$WORKSPACE/tests/fixtures/memgraph/$g.memgraph" --conservative >"$TMP/cons-x" 2>"$TMP/cons-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/cons-o" "$TMP/cons-x" && cmp -s "$TMP/cons-oe" "$TMP/cons-xe" || { echo "FAIL  xleaks conservative $g"; exit 1; }
done
echo "PASS  xleaks conservative exact"
