#!/bin/bash
# Full suite acceptance gate (includes full xmalloc_history modifier matrix on placed fixtures).
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
fail=0
bash "$ROOT/scripts/verify-no-macos.sh" || fail=1
bash "$ROOT/crates/xmalloc-history/verify.sh" --full || fail=1
bash "$ROOT/crates/xheap/verify.sh" || fail=1
bash "$ROOT/crates/xleaks/verify.sh" || fail=1
bash "$ROOT/crates/xvmmap/verify.sh" || fail=1
bash "$ROOT/crates/xfootprint/verify.sh" || fail=1
bash "$ROOT/crates/xsymbols/verify.sh" || fail=1
bash "$ROOT/crates/xmsl-collector/verify.sh" || fail=1
exit "$fail"
