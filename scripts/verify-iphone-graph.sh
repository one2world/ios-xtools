#!/bin/bash
# Differential verification against macOS /usr/bin/* system tools on a user-supplied iPhone memgraph.
# Usage: bash scripts/verify-iphone-graph.sh [path/to/iphone.memgraph]
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
GRAPH=${1:-$ROOT/tests/fixtures/memgraph/iphone.memgraph}

if [ ! -f "$GRAPH" ]; then
  echo "SKIP  verify-iphone-graph (place an iOS device memgraph at tests/fixtures/memgraph/iphone.memgraph or pass its path)"
  exit 0
fi
if [ "$(uname -s)" != "Darwin" ] || [ ! -x /usr/bin/leaks ]; then
  echo "SKIP  verify-iphone-graph (macOS /usr/bin/* reference tools unavailable)"
  exit 0
fi

TMP=$(mktemp -d "${TMPDIR:-/tmp}/verify-iphone.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

for pair in "xleaks:leaks" "xheap:heap" "xvmmap:vmmap"; do
  own=${pair%%:*}; ref=${pair##*:}
  set +e
  "$ROOT/target/release/$own" "$GRAPH" >"$TMP/$own.out" 2>"$TMP/$own.err"
  orc=$?
  /usr/bin/"$ref" "$GRAPH" >"$TMP/$ref.ref" 2>"$TMP/$ref.referr"
  rrc=$?
  set -e
  [ "$orc" = "$rrc" ] || { echo "FAIL  $own iOS graph exit $orc/$rrc" >&2; exit 1; }
  cmp -s "$TMP/$own.out" "$TMP/$ref.ref" || { echo "FAIL  $own iOS graph output differs" >&2; exit 1; }
  echo "PASS  $own iOS graph exact"
done

set +e
own_hash=$("$ROOT/target/release/xmalloc_history" -allEvents "$GRAPH" 2>/dev/null | shasum -a 256 | awk '{print $1}')
ref_hash=$(/usr/bin/malloc_history -allEvents "$GRAPH" 2>/dev/null | shasum -a 256 | awk '{print $1}')
set -e
[ "$own_hash" = "$ref_hash" ] && echo "PASS  xmalloc_history iOS graph exact" || { echo "FAIL  xmalloc_history iOS graph" >&2; exit 1; }

set +e
"$ROOT/target/release/xfootprint" --sort category "$GRAPH" >"$TMP/xfp-cat.out" 2>"$TMP/xfp-cat.err"
orc=$?
/usr/bin/footprint --sort category "$GRAPH" >"$TMP/fp-cat.ref" 2>"$TMP/fp-cat.referr"
rrc=$?
set -e
[ "$orc" = "$rrc" ] && cmp -s "$TMP/xfp-cat.out" "$TMP/fp-cat.ref" || { echo "FAIL  xfootprint iOS graph --sort category" >&2; exit 1; }

"$ROOT/target/release/xfootprint" -j "$TMP/xfp.json" -v "$GRAPH" >"$TMP/xfp-v.out" 2>/dev/null
/usr/bin/footprint -j "$TMP/fp.json" -v "$GRAPH" >"$TMP/fp-v.ref" 2>/dev/null
python3 - "$TMP/fp.json" "$TMP/xfp.json" "$TMP/fp-v.ref" "$TMP/xfp-v.out" <<'PY' || { echo "FAIL  xfootprint iOS graph JSON/-v" >&2; exit 1; }
import json, sys
jo = json.load(open(sys.argv[1]))
jx = json.load(open(sys.argv[2]))
assert jo["processes"] == jx["processes"]
assert jo["summary"] == jx["summary"]
assert jo["total footprint"] == jx["total footprint"]
lo = open(sys.argv[3]).read().splitlines(True)
lx = open(sys.argv[4]).read().splitlines(True)
di = next(i for i, l in enumerate(lo) if "Dirty" in l and "Category" in l)
assert lo[:di] == lx[:di]
assert sorted(lo[di:]) == sorted(lx[di:])
PY
echo "PASS  xfootprint iOS graph exact"
