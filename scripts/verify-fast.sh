#!/bin/bash
# Fast suite gate: skips the long xmalloc-history full/logic/matrix runs.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
fail=0
"$ROOT/crates/xheap/verify.sh" || fail=1
"$ROOT/crates/xleaks/verify.sh" || fail=1
"$ROOT/crates/xvmmap/verify.sh" || fail=1
"$ROOT/crates/xfootprint/verify.sh" || fail=1
"$ROOT/crates/xmalloc-history/verify_extra_graphs.sh" || fail=1
"$ROOT/crates/xsymbols/verify.sh" || fail=1
"$ROOT/crates/xmsl-collector/verify.sh" || fail=1
exit "$fail"
