#!/bin/bash
# End-to-end collector test against an owned /tmp target.
# Re-signs only the /tmp copy with get-task-allow; never touches system files.
set -eu
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xmsl-collector}"
DIR=$(mktemp -d /tmp/xmsl-int.XXXXXX)
PID=""
cleanup() {
  [ -n "$PID" ] && kill "$PID" 2>/dev/null || true
  [ -n "$PID" ] && wait "$PID" 2>/dev/null || true
  [ -n "$PID" ] && rm -f /tmp/stack-logs."$PID".* /private/tmp/stack-logs."$PID".* 2>/dev/null || true
  rm -rf "$DIR"
}
trap cleanup EXIT INT TERM
cat > "$DIR/target.c" <<'C'
#include <stdlib.h>
#include <unistd.h>
#include <stdio.h>
extern int msl_turn_on_stack_logging(int);
int main(void) {
    msl_turn_on_stack_logging(2);
    printf("%d\n", getpid()); fflush(stdout);
    for (int i = 0; i < 20000; i++) { void *p = malloc(128); if (p) *(volatile char *)p = 1; }
    sleep(30);
    return 0;
}
C
cat > "$DIR/ent.plist" <<'PL'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.get-task-allow</key><true/></dict></plist>
PL
SDK=$(xcrun --show-sdk-path)
clang "$DIR/target.c" -F"$SDK/System/Library/PrivateFrameworks" -framework MallocStackLogging -o "$DIR/target"
codesign -s - --entitlements "$DIR/ent.plist" --force "$DIR/target" >/dev/null 2>&1
"$DIR/target" > "$DIR/pid" &
PID=$!
sleep 1
"$BIN" --pid "$PID" --out "$DIR/out.bin" >/dev/null
head -c 16 "$DIR/out.bin" | grep -q 'MslUniquingTable'
[ "$(wc -c < "$DIR/out.bin")" -gt 0 ]
"$BIN" --pid "$PID" --out "$DIR/out.memgraph" --graph >/dev/null
head -c 8 "$DIR/out.memgraph" | grep -q 'bplist00'
[ "$(wc -c < "$DIR/out.memgraph")" -gt 0 ]
python3 - "$DIR/out.memgraph" "$PID" <<'PYCHECK'
import plistlib, sys
with open(sys.argv[1], 'rb') as f: g = plistlib.load(f)
pid = g["details"]["processGraphInfo"]["pid"]
assert pid == int(sys.argv[2]), (pid, sys.argv[2])
assert "stackLogReader" in g["details"]["processGraphInfo"]
PYCHECK
echo "PASS  xmsl-collector end-to-end"
