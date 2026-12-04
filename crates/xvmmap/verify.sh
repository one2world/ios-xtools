#!/bin/bash
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xvmmap}"
GRAPH="${GRAPH:-$WORKSPACE/tests/fixtures/memgraph/first.memgraph}"
GOLD="$WORKSPACE/tests/golden/xvmmap/first-summary.txt"
GOLD3="$WORKSPACE/tests/golden/xvmmap/third-summary.txt"
GOLD2="$WORKSPACE/tests/golden/xvmmap/second-summary.txt"
TMP=$(mktemp -d /tmp/xvmmap-verify.XXXXXX)
trap 'rm -rf "$TMP"' EXIT

"$BIN" "$GRAPH" -summary > "$TMP/verify.out" 2>"$TMP/verify.err" || exit 2
cmp -s "$GOLD" "$TMP/verify.out" || { echo "FAIL xvmmap -summary"; exit 1; }
echo "PASS  xvmmap -summary exact"
"$BIN" "$WORKSPACE/tests/fixtures/memgraph/third.memgraph" -summary > "$TMP/verify3.out" 2>"$TMP/verify3.err" || exit 2
cmp -s "$GOLD3" "$TMP/verify3.out" || { echo "FAIL xvmmap -summary third"; exit 1; }
echo "PASS  xvmmap -summary third exact"
"$BIN" "$WORKSPACE/tests/fixtures/memgraph/second.memgraph" -summary > "$TMP/verify2.out" 2>"$TMP/verify2.err" || exit 2
cmp -s "$GOLD2" "$TMP/verify2.out" || { echo "FAIL xvmmap -summary second"; exit 1; }
echo "PASS  xvmmap -summary second exact"

"$BIN" -help >/dev/null 2>"$TMP/help-own"
/usr/bin/vmmap -help >/dev/null 2>"$TMP/help-orig"
cmp -s "$TMP/help-orig" "$TMP/help-own" || { echo "FAIL xvmmap -help"; exit 1; }
echo "PASS  xvmmap -help exact"

for g in "$WORKSPACE/tests/fixtures/memgraph/first.memgraph" "$WORKSPACE/tests/fixtures/memgraph/second.memgraph" "$WORKSPACE/tests/fixtures/memgraph/third.memgraph"; do
  for mode in "-summary -noCoalesce" "-summary -allSplitLibs"; do
    /usr/bin/vmmap $mode "$g" > "$TMP/mode-orig" 2>/dev/null
    "$BIN" $mode "$g" > "$TMP/mode-own" 2>/dev/null
    cmp -s "$TMP/mode-orig" "$TMP/mode-own" || { echo "FAIL xvmmap $mode $g"; exit 1; }
  done
done
echo "PASS  xvmmap -noCoalesce/-allSplitLibs exact"

for g in "$WORKSPACE/tests/fixtures/memgraph/first.memgraph" "$WORKSPACE/tests/fixtures/memgraph/second.memgraph" "$WORKSPACE/tests/fixtures/memgraph/third.memgraph"; do
  for mode in "-summary -pages" "-summary -pages -noCoalesce" "-summary -pages -allSplitLibs" "-summary -v" "-summary -pages -v" "-summary -v -noCoalesce" "-summary -pages -v -noCoalesce" "-summary -v -allSplitLibs"; do
    /usr/bin/vmmap $mode "$g" > "$TMP/pages-orig" 2>/dev/null
    "$BIN" $mode "$g" > "$TMP/pages-own" 2>/dev/null
    cmp -s "$TMP/pages-orig" "$TMP/pages-own" || { echo "FAIL xvmmap $mode $g"; exit 1; }
  done
done
echo "PASS  xvmmap -summary -pages exact"

for g in "$WORKSPACE/tests/fixtures/memgraph/first.memgraph" "$WORKSPACE/tests/fixtures/memgraph/second.memgraph" "$WORKSPACE/tests/fixtures/memgraph/third.memgraph"; do
  for mode in "-summary -sortBySize" "-summary -pages -sortBySize" "-summary -noCoalesce -sortBySize" "-summary -allSplitLibs -sortBySize" "-summary -pages -noCoalesce -sortBySize" "-summary -pages -allSplitLibs -sortBySize" "-summary -v -sortBySize" "-summary -pages -v -sortBySize"; do
    /usr/bin/vmmap $mode "$g" > "$TMP/sort-orig" 2>/dev/null
    "$BIN" $mode "$g" > "$TMP/sort-own" 2>/dev/null
    sort "$TMP/sort-orig" -o "$TMP/sort-orig.s"
    sort "$TMP/sort-own" -o "$TMP/sort-own.s"
    cmp -s "$TMP/sort-orig.s" "$TMP/sort-own.s" || { echo "FAIL xvmmap $mode $g"; exit 1; }
  done
done
echo "PASS  xvmmap -sortBySize normalized"

/usr/bin/vmmap "$TMP/xvmmap-no-such.memgraph" >"$TMP/miss-o" 2>"$TMP/miss-oe"
orc=$?
"$BIN" "$TMP/xvmmap-no-such.memgraph" >"$TMP/miss-x" 2>"$TMP/miss-xe"
xrc=$?
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/miss-oe" >"$TMP/miss-oe.n"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/miss-xe" >"$TMP/miss-xe.n"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/miss-oe.n" "$TMP/miss-xe.n" || { echo "FAIL  xvmmap missing graph error"; exit 1; }
echo "PASS  xvmmap missing graph error"

mkdir -p "$TMP/xvmmap-graph-dir.memgraph"; printf 'not a graph\n' >"$TMP/xvmmap-bad.memgraph"; : >"$TMP/xvmmap-empty.memgraph"
for p in "$TMP/xvmmap-graph-dir.memgraph" "$TMP/xvmmap-bad.memgraph" "$TMP/xvmmap-empty.memgraph"; do
  /usr/bin/vmmap "$p" >"$TMP/bad-o" 2>"$TMP/bad-oe"; orc=$?
  "$BIN" "$p" >"$TMP/bad-x" 2>"$TMP/bad-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/bad-oe" >"$TMP/bad-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/bad-xe" >"$TMP/bad-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/bad-oe.n" "$TMP/bad-xe.n" || { echo "FAIL  xvmmap invalid graph $p"; exit 1; }
done
echo "PASS  xvmmap invalid graph errors"

for t in 999999 xvmmap-no-such-process; do
  /usr/bin/vmmap "$t" >"$TMP/proc-o" 2>"$TMP/proc-oe"; orc=$?
  "$BIN" "$t" >"$TMP/proc-x" 2>"$TMP/proc-xe"; xrc=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/proc-oe" >"$TMP/proc-oe.n"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/proc-xe" >"$TMP/proc-xe.n"
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/proc-oe.n" "$TMP/proc-xe.n" || { echo "FAIL  xvmmap missing process $t"; exit 1; }
done
echo "PASS  xvmmap missing process errors"

cp "${G:-$WORKSPACE/tests/fixtures/memgraph/first.memgraph}" "$TMP/xvmmap-perm.memgraph"; chmod 000 "$TMP/xvmmap-perm.memgraph"
/usr/bin/vmmap "$TMP/xvmmap-perm.memgraph" >"$TMP/perm-o" 2>"$TMP/perm-oe"; orc=$?
"$BIN" "$TMP/xvmmap-perm.memgraph" >"$TMP/perm-x" 2>"$TMP/perm-xe"; xrc=$?
chmod 644 "$TMP/xvmmap-perm.memgraph"; rm -f "$TMP/xvmmap-perm.memgraph"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/perm-oe" >"$TMP/perm-oe.n"
sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/perm-xe" >"$TMP/perm-xe.n"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/perm-oe.n" "$TMP/perm-xe.n" || { echo "FAIL  xvmmap permission error"; exit 1; }
echo "PASS  xvmmap permission error"

for args in "" "-bogus" "-bogus $GRAPH" "$GRAPH -bogus" "-q $GRAPH" "-su $GRAPH" "-s $GRAPH 0x1003c0000" "$GRAPH 1003c0000" "$GRAPH 0x1ffffffffffffffff"; do
  /usr/bin/vmmap $args >"$TMP/usage-o" 2>"$TMP/usage-oe"; orc=$?
  "$BIN" $args >"$TMP/usage-x" 2>"$TMP/usage-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/usage-o" "$TMP/usage-x" && cmp -s "$TMP/usage-oe" "$TMP/usage-xe" || { echo "FAIL  xvmmap usage $args"; exit 1; }
done
echo "PASS  xvmmap missing target/unknown option exact"

for mode in "-summary -w" "-summary -a" "-summary -attributes" "-summary -submap" "-summary -submaps" "-summary --submaps" "-summary -interleaved"; do
  /usr/bin/vmmap $mode "$GRAPH" >"$TMP/noop-o" 2>"$TMP/noop-oe"; orc=$?
  "$BIN" $mode "$GRAPH" >"$TMP/noop-x" 2>"$TMP/noop-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/noop-o" "$TMP/noop-x" && cmp -s "$TMP/noop-oe" "$TMP/noop-xe" || { echo "FAIL  xvmmap $mode"; exit 1; }
done
echo "PASS  xvmmap accepted no-op flags exact"

for g in first second third; do
  for mode in "" "-noCoalesce" "-v" "-w" "-submap" "-submaps" "--submaps" "-pages" "-a" "-attributes" "-interleaved" "-allSplitLibs" "-wide" "-verbose" "-v -pages" "-pages -attributes" "-allSplitLibs -pages" "-interleaved -pages" "-noCoalesce -pages"; do
    /usr/bin/vmmap $mode "$WORKSPACE/tests/fixtures/memgraph/$g.memgraph" >"$TMP/default-o" 2>/dev/null
    "$BIN" $mode "$WORKSPACE/tests/fixtures/memgraph/$g.memgraph" >"$TMP/default-x" 2>/dev/null
    cmp -s "$TMP/default-o" "$TMP/default-x" || { echo "FAIL  xvmmap default map $g $mode"; exit 1; }
  done
done
echo "PASS  xvmmap default map exact"

for g in first second third; do
  /usr/bin/vmmap -sortBySize "$WORKSPACE/tests/fixtures/memgraph/$g.memgraph" >"$TMP/sort-o" 2>/dev/null
  "$BIN" -sortBySize "$WORKSPACE/tests/fixtures/memgraph/$g.memgraph" >"$TMP/sort-x" 2>/dev/null
  sort "$TMP/sort-o" -o "$TMP/sort-o.s"
  sort "$TMP/sort-x" -o "$TMP/sort-x.s"
  cmp -s "$TMP/sort-o.s" "$TMP/sort-x.s" || { echo "FAIL  xvmmap default sortBySize $g"; exit 1; }
done
echo "PASS  xvmmap default sortBySize normalized"

G2="$WORKSPACE/tests/fixtures/memgraph/second.memgraph"
for addr in 0x1000 0x1046d0000 0x1046d0123 0x1047fc000 0x1047fe000 0x104800000 0x7ffffffff000; do
  for mode in "" "-pages" "-w" "-v" "-a" "-noCoalesce" "-submaps" "-allSplitLibs" "-summary"; do
    /usr/bin/vmmap $mode "$G2" "$addr" >"$TMP/addr-o" 2>"$TMP/addr-oe"; orc=$?
    "$BIN" $mode "$G2" "$addr" >"$TMP/addr-x" 2>"$TMP/addr-xe"; xrc=$?
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/addr-o" "$TMP/addr-x" && cmp -s "$TMP/addr-oe" "$TMP/addr-xe" || { echo "FAIL  xvmmap address $mode $addr"; exit 1; }
  done
done
echo "PASS  xvmmap address query exact"

for g in first second third; do
  gp="$WORKSPACE/tests/fixtures/memgraph/$g.memgraph"
  for mode in "-stacks" "-stacks -fullStacks" "-fullStacks"; do
    /usr/bin/vmmap $mode "$gp" >"$TMP/stk-o" 2>"$TMP/stk-oe"; orc=$?
    "$BIN" $mode "$gp" >"$TMP/stk-x" 2>"$TMP/stk-xe"; xrc=$?
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/stk-o" "$TMP/stk-x" && cmp -s "$TMP/stk-oe" "$TMP/stk-xe" || { echo "FAIL  xvmmap $mode $g"; exit 1; }
  done
done
echo "PASS  xvmmap -stacks/-fullStacks exact"

IPHONE_GRAPH="${IPHONE_GRAPH:-}"
if [ -z "$IPHONE_GRAPH" ]; then
  for cand in "$WORKSPACE/work/ChentangGuard-492.memgraph" "/tmp/xtools-rea-shared/ChentangGuard-492.memgraph"; do
    if [ -f "$cand" ]; then
      IPHONE_GRAPH="$cand"
      break
    fi
  done
fi
if [ -n "$IPHONE_GRAPH" ] && [ -f "$IPHONE_GRAPH" ]; then
  for mode in "" "-v" "-noCoalesce" "-submaps" "-allSplitLibs" "-summary" "-stacks" "-stacks -fullStacks"; do
    /usr/bin/vmmap $mode "$IPHONE_GRAPH" >"$TMP/ip-o" 2>"$TMP/ip-oe"; orc=$?
    "$BIN" $mode "$IPHONE_GRAPH" >"$TMP/ip-x" 2>"$TMP/ip-xe"; xrc=$?
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/ip-o" "$TMP/ip-x" && cmp -s "$TMP/ip-oe" "$TMP/ip-xe" || { echo "FAIL  xvmmap iPhone $mode"; exit 1; }
  done
  for addr in 0x1000 0x1d2000000 0x7ffffffff000; do
    for mode in "" "-v" "-noCoalesce"; do
      /usr/bin/vmmap $mode "$IPHONE_GRAPH" "$addr" >"$TMP/ip-o" 2>"$TMP/ip-oe"; orc=$?
      "$BIN" $mode "$IPHONE_GRAPH" "$addr" >"$TMP/ip-x" 2>"$TMP/ip-xe"; xrc=$?
      [ "$orc" = "$xrc" ] && cmp -s "$TMP/ip-o" "$TMP/ip-x" && cmp -s "$TMP/ip-oe" "$TMP/ip-xe" || { echo "FAIL  xvmmap iPhone addr $mode $addr"; exit 1; }
    done
  done
  echo "PASS  xvmmap iPhone memgraph (-v/-noCoalesce/-stacks/address) exact"
fi
