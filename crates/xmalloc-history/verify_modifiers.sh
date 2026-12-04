#!/bin/bash
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xmalloc_history}"
ORIG="${ORIG:-/usr/bin/malloc_history}"
GRAPH="${GRAPH:-}"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/rea-xmh-mod.XXXXXX")
cleanup() {
  chmod -R u+rwX "$TMP" 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT

if [ -z "$GRAPH" ] || [ ! -f "$GRAPH" ]; then
  SRC_GRAPH="$WORKSPACE/tests/fixtures/memgraph/first.memgraph"
  [ -f "$SRC_GRAPH" ] || { echo "SKIP  xmalloc modifiers (no $SRC_GRAPH)"; exit 0; }
  GRAPH="$TMP/first-pid.memgraph"
  python3 - "$SRC_GRAPH" "$GRAPH" <<'PY' || { echo "FAIL  create $GRAPH"; exit 1; }
import plistlib, sys
with open(sys.argv[1], "rb") as f:
    pl = plistlib.load(f)
pl["details"]["processGraphInfo"]["pid"] = 54819
with open(sys.argv[2], "wb") as f:
    plistlib.dump(pl, f, fmt=plistlib.FMT_BINARY)
PY
fi

fail=0

check_status_on() {
  local g=$1 label=$2; shift 2
  "$ORIG" "$g" "$@" > "$TMP/orig" 2>"$TMP/orig.err"; local orc=$?
  "$BIN" "$g" "$@" > "$TMP/own" 2>"$TMP/own.err"; local own=$?
  sed -i '' '/^(VMUBacktraceUniquing): Invalid parent node/d' "$TMP/orig.err" "$TMP/own.err" 2>/dev/null || \
    sed -i '/^(VMUBacktraceUniquing): Invalid parent node/d' "$TMP/orig.err" "$TMP/own.err"
  [ "$orc" = "$own" ] || { echo "FAIL  xmalloc $label exit $own vs $orc"; fail=1; return; }
  cmp -s "$TMP/orig" "$TMP/own" || { echo "FAIL  xmalloc $label stdout"; fail=1; }
  cmp -s "$TMP/orig.err" "$TMP/own.err" || { echo "FAIL  xmalloc $label stderr"; fail=1; }
}

check_status() {
  local label=$1; shift
  check_status_on "$GRAPH" "$label" "$@"
}

check_bare() {
  local label=$1; shift
  "$ORIG" "$@" > "$TMP/orig" 2>"$TMP/orig.err"; local orc=$?
  "$BIN" "$@" > "$TMP/own" 2>"$TMP/own.err"; local own=$?
  [ "$orc" = "$own" ] || { echo "FAIL  xmalloc $label exit $own vs $orc"; fail=1; return; }
  cmp -s "$TMP/orig" "$TMP/own" || { echo "FAIL  xmalloc $label stdout"; fail=1; }
  cmp -s "$TMP/orig.err" "$TMP/own.err" || { echo "FAIL  xmalloc $label stderr"; fail=1; }
}

check_missing_graph() {
  local label=$1 path=$2
  "$ORIG" "$path" -allBySize > "$TMP/orig" 2>"$TMP/orig.err"; local orc=$?
  "$BIN" "$path" -allBySize > "$TMP/own" 2>"$TMP/own.err"; local own=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/orig.err" > "$TMP/orig.norm"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/own.err" > "$TMP/own.norm"
  [ "$orc" = "$own" ] || { echo "FAIL  xmalloc $label exit $own vs $orc"; fail=1; return; }
  cmp -s "$TMP/orig" "$TMP/own" || { echo "FAIL  xmalloc $label stdout"; fail=1; }
  cmp -s "$TMP/orig.norm" "$TMP/own.norm" || { echo "FAIL  xmalloc $label stderr"; fail=1; }
}

check_no_mode_target() {
  local label=$1 path=$2
  "$ORIG" "$path" > "$TMP/orig" 2>"$TMP/orig.err"; local orc=$?
  "$BIN" "$path" > "$TMP/own" 2>"$TMP/own.err"; local own=$?
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/orig.err" > "$TMP/orig.norm"
  sed -E 's/\[[0-9]+\]/[PID]/' "$TMP/own.err" > "$TMP/own.norm"
  [ "$orc" = "$own" ] || { echo "FAIL  xmalloc $label exit $own vs $orc"; fail=1; return; }
  cmp -s "$TMP/orig" "$TMP/own" || { echo "FAIL  xmalloc $label stdout"; fail=1; }
  cmp -s "$TMP/orig.norm" "$TMP/own.norm" || { echo "FAIL  xmalloc $label stderr"; fail=1; }
}

check() {
  local label=$1; shift
  "$ORIG" "$GRAPH" "$@" > "$TMP/orig" 2>"$TMP/orig.err" || exit 2
  "$BIN" "$GRAPH" "$@" > "$TMP/own" 2>"$TMP/own.err" || exit 2
  cmp -s "$TMP/orig" "$TMP/own" || { echo "FAIL  xmalloc $label"; fail=1; }
}

check forkCorpse -allBySize --forkCorpse
check 'machineReadable allBySize' -machineReadableOutput -allBySize
check 'machineReadable callTree' -machineReadableOutput -callTree
check 'quiet allBySize' -q -allBySize
check allEvents -allEvents
check 'allEvents -showContent' -allEvents -showContent
check 'callTree -invert' -callTree -invert
check 'callTree -ignoreThreads' -callTree -ignoreThreads
check 'callTree -collapseRecursion' -callTree -collapseRecursion
check 'callTree -consolidateAllBySymbol' -callTree -consolidateAllBySymbol
check 'callTree -virtual' -callTree -virtual
check_status 'allBySize showContent rejected' -allBySize -showContent
check_status 'allBySize readonlyContent rejected' -allBySize -readonlyContent
check_status 'allByCount showContent rejected' -allByCount -showContent
check_status 'allBySize noContent' -allBySize -noContent
check_status 'allByCount noContent' -allByCount -noContent
check_status 'address showContent' 0x1004c4000 -showContent
check_status 'address readonlyContent' 0x1004c4000 -readonlyContent
check_status 'address default' 0x1004c4000
check_status 'allBySize highWaterMark' -allBySize -highWaterMark
check_status 'allByCount highWaterMark' -allByCount -highWaterMark
check_status 'allEvents highWaterMark' -allEvents -highWaterMark
check_status 'address highWaterMark' -highWaterMark 0x1004c4000
check_status 'callTree highWaterMark' -callTree -highWaterMark
check_status 'highWaterMark content priority' -allBySize -highWaterMark -showContent
check_status 'allBySize invert rejected' -allBySize -invert
check_status 'allBySize ignoreThreads rejected' -allBySize -ignoreThreads
check_status 'allBySize collapseRecursion rejected' -allBySize -collapseRecursion
check_status 'allBySize chargeSystemLibraries rejected' -allBySize -chargeSystemLibraries
check_status 'allBySize consolidateAll rejected' -allBySize -consolidateAllBySymbol
check_status 'allBySize consolidateSystem rejected' -allBySize -consolidateSystemFramesBySymbol
check_status 'address invert rejected' 0x1004c4000 -invert
check_status 'content priority over callTree option' -allBySize -invert -showContent
check_status 'unknown option no mode' --bogus
check_status 'unknown option with mode' --bogus -allBySize
check_status 'pattern leading slash' -allBySize /bin/ls
check_status 'pattern leading star' -allBySize '*Foo'
check_status 'pattern leading question' -allBySize '?Foo'
check_status 'pattern allowed bracket' -allBySize '[A-Z]Foo'
check_status 'symbols without path' --symbols
check_status 'symbols before mode' --symbols -allBySize
check_status 'address fullStacks' 0x1004c4000 -fullStacks
check_status 'address machineReadable' 0x1004c4000 -machineReadableOutput
check_status 'address fullStacks machine' 0x1004c4000 -fullStacks -machineReadableOutput
check_status 'address fullStacks content' 0x1004c4000 -fullStacks -showContent
check_status 'address machine content' 0x1004c4000 -machineReadableOutput -showContent
check_status 'allEvents address rejected' -allEvents 0x1004c4000
check_status 'allEvents pattern rejected' -allEvents NSObject
check_status 'allBySize address summary' -allBySize 0x1004c4000
check_status 'allByCount address summary' -allByCount 0x1004c4000
check_status 'allBySize address miss' -allBySize 0x1003c0000
check_status 'callTree address tree' -callTree 0x1004c4000
check_status 'callTree address miss' -callTree 0xdeadbeef

# -uniquingTableStats / --uniquingTableStats regression checks
check_status 'uniquingTableStats' -uniquingTableStats
check_status 'uniquingTableStats double-hyphen' --uniquingTableStats
check_status 'uniquingTableStats quiet' -uniquingTableStats -q
check_status 'uniquingTableStats --quiet' -uniquingTableStats --quiet
check_status 'uniquingTableStats highWaterMark no disklogs' -uniquingTableStats -highWaterMark
check_status 'uniquingTableStats + allBySize rejected' -uniquingTableStats -allBySize
check_status 'uniquingTableStats + callTree rejected' -uniquingTableStats -callTree
check_status 'uniquingTableStats + allEvents rejected' -uniquingTableStats -allEvents
check_status 'uniquingTableStats + showContent rejected' -uniquingTableStats -showContent
check_status 'uniquingTableStats + readonlyContent rejected' -uniquingTableStats -readonlyContent
check_status 'uniquingTableStats + noContent' -uniquingTableStats -noContent
check_status 'uniquingTableStats + invert rejected' -uniquingTableStats -invert
check_status 'uniquingTableStats + pattern rejected' -uniquingTableStats NSObject
check_status 'uniquingTableStats + digit pattern rejected' -uniquingTableStats 123Foo

SECOND_GRAPH="$WORKSPACE/tests/fixtures/memgraph/second.memgraph"
THIRD_GRAPH="$WORKSPACE/tests/fixtures/memgraph/third.memgraph"
if [ -f "$SECOND_GRAPH" ]; then
  check_status_on "$SECOND_GRAPH" 'second uniquingTableStats' -uniquingTableStats
  check_status_on "$SECOND_GRAPH" 'second --uniquingTableStats -q' --uniquingTableStats -q
  check_status_on "$SECOND_GRAPH" 'second uniquingTableStats highWaterMark' -uniquingTableStats -highWaterMark
  check_status_on "$SECOND_GRAPH" 'second uniquingTableStats hwm machine' -uniquingTableStats -highWaterMark -machineReadableOutput
fi
if [ -f "$THIRD_GRAPH" ]; then
  check_status_on "$THIRD_GRAPH" 'third uniquingTableStats' -uniquingTableStats
fi

# Double-hyphen option aliases and help/prefix flags
check 'double-hyphen allBySize + quiet' --allBySize --quiet
check 'double-hyphen allByCount + fullStacks' --allByCount --fullStacks
check 'double-hyphen allEvents + showContent' --allEvents --showContent
check 'double-hyphen allEvents + readonlyContent' --allEvents --readonlyContent
check 'double-hyphen allEvents + noContent' --allEvents --noContent
check 'double-hyphen allEvents + machineReadableOutput' --allEvents --machineReadableOutput
check 'double-hyphen callTree + invert' --callTree --invert
check 'double-hyphen callTree + virtual' --callTree --virtual
check 'double-hyphen callTree + ignoreThreads' --callTree --ignoreThreads
check 'double-hyphen callTree + collapseRecursion' --callTree --collapseRecursion
check 'double-hyphen callTree + chargeSystemLibraries' --callTree --chargeSystemLibraries
check 'double-hyphen callTree + consolidateAllBySymbol' --callTree --consolidateAllBySymbol
check 'double-hyphen callTree + consolidateSystemFramesBySymbol' --callTree --consolidateSystemFramesBySymbol
check_bare 'bare -h' -h
check_bare 'bare -help' -help
check_bare 'bare --help' --help
check_status 'target -h no mode' -h
check_status 'target -help no mode' -help
check_status 'target --help no mode' --help
check_status 'mode -h prefix highWaterMark' -allBySize -h
check_status 'mode --h prefix highWaterMark' -allBySize --h
check_status 'mode -help unrecognized' -allBySize -help
check_status 'mode --help unrecognized' -allBySize --help

check_missing_graph 'missing graph error' "$TMP/xmalloc-no-such-graph.memgraph"
mkdir -p "$TMP/xmalloc-graph-dir.memgraph"
printf 'not a graph\n' >"$TMP/xmalloc-bad.memgraph"
check_missing_graph 'directory graph error' "$TMP/xmalloc-graph-dir.memgraph"
check_missing_graph 'bad format graph error' "$TMP/xmalloc-bad.memgraph"
check_missing_graph 'missing numeric process' 999999
check_missing_graph 'missing process name' xmalloc-no-such-process
check_status 'digit token no mode' 0X1004C4000
check_status 'lower hex no prefix no mode' 1004c4000
check_status 'digit pattern no mode' 123Foo
check_status 'extra path ignored no mode' "$TMP/another-graph.memgraph"
check_status 'extra bare path ignored no mode' /bin/ls
check_no_mode_target 'no-mode valid graph' "$GRAPH"
check_no_mode_target 'no-mode missing process name' NSObject
check_no_mode_target 'no-mode missing process pid' 999999
check_no_mode_target 'no-mode missing graph' "$TMP/xmalloc-no-such.memgraph"
[ "$fail" = 0 ] && echo "PASS  xmalloc modifier modes exact"

for pat in '0' '123' '0abc' '1Foo' 'NSObject[bad]' 'NSObject[1-8]' '[' 'NSObject[1024]' 'CFData[16k-]' 'CFData[16k-32k]' 'malloc[1024]' 'CFString[64]' 'NSMutableArray[48]' 'malloc[32768]' '.*' 'CFString' 'VM:.*' '^CFString$' '$Foo' '+Foo' '(Foo' '(Foo)' 'Foo(bar' ']Foo' '\Foo' '{Foo' '|Foo' 'Foo\' '@Foo' '[A-Z]Foo' 'Foo[bar][64]' 'Foo[64][bad]' 'Foo(bar))' 'Foo)bar(' 'Foo[64]Bar' 'CFString[0]' 'CFString[15]' 'CFString[16]' 'CFString[16k-16]' 'CFString[-]' 'CFString[0-0]' 'CFString[-16]' 'CFString[16-]' 'CFString[1k-2k]' 'CFString[17]' 'CFString[24]' 'CFString[1000]' 'CFString[16]' 'CFString[32]' 'CFString[1G]' 'CFString[10G]' 'CFString[100G]' 'CFString[16G]' 'CFString[1T]' 'CFString[1x]' 'CFString[1.5M]' 'CFString[0x10]' 'CFString[16kb]' 'CFString[16K]' 'CFString[1M]' 'CFString[1G-32]' 'CFString[16G-32]' 'CFString[16-32G]' 'CFString[1T-]' 'CFString[-1G]' 'CFString[16k-1G]' 'CFString[17-32]' 'CFString[16-17]' 'CFString[0-9]' 'CFString[1-8]'; do
  "$ORIG" "$GRAPH" -callTree "$pat" >"$TMP/pat-o" 2>"$TMP/pat-oe"; orc=$?
  "$BIN" "$GRAPH" -callTree "$pat" >"$TMP/pat-x" 2>"$TMP/pat-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/pat-o" "$TMP/pat-x" && cmp -s "$TMP/pat-oe" "$TMP/pat-xe" || { echo "FAIL  xmalloc pattern $pat"; exit 1; }
done
echo "PASS  xmalloc size pattern validation"

for args in "-callTree 0x1004c4000 0x1004c4000" "-callTree 0x1004c4000 0x1004c4000 0x10042c000" "-callTree 0x1004c4000 0x10042c000 0x1003c0000"; do
  "$ORIG" "$GRAPH" $args >"$TMP/addr-o" 2>"$TMP/addr-oe"; orc=$?
  "$BIN" "$GRAPH" $args >"$TMP/addr-x" 2>"$TMP/addr-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/addr-o" "$TMP/addr-x" && cmp -s "$TMP/addr-oe" "$TMP/addr-xe" || { echo "FAIL  xmalloc callTree addresses $args"; exit 1; }
done
echo "PASS  xmalloc callTree multiple/duplicate addresses exact"

for arg in 0x 0xzz 0x0; do
  "$ORIG" "$GRAPH" -callTree "$arg" >"$TMP/abort-o" 2>"$TMP/abort-oe"; orc=$?
  "$BIN" "$GRAPH" -callTree "$arg" >"$TMP/abort-x" 2>"$TMP/abort-xe"; xrc=$?
  [ "$orc" = 134 ] && [ "$xrc" = 134 ] || { echo "FAIL  xmalloc abort exit $arg"; exit 1; }
  cmp -s <(head -1 "$TMP/abort-oe") <(head -1 "$TMP/abort-xe") || { echo "FAIL  xmalloc abort message $arg"; exit 1; }
done
echo "PASS  xmalloc invalid 0x abort"

for mode in -callTree -allBySize -allByCount; do
  for pat in 0 123 0abc 1Foo; do
    "$ORIG" "$GRAPH" $mode "$pat" >"$TMP/digit-o" 2>"$TMP/digit-oe"; orc=$?
    "$BIN" "$GRAPH" $mode "$pat" >"$TMP/digit-x" 2>"$TMP/digit-xe"; xrc=$?
    [ "$orc" = "$xrc" ] && cmp -s "$TMP/digit-o" "$TMP/digit-x" && cmp -s "$TMP/digit-oe" "$TMP/digit-xe" || { echo "FAIL  xmalloc digit pattern $mode $pat"; exit 1; }
  done
done
echo "PASS  xmalloc digit class patterns"
exit "$fail"
