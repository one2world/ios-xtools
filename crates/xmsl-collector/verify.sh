#!/bin/bash
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xmsl-collector}"
[ -x "$BIN" ] || { echo "missing $BIN" >&2; exit 2; }
TMP=$(mktemp -d /tmp/rea-xmh-xmsl.XXXXXX)
trap 'rm -rf "$TMP"' EXIT

"$BIN" --help > "$TMP/help.out" 2>&1 || exit 1
grep -q 'usage: xmsl-collector --pid <pid> --out <file> \[--graph\]' "$TMP/help.out" || { echo "FAIL help" >&2; exit 1; }

expect_exit2() {
  local label="$1"; shift
  "$BIN" "$@" >"$TMP/out" 2>"$TMP/err"
  local rc=$?
  if [ "$rc" -ne 2 ]; then
    echo "FAIL  xmsl-collector $label: exit $rc (expected 2)" >&2
    exit 1
  fi
  if [ ! -s "$TMP/err" ]; then
    echo "FAIL  xmsl-collector $label: empty stderr" >&2
    exit 1
  fi
}

expect_exit2 "no-args"
expect_exit2 "unknown-flag" --bogus
expect_exit2 "unknown-flag-with-valid" --pid 123 --out "$TMP/x.bin" --bogus
expect_exit2 "missing-pid-val" --pid
expect_exit2 "missing-out-val" --pid 123 --out
expect_exit2 "missing-udid-val" --dvt --out "$TMP/x.bin" --udid
expect_exit2 "missing-bundle-val" --dvt --udid 1234 --out "$TMP/x.bin" --bundle
expect_exit2 "non-integer-pid" --pid abc --out "$TMP/x.bin"
expect_exit2 "zero-pid" --pid 0 --out "$TMP/x.bin"
expect_exit2 "negative-pid" --pid -5 --out "$TMP/x.bin"
expect_exit2 "flag-as-out-val" --pid 123 --out --graph
expect_exit2 "dvt-missing-udid" --dvt --pid 123 --out "$TMP/x.bin"
expect_exit2 "dvt-missing-pid-and-bundle" --dvt --udid 1234 --out "$TMP/x.bin"
expect_exit2 "local-missing-pid" --out "$TMP/x.bin"

echo "PASS  xmsl-collector help/usage and CLI validation"
