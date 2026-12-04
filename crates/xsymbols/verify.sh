#!/bin/bash
# Acceptance gate for xsymbols & cross-platform --symbols / XTOOLS_SYMBOLS support.
set -u

ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN_DIR="${BIN_DIR:-$WORKSPACE/target/release}"
XSYM="$BIN_DIR/xsymbols"
XMH="$BIN_DIR/xmalloc_history"
XLEAKS="$BIN_DIR/xleaks"
XVMMAP="$BIN_DIR/xvmmap"
XHEAP="$BIN_DIR/xheap"
XFP="$BIN_DIR/xfootprint"

for b in XSYM XMH XLEAKS XVMMAP XHEAP XFP; do
  eval "p=\$$b"
  if [ ! -x "$p" ] && [ -x "$p.exe" ]; then
    eval "$b=\"$p.exe\""
  fi
done

if [ ! -x "$XSYM" ]; then
  echo "error: missing $XSYM (run: cargo build --release --workspace)" >&2
  exit 2
fi

MEMGRAPH="$WORKSPACE/tests/fixtures/memgraph/second.memgraph"
if [ ! -f "$MEMGRAPH" ]; then
  echo "error: missing fixture $MEMGRAPH" >&2
  exit 2
fi

TMP=$(mktemp -d "${TMPDIR:-/tmp}/xsymbols-verify.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

PASS=0
FAIL=0
SKIP=0
pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
fail() {
  FAIL=$((FAIL + 1))
  printf 'FAIL  %s\n' "$1"
  shift
  for l in "$@"; do printf '      %s\n' "$l"; done
}
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }

echo "== xsymbols & external --symbols acceptance =="

# 1. CLI help & error validation
if "$XSYM" --help >"$TMP/help.out" 2>&1 && grep -q "xsymbols index" "$TMP/help.out"; then
  pass "cli: --help"
else
  fail "cli: --help"
fi

if "$XSYM" index >"$TMP/err.out" 2>&1; then
  fail "cli: index without args must fail"
else
  pass "cli: index missing args rejected"
fi

if "$XMH" "$MEMGRAPH" -callTree --symbols "$TMP/does-not-exist" >"$TMP/err.out" 2>&1; then
  fail "cli: xmalloc_history missing --symbols source must fail"
else
  pass "cli: missing --symbols path rejected"
fi

# 2. Inspect & index fixture memgraph into XSYM 1 store
if "$XSYM" inspect "$MEMGRAPH" >"$TMP/inspect.out" 2>&1 && grep -q "owners carry" "$TMP/inspect.out"; then
  pass "inspect: second.memgraph"
else
  fail "inspect: second.memgraph" "$(cat "$TMP/inspect.out")"
fi

STORE="$TMP/store"
if "$XSYM" index "$MEMGRAPH" --out "$STORE" >"$TMP/index.out" 2>&1 \
  && [ -f "$STORE/manifest.tsv" ] \
  && "$XSYM" inspect "$STORE" >"$TMP/inspect_store.out" 2>&1 \
  && grep -q "Total indexed images:" "$TMP/inspect_store.out"; then
  pass "index + inspect: sharded XSYM store"
else
  fail "index + inspect: sharded XSYM store" "$(cat "$TMP/index.out")"
fi

# 3. Breakpad .sym indexing
cat >"$TMP/sample.sym" <<'EOF'
MODULE mac arm64 283A42E571CE391EBDCD1200B081CC290 SampleApp
FUNC 1000 48 0 SampleApp::renderFrame(int)
PUBLIC 1050 0 _sample_entry
EOF
BP_STORE="$TMP/bp_store"
if "$XSYM" index --input "$TMP/sample.sym" --out "$BP_STORE" >"$TMP/bp.out" 2>&1 \
  && [ -f "$BP_STORE/symbols/28/3a42e571ce391ebdcd1200b081cc29.xsym.gz" ]; then
  pass "index: Breakpad .sym -> sharded .xsym.gz"
else
  fail "index: Breakpad .sym -> sharded .xsym.gz" "$(cat "$TMP/bp.out")"
fi

# 4. End-to-end stripped memgraph recovery across all 5 analysis tools
if command -v python3 >/dev/null 2>&1; then
  STRIPPED="$TMP/stripped_second.memgraph"
  python3 - "$MEMGRAPH" "$STRIPPED" <<'PY'
import gzip, plistlib, struct, sys

def unwrap_blob(raw):
    ln = struct.unpack_from("<I", raw, 4)[0]
    p = raw[16:16 + ln]
    return gzip.decompress(p) if p[:2] == b"\x1f\x8b" else p

def wrap_blob(inner):
    c = gzip.compress(inner, compresslevel=6)
    return struct.pack("<IIHHI", 16, len(c), 1, 0x100, 0) + c

src, dst = sys.argv[1], sys.argv[2]
data = open(src, "rb").read()
memgraph_hdr = None
if data[:8] == b"MEMGRAPH":
    off, ln = struct.unpack_from("<QQ", data, 0x10)
    memgraph_hdr = bytearray(data[:off])
    plist_bytes, tail = data[off:off + ln], data[off + ln:]
else:
    pos = data.rfind(b"DISKLOGS")
    plist_bytes, tail = (data[:pos], data[pos:]) if pos != -1 else (data, b"")

root = plistlib.loads(plist_bytes)
pgi = root["details"]["processGraphInfo"]
ss_ka = plistlib.loads(unwrap_blob(pgi["symbolStore"]))
ss_objs = ss_ka["$objects"]
sig_uid = ss_objs[1]["signature"].data
sig = ss_objs[sig_uid]["NS.data"]
_, _, _, _, _, owners = struct.unpack_from("<6I", sig, 0)
off = 24
for _ in range(owners):
    sc, sb = struct.unpack_from("<2I", sig, off + 0x30)
    off += 0x38 + sb + sc * 0x20
ss_objs[sig_uid]["NS.data"] = sig[:off]
pgi["symbolStore"] = wrap_blob(plistlib.dumps(ss_ka, fmt=plistlib.FMT_BINARY))
pgi.pop("regionSymbolNameRanges", None)
if "stackLogReader" in pgi:
    slr_ka = plistlib.loads(unwrap_blob(pgi["stackLogReader"]))
    if isinstance(slr_ka["$objects"][1], dict):
        slr_ka["$objects"][1].pop("functionNameRanges", None)
    pgi["stackLogReader"] = wrap_blob(plistlib.dumps(slr_ka, fmt=plistlib.FMT_BINARY))

out_plist = plistlib.dumps(root, fmt=plistlib.FMT_BINARY)
with open(dst, "wb") as f:
    if memgraph_hdr is not None:
        struct.pack_into("<QQ", memgraph_hdr, 0x10, len(memgraph_hdr), len(out_plist))
        f.write(memgraph_hdr)
        f.write(out_plist)
        f.write(tail)
    else:
        f.write(out_plist)
PY

  # Without --symbols: 0 symbols in dump-symbols
  if "$XMH" dump-symbols "$STRIPPED" | grep -q "0 symbols"; then
    pass "stripped memgraph: 0 embedded symbols confirmed"
  else
    fail "stripped memgraph: expected 0 embedded symbols"
  fi

  # With --symbols: xsymbols check resolves owners
  if "$XSYM" check "$STRIPPED" --symbols "$STORE" >"$TMP/check.out" 2>&1 \
    && grep -q " 0 unresolved)" "$TMP/check.out"; then
    pass "xsymbols check: resolves stripped memgraph via XSYM store"
  else
    fail "xsymbols check: failed to resolve stripped memgraph" "$(cat "$TMP/check.out")"
  fi

  # xmalloc_history --symbols & XTOOLS_SYMBOLS
  "$XMH" "$STRIPPED" -callTree -q >"$TMP/mh_nosym.out" 2>/dev/null
  "$XMH" "$STRIPPED" -callTree -q --symbols "$STORE" >"$TMP/mh_sym.out" 2>/dev/null
  XTOOLS_SYMBOLS="$STORE" "$XMH" "$STRIPPED" -callTree -q >"$TMP/mh_env.out" 2>/dev/null
  if cmp -s "$TMP/mh_sym.out" "$TMP/mh_env.out" && ! cmp -s "$TMP/mh_nosym.out" "$TMP/mh_sym.out"; then
    pass "xmalloc_history: --symbols and XTOOLS_SYMBOLS symbolicate stripped callTree"
  else
    fail "xmalloc_history: --symbols / XTOOLS_SYMBOLS mismatch"
  fi

  # xleaks --symbols (referenceTree resolves global __DATA/__DATA_CONST root symbols)
  "$XLEAKS" "$STRIPPED" --referenceTree >"$TMP/leaks_nosym.out" 2>/dev/null; lc1=$?
  "$XLEAKS" "$STRIPPED" --referenceTree --symbols "$STORE" >"$TMP/leaks_sym.out" 2>/dev/null; lc2=$?
  if [ "$lc1" = 0 ] && [ "$lc2" = 0 ] && ! cmp -s "$TMP/leaks_nosym.out" "$TMP/leaks_sym.out"; then
    pass "xleaks: --symbols symbolicates stripped referenceTree & globals"
  else
    fail "xleaks: --symbols did not enrich stripped output (rc $lc1/$lc2)"
  fi

  # xvmmap, xheap, xfootprint accept --symbols cleanly
  if "$XVMMAP" -summary --symbols "$STORE" "$STRIPPED" >/dev/null 2>&1 \
    && "$XHEAP" -q --symbols "$STORE" "$STRIPPED" >/dev/null 2>&1 \
    && "$XFP" --symbols "$STORE" "$STRIPPED" >/dev/null 2>&1; then
    pass "xvmmap + xheap + xfootprint: --symbols accepted cleanly"
  else
    fail "xvmmap + xheap + xfootprint: --symbols execution failed"
  fi

  # Optional loopback HTTP symbol server test (runs automatically when loopback sockets are permitted)
  if python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); s.listen(1); c=socket.create_connection(s.getsockname(),1); c.close(); s.close()' 2>/dev/null; then
    if python3 - "$STORE" "$STRIPPED" "$XSYM" "$XMH" "$TMP/http_cache" <<'PY'
import functools, http.server, os, subprocess, sys, threading
store, mg, xsym, xmh, cache = sys.argv[1:6]
class H(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a): pass
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(H, directory=store))
url = f"http://127.0.0.1:{srv.server_address[1]}"
threading.Thread(target=srv.serve_forever, daemon=True).start()
env = dict(os.environ, XTOOLS_CACHE_DIR=cache, XTOOLS_SYMBOLS=url)
out = subprocess.check_output([xsym, "check", mg], env=env, text=True)
assert " 0 unresolved)" in out, out
srv.shutdown()
# Verify offline cache hit after server shutdown!
out_cached = subprocess.check_output([xsym, "check", mg], env=env, text=True)
assert out == out_cached
PY
    then
      pass "http symbol server + offline disk cache"
    else
      fail "http symbol server + offline disk cache"
    fi
  else
    skip "http loopback server (network sandboxed)"
  fi
else
  skip "stripped memgraph & http tests (python3 unavailable)"
fi

# 5. Native C++ stripped Mach-O + .dSYM DWARF extraction test (macOS toolchain when present)
if [ "$(uname -s)" = "Darwin" ] && command -v clang++ >/dev/null 2>&1 && command -v dsymutil >/dev/null 2>&1; then
  cat >"$TMP/mini.cpp" <<'CPP'
namespace demo_ns {
__attribute__((noinline)) int compute_payload_bytes(int x) { return x * 64 + 7; }
}
int g_demo_anchor = 12345;
int main(int argc, char**) { return demo_ns::compute_payload_bytes(argc) + g_demo_anchor; }
CPP
  if clang++ -g -O1 -c "$TMP/mini.cpp" -o "$TMP/mini.o" \
    && clang++ "$TMP/mini.o" -o "$TMP/mini_bin" \
    && dsymutil "$TMP/mini_bin" -o "$TMP/mini_bin.dSYM" \
    && strip -x "$TMP/mini_bin" 2>/dev/null; then
    DSYM_STORE="$TMP/dsym_store"
    if "$XSYM" index "$TMP/mini_bin.dSYM" --out "$DSYM_STORE" >"$TMP/dsym_idx.out" 2>&1 \
      && "$XSYM" inspect "$TMP/mini_bin.dSYM" >"$TMP/dsym_insp.out" 2>&1 \
      && grep -q "symbols=" "$TMP/dsym_insp.out" \
      && [ -f "$DSYM_STORE/manifest.tsv" ]; then
      pass "dSYM DWARF + LC_SYMTAB indexing (clang++ + dsymutil + strip)"
    else
      fail "dSYM DWARF indexing" "$(cat "$TMP/dsym_idx.out")"
    fi
  else
    skip "dSYM compilation helper"
  fi
else
  skip "dSYM DWARF build test (macOS clang++/dsymutil unavailable)"
fi

echo
echo "== xsymbols summary: PASS=$PASS FAIL=$FAIL SKIP=$SKIP =="
[ "$FAIL" -eq 0 ]
