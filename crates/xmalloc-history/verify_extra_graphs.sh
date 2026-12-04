#!/bin/bash
# Byte-level checks for second/third memgraphs via SHA-256.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xmalloc_history}"
[ -x "$BIN" ] || { echo "missing $BIN" >&2; exit 2; }
TMP=$(mktemp -d "${TMPDIR:-/tmp}/xmh-extra.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
fail=0
check() {
  local graph="$1" args="$2" expect="$3"
  "$BIN" $args "$WORKSPACE/tests/fixtures/memgraph/$graph.memgraph" > "$TMP/xmh-extra.out" 2>"$TMP/xmh-extra.err" || { echo "FAIL $graph $args exit" >&2; fail=1; return; }
  local got; got=$(shasum -a 256 "$TMP/xmh-extra.out" | awk '{print $1}')
  if [ "$got" = "$expect" ]; then echo "PASS  $graph $args"; else echo "FAIL  $graph $args" >&2; fail=1; fi
}
check second "-allBySize" f2a1bb48b83fb3deba43699230fad8606b9ba1e1c2dae5ba7021e7dc624af36f
check second "-allByCount" 61b65c887b7a3452d00df995f0df4631848221886a6d1e93311dcf12fd406717
check second "-callTree" 7ac564ac64d659d856a6713fc7e7fe58bd3910c44144cdae96f15a03f0dc7b06
check third "-allBySize" fede7cc0fa25da4c504153849aa829ed14f574330881bc5d412d3d299c7a0abc
check third "-allByCount" 013ad3abc2b205133a03e5347c33f715b77250dc1a2ca7b1c7a762a47c75c082
check third "-callTree" 3b2442f374389027b2cdac5c55c541a8dcfaa4163a4f39df91bea3820b695ddf
exit "$fail"
