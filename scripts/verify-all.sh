#!/bin/bash
# Run the current suite acceptance gates.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
fail=0
"$ROOT/crates/xmalloc-history/verify.sh" || fail=1
"$ROOT/crates/xmalloc-history/logic_verify.sh" || fail=1
"$ROOT/crates/xmalloc-history/verify_matrix.sh" || fail=1
"$ROOT/crates/xheap/verify.sh" || fail=1
"$ROOT/crates/xleaks/verify.sh" || fail=1
"$ROOT/crates/xvmmap/verify.sh" || fail=1
"$ROOT/crates/xmalloc-history/verify_extra_graphs.sh" || fail=1
"$ROOT/crates/xmalloc-history/verify_modifiers.sh" || fail=1
"$ROOT/crates/xfootprint/verify.sh" || fail=1
"$ROOT/crates/xsymbols/verify.sh" || fail=1
"$ROOT/crates/xmsl-collector/verify.sh" || fail=1
exit "$fail"
