#!/bin/bash
# Optional real-device test for the native Rust DVT path.
# Set XMSL_UDID (and optionally XMSL_BUNDLE); no pymobiledevice3/Python helper.
set -eu
ROOT=$(cd "$(dirname "$0")" && pwd); WORKSPACE=$(cd "$ROOT/../.." && pwd)
UDID=${XMSL_UDID:-}; BUNDLE=${XMSL_BUNDLE:-}
[ -n "$UDID" ] && [ -n "$BUNDLE" ] || { echo "SKIP  xmsl-collector DVT (set XMSL_UDID and XMSL_BUNDLE)"; exit 0; }
OUT=$(mktemp /tmp/xmsl-dvt.XXXXXX.memgraph)
trap 'rm -f "$OUT" /tmp/xmsl-dvt-stack /tmp/xmsl-dvt-*' EXIT
"$WORKSPACE/target/release/xmsl-collector" --dvt --udid "$UDID" --bundle "$BUNDLE" --out "$OUT" >/dev/null
plutil -extract details.processGraphInfo.stackLogReader raw -o /tmp/xmsl-dvt-stack "$OUT" >/dev/null
[ -s /tmp/xmsl-dvt-stack ] || { echo "FAIL  missing stackLogReader"; exit 1; }
for pair in "xleaks:leaks" "xheap:heap" "xvmmap:vmmap"; do
  own=${pair%%:*}; ref=${pair##*:}
  "$WORKSPACE/target/release/$own" "$OUT" >/tmp/xmsl-dvt-$own 2>/dev/null || true
  /usr/bin/$ref "$OUT" >/tmp/xmsl-dvt-$own.ref 2>/dev/null || true
  cmp -s /tmp/xmsl-dvt-$own /tmp/xmsl-dvt-$own.ref || { echo "FAIL  $own differs"; exit 1; }
done
"$WORKSPACE/target/release/xmalloc_history" -allEvents "$OUT" >/tmp/xmsl-dvt-xmalloc 2>/dev/null
/usr/bin/malloc_history -allEvents "$OUT" >/tmp/xmsl-dvt-xmalloc.ref 2>/dev/null
cmp -s /tmp/xmsl-dvt-xmalloc /tmp/xmsl-dvt-xmalloc.ref || { cp "$OUT" /tmp/xmsl-fail.memgraph; cp /tmp/xmsl-dvt-xmalloc /tmp/xmsl-fail.own; cp /tmp/xmsl-dvt-xmalloc.ref /tmp/xmsl-fail.ref; echo "FAIL  xmalloc_history differs"; exit 1; }
echo "PASS  xmsl-collector native DVT bundle=$BUNDLE"
