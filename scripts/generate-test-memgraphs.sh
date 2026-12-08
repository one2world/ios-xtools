#!/bin/bash
# Optional macOS helper: generates synthetic local test memgraphs
# (first.memgraph, second.memgraph, third.memgraph) into tests/fixtures/memgraph/
# using a tiny disposable C/Objective-C workload so developers can run full
# differential verification without any private or business app captures.
set -eu

if [ "$(uname -s)" != "Darwin" ] || ! command -v clang >/dev/null 2>&1 || [ ! -x /usr/bin/leaks ]; then
  echo "error: scripts/generate-test-memgraphs.sh requires macOS with clang and /usr/bin/leaks" >&2
  exit 2
fi

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT_DIR="${1:-$ROOT/tests/fixtures/memgraph}"
mkdir -p "$OUT_DIR"

TMP=$(mktemp -d "${TMPDIR:-/tmp}/gen-memgraphs.XXXXXX")
pids=()
cleanup() {
  for p in "${pids[@]:-}"; do
    kill "$p" 2>/dev/null || true
  done
  rm -rf "$TMP"
}
trap cleanup EXIT

cat >"$TMP/demo_target.m" <<'OBJC'
#import <Foundation/Foundation.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void *g_anchor_buf = NULL;
static NSMutableArray *g_retained_items = nil;

__attribute__((noinline)) static void *allocate_leaked_cycle(size_t sz) {
    void **a = (void **)calloc(1, sz);
    void **b = (void **)calloc(1, sz);
    if (a && b) {
        a[0] = b;
        b[0] = a;
    }
    return a ? (void *)a : (void *)b;
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        g_retained_items = [[NSMutableArray alloc] init];
        for (int i = 0; i < 32; i++) {
            NSData *d = [[NSData alloc] initWithBytes:"ios-xtools-synthetic-fixture" length:28];
            [g_retained_items addObject:d];
        }
        g_anchor_buf = malloc(4096);
        memset(g_anchor_buf, 0x5a, 4096);
        // Intentionally drop pointer to create a deterministic root/cycle leak for xleaks tests
        if (argc > 1 && strcmp(argv[1], "leak") == 0) {
            volatile void *p = allocate_leaked_cycle(128);
            (void)p;
        }
        void *transient = malloc(2048);
        memset(transient, 0x11, 2048);
        free(transient);
    }
    sleep(30);
    return 0;
}
OBJC

clang -g -O0 -framework Foundation "$TMP/demo_target.m" -o "$TMP/demo_target"

# 1. first.memgraph: MallocStackLogging=lite with deterministic leak + autorelease/Foundation objects
MallocStackLogging=lite "$TMP/demo_target" leak &
pid1=$!
pids+=("$pid1")
sleep 1
/usr/bin/leaks --outputGraph="$OUT_DIR/first.memgraph" "$pid1" >/dev/null 2>&1 || true
kill "$pid1" 2>/dev/null || true

# 2. second.memgraph & third.memgraph: MallocStackLogging=all (--fullStackHistory) taken twice on same PID (supports --highWaterMark and same-PID --diffFrom!)
MallocStackLogging=all "$TMP/demo_target" &
pid2=$!
pids+=("$pid2")
sleep 1
/usr/bin/leaks --fullStackHistory --outputGraph="$OUT_DIR/second.memgraph" "$pid2" >/dev/null 2>&1 || true
/usr/bin/leaks --outputGraph="$OUT_DIR/third.memgraph" "$pid2" >/dev/null 2>&1 || true
kill "$pid2" 2>/dev/null || true

echo "Generated synthetic fixtures in $OUT_DIR:"
ls -lh "$OUT_DIR"/*.memgraph
