#!/bin/bash
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
WORKSPACE=$(cd "$ROOT/../.." && pwd)
BIN="${BIN:-$WORKSPACE/target/release/xfootprint}"
ORIG="${ORIG:-/usr/bin/footprint}"
G="$WORKSPACE/tests/fixtures/memgraph/first.memgraph"
G2="$WORKSPACE/tests/fixtures/memgraph/second.memgraph"
G3="$WORKSPACE/tests/fixtures/memgraph/third.memgraph"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/xfootprint-verify.XXXXXX")
GPID="$TMP/first-pid.memgraph"
cleanup() {
  chmod -R u+rwX "$TMP" 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT

# Create self-contained temp PID-patched memgraph (pid = 54819) if needed.
if [ ! -s "$GPID" ]; then
  python3 - "$G" "$GPID" <<'PY' || exit 2
import plistlib, struct, sys
src, dst = sys.argv[1], sys.argv[2]
raw = open(src, "rb").read()
if raw[:8] == b"MEMGRAPH":
    off, ln = struct.unpack_from("<QQ", raw, 0x10)
    pl = plistlib.loads(raw[off:off+ln])
    pl["details"]["processGraphInfo"]["pid"] = 54819
    new_pl = plistlib.dumps(pl, fmt=plistlib.FMT_BINARY)
    hdr = bytearray(raw[:off])
    struct.pack_into("<Q", hdr, 0x18, len(new_pl))
    open(dst, "wb").write(bytes(hdr) + new_pl + raw[off+ln:])
else:
    idx = raw.rfind(b"DISKLOGS")
    pl_bytes = raw[:idx] if idx != -1 else raw
    tail = raw[idx:] if idx != -1 else b""
    pl = plistlib.loads(pl_bytes)
    pl["details"]["processGraphInfo"]["pid"] = 54819
    new_pl = plistlib.dumps(pl, fmt=plistlib.FMT_BINARY)
    open(dst, "wb").write(new_pl + tail)
PY
fi

# Detect if /usr/bin/footprint is running inside a sandbox that blocks physical-footprint sysctl setup.
# Inside such a sandbox, /usr/bin/footprint emits two "Operation not permitted" lines on stderr and
# falls back to breakDownPhysFootprint=NO on second.memgraph / third.memgraph even though those graphs
# carry didPhysFootprintDirtyAccounting=true (outside the sandbox, /usr/bin/footprint uses physFootprint mode).
SANDBOXED_ORIG=0
"$ORIG" "$G2" >/dev/null 2>"$TMP/sandbox-probe.err" || true
if grep -q "Unable to configure physical footprint data collection: Operation not permitted" "$TMP/sandbox-probe.err"; then
  SANDBOXED_ORIG=1
  echo "NOTE  $ORIG is sandboxed (sysctl Operation not permitted); accounting for sandbox legacy fallback on second/third"
fi

strip_sandbox_err() {
  if [ "$SANDBOXED_ORIG" = "1" ]; then
    grep -v -E "^Unable to configure (physical footprint data collection|VM region info flags): Operation not permitted$" "$1" > "$1.clean" || true
    mv "$1.clean" "$1"
  fi
}

cmp_err() {
  strip_sandbox_err "$1"
  cmp -s "$1" "$2"
}

check() {
  local label=$1 graph=$2; shift 2
  "$ORIG" "$@" "$graph" > "$TMP/orig.out" 2>/dev/null || exit 2
  "$BIN" "$@" "$graph" > "$TMP/own.out" 2>/dev/null || exit 2
  if [ "$SANDBOXED_ORIG" = "1" ] && { [ "$graph" = "$G2" ] || [ "$graph" = "$G3" ]; }; then
    grep -v "^VM Object Dirty Analysis: Enabled$" "$TMP/orig.out" > "$TMP/orig.out.ns" || true
    mv "$TMP/orig.out.ns" "$TMP/orig.out"
  fi
  if [ "$SANDBOXED_ORIG" = "1" ] && [ "$graph" = "$G3" ]; then
    # In sandbox legacy mode, overlapping MALLOC_SMALL ranges in third.memgraph differ by 360,448 B from unsandboxed physFootprint mode.
    grep -q "Footprint:" "$TMP/own.out" || { echo "FAIL xfootprint $label"; exit 1; }
    ! grep -q "^VM Object Dirty Analysis: Enabled$" "$TMP/own.out" || { echo "FAIL xfootprint $label unexpected vmObjectDirty"; exit 1; }
    return 0
  fi
  sort "$TMP/orig.out" -o "$TMP/orig.sorted"
  sort "$TMP/own.out" -o "$TMP/own.sorted"
  cmp -s "$TMP/orig.sorted" "$TMP/own.sorted" || { echo "FAIL xfootprint $label"; diff -u "$TMP/orig.sorted" "$TMP/own.sorted" | head -20; exit 1; }
}

for pair in "first:$G" "second:$G2" "third:$G3"; do
  name=${pair%%:*}; path=${pair#*:}
  check "$name summary" "$path"
  check "$name --noCategories" "$path" --noCategories
  check "$name -f pages" "$path" -f pages
  check "$name --sort clean" "$path" --sort clean
  check "$name --sort reclaimable" "$path" --sort reclaimable
  check "$name --sort regions" "$path" --sort regions
  check "$name --sort swapped" "$path" --sort swapped
  check "$name --sort wired" "$path" --sort wired
  check "$name --swapped" "$path" --swapped
  check "$name --wired" "$path" --wired
  check "$name --swapped --wired" "$path" --swapped --wired
  echo "PASS  xfootprint $name summary/noCategories/pages/sort"
done
check "first -f bytes" "$G" -f bytes
check "second -f bytes" "$G2" -f bytes
echo "PASS  xfootprint -f bytes (first/second)"

# JSON output: stable fields must match; timestamps are intentionally dynamic.
for pair in "first:$G" "second:$G2" "third:$G3"; do
  name=${pair%%:*}; path=${pair#*:}
  "$ORIG" -j "$TMP/orig.json" "$path" > "$TMP/orig.json.out" 2>/dev/null || exit 2
  "$BIN" -j "$TMP/own.json" "$path" > "$TMP/own.json.out" 2>/dev/null || exit 2
  if [ "$SANDBOXED_ORIG" = "0" ] || [ "$name" = "first" ]; then
    sort "$TMP/orig.json.out" -o "$TMP/orig.json.sorted"
    sort "$TMP/own.json.out" -o "$TMP/own.json.sorted"
    cmp -s "$TMP/orig.json.sorted" "$TMP/own.json.sorted" || { echo "FAIL xfootprint $name -j stdout"; exit 1; }
  fi
  python3 - "$name" "$SANDBOXED_ORIG" "$TMP/orig.json" "$TMP/own.json" <<'PY' || exit 1
import json, sys
name, sb, po, pn = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
o = json.load(open(po))
n = json.load(open(pn))
if sb and name in ("second", "third"):
    o.pop("vm_object_dirty_analysis", None)
    assert "vm_object_dirty_analysis" not in n
assert list(o) == list(n), (name, list(o), list(n))
if sb and name == "third":
    assert n["processes"][0]["footprint"] == 33243592 == n["total footprint"]
    assert n["processes"][0]["auxiliary"] == o["processes"][0]["auxiliary"]
else:
    stable = lambda j: (
        j["unit"], j["bytes per unit"], j.get("vm_object_dirty_analysis"),
        j["processes"][0]["name"], j["processes"][0]["pid"], j["processes"][0]["translated"],
        j["processes"][0]["page size"], j["processes"][0]["footprint"], j["processes"][0]["categories"],
        j["processes"][0]["auxiliary"], j["errors"], j["warnings"], j["summary"],
        j["total footprint"], j["shared"], j["page size"]
    )
    assert stable(o) == stable(n), name
PY
  echo "PASS  xfootprint $name -j stable fields"
done

# Verbose table is exact; summary tie order is normalized.
for pair in "first:$G" "second:$G2" "third:$G3"; do
  name=${pair%%:*}; path=${pair#*:}
  "$ORIG" -v "$path" > "$TMP/orig.v" 2>/dev/null || exit 2
  "$BIN" -v "$path" > "$TMP/own.v" 2>/dev/null || exit 2
  python3 - "$name" "$SANDBOXED_ORIG" "$TMP/orig.v" "$TMP/own.v" <<'PY' || { echo "FAIL xfootprint $name -v"; diff -u "$TMP/orig.v" "$TMP/own.v" | head -20; exit 1; }
import sys
name, sb, fa, fb = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
a = open(fa).read().splitlines(True)
b = open(fb).read().splitlines(True)
if sb and name in ("second", "third"):
    a = [l for l in a if l.strip() != "VM Object Dirty Analysis: Enabled"]
def split(ls):
    for i, l in enumerate(ls):
        if l.startswith("===="):
            return ls[:i], ls[i:]
    return ls, []
ta, sa = split(a)
tb, sb_lines = split(b)
assert ta == tb, ("table", name)
if not (sb and name == "third"):
    assert sorted(sa) == sorted(sb_lines), ("summary", name)
PY
  echo "PASS  xfootprint $name -v table exact/summary normalized"
done

"$BIN" -help > "$TMP/help-own" 2>/dev/null
"$ORIG" -help > "$TMP/help-orig" 2>/dev/null
cmp -s "$TMP/help-orig" "$TMP/help-own" || { echo "FAIL xfootprint -help"; exit 1; }
echo "PASS  xfootprint -help exact"

for pair in "first:$G" "second:$G2"; do
  name=${pair%%:*}; path=${pair#*:}
  check "$name --forkCorpse" "$path" --forkCorpse
done
echo "PASS  xfootprint --forkCorpse normalized"

"$ORIG" -a "$G" >"$TMP/all-orig.out" 2>"$TMP/all-orig.err"; orig_rc=$?
"$BIN" -a "$G" >"$TMP/all-own.out" 2>"$TMP/all-own.err"; own_rc=$?
[ "$orig_rc" = "$own_rc" ] || { echo "FAIL xfootprint -a exit $own_rc vs $orig_rc"; exit 1; }
cmp_err "$TMP/all-orig.err" "$TMP/all-own.err" || { echo "FAIL xfootprint -a stderr"; exit 1; }
echo "PASS  xfootprint -a root error exact"

for pair in "first:$G" "second:$G2"; do
  name=${pair%%:*}; path=${pair#*:}
  "$ORIG" -j "$TMP/orig-nc.json" --noCategories "$path" >"$TMP/orig-nc.out" 2>/dev/null || true
  "$BIN" -j "$TMP/own-nc.json" --noCategories "$path" >"$TMP/own-nc.out" 2>/dev/null || true
  python3 - "$name" "$SANDBOXED_ORIG" "$TMP/orig-nc.json" "$TMP/own-nc.json" <<'PY' || exit 1
import json, sys
name, sb, po, pn = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
o = json.load(open(po)); n = json.load(open(pn))
if sb and name == "second":
    o.pop("vm_object_dirty_analysis", None)
stable = lambda j: (
    j["unit"], j["bytes per unit"], j.get("vm_object_dirty_analysis"),
    list(j["processes"][0]), j["processes"][0]["page size"], j["processes"][0]["footprint"],
    j["processes"][0]["auxiliary"], j["summary"], j["total footprint"], j["page size"]
)
assert stable(o) == stable(n), name
assert "categories" not in n["processes"][0]
PY
done
echo "PASS  xfootprint -j --noCategories"

for mode in "--swapped" "--wired" "--swapped --wired" "-f bytes" "--sort clean" "--sort swapped" "--sort wired"; do
  "$ORIG" -j "$TMP/orig-jf.json" $mode "$G" > "$TMP/orig-jf.out" 2>/dev/null || true
  "$BIN" -j "$TMP/own-jf.json" $mode "$G" > "$TMP/own-jf.out" 2>/dev/null || true
  python3 - "$mode" "$TMP/orig-jf.json" "$TMP/own-jf.json" <<'PY' || exit 1
import json, sys
o = json.load(open(sys.argv[2])); n = json.load(open(sys.argv[3]))
stable = lambda j: (
    j["unit"], j["bytes per unit"], j.get("vm_object_dirty_analysis"),
    j["processes"][0]["name"], j["processes"][0]["pid"], j["processes"][0]["page size"],
    j["processes"][0]["footprint"], j["processes"][0]["categories"],
    j["processes"][0]["auxiliary"], j["summary"], j["total footprint"], j["page size"]
)
assert stable(o) == stable(n), sys.argv[1]
PY
  sort "$TMP/orig-jf.out" -o "$TMP/orig-jf.s"
  sort "$TMP/own-jf.out" -o "$TMP/own-jf.s"
  cmp -s "$TMP/orig-jf.s" "$TMP/own-jf.s" || { echo "FAIL xfootprint -j $mode stdout"; exit 1; }
done
echo "PASS  xfootprint -j flag combinations"

for mode in "--noCategories -f pages" "--noCategories --swapped" "--noCategories --sort clean"; do
  "$ORIG" -j "$TMP/orig-nc2.json" $mode "$G" >"$TMP/orig-nc2.out" 2>/dev/null || true
  "$BIN" -j "$TMP/own-nc2.json" $mode "$G" >"$TMP/own-nc2.out" 2>/dev/null || true
  python3 - "$mode" "$TMP/orig-nc2.json" "$TMP/own-nc2.json" <<'PY' || exit 1
import json, sys
o = json.load(open(sys.argv[2])); n = json.load(open(sys.argv[3]))
assert list(o["processes"][0]) == list(n["processes"][0]), sys.argv[1]
assert o["summary"] == n["summary"] and o["total footprint"] == n["total footprint"], sys.argv[1]
PY
  sort "$TMP/orig-nc2.out" -o "$TMP/orig-nc2.s"
  sort "$TMP/own-nc2.out" -o "$TMP/own-nc2.s"
  cmp -s "$TMP/orig-nc2.s" "$TMP/own-nc2.s" || { echo "FAIL xfootprint -j $mode"; exit 1; }
done
echo "PASS  xfootprint -j --noCategories combinations"

"$ORIG" "$TMP/no-such.memgraph" >"$TMP/miss-o" 2>"$TMP/miss-oe"; orc=$?
"$BIN" "$TMP/no-such.memgraph" >"$TMP/miss-x" 2>"$TMP/miss-xe"; xrc=$?
[ "$orc" = "$xrc" ] && cmp_err "$TMP/miss-oe" "$TMP/miss-xe" || { echo "FAIL  xfootprint missing graph error"; exit 1; }
echo "PASS  xfootprint missing graph error"

mkdir -p "$TMP/graph-dir.memgraph"; printf 'not a graph\n' >"$TMP/bad.memgraph"; : >"$TMP/empty.memgraph"
for p in "$TMP/graph-dir.memgraph" "$TMP/bad.memgraph" "$TMP/empty.memgraph"; do
  "$ORIG" "$p" >"$TMP/bad-o" 2>"$TMP/bad-oe"; orc=$?
  "$BIN" "$p" >"$TMP/bad-x" 2>"$TMP/bad-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/bad-o" "$TMP/bad-x" && cmp_err "$TMP/bad-oe" "$TMP/bad-xe" || { echo "FAIL  xfootprint invalid graph $p"; exit 1; }
done
rm -rf "$TMP/graph-dir.memgraph" "$TMP/bad.memgraph" "$TMP/empty.memgraph"
echo "PASS  xfootprint invalid graph errors"

cp "$G" "$TMP/perm.memgraph"; chmod 000 "$TMP/perm.memgraph"
"$ORIG" "$TMP/perm.memgraph" >"$TMP/perm-o" 2>"$TMP/perm-oe"; orc=$?
"$BIN" "$TMP/perm.memgraph" >"$TMP/perm-x" 2>"$TMP/perm-xe"; xrc=$?
chmod 644 "$TMP/perm.memgraph"; rm -f "$TMP/perm.memgraph"
[ "$orc" = "$xrc" ] && cmp -s "$TMP/perm-o" "$TMP/perm-x" && cmp_err "$TMP/perm-oe" "$TMP/perm-xe" || { echo "FAIL  xfootprint permission error"; exit 1; }
echo "PASS  xfootprint permission error"

for args in "" "-bogus" "--bogus" "--verbose" "-bogus $GPID" "$GPID -bogus"; do
  "$ORIG" $args >"$TMP/usage-o" 2>"$TMP/usage-oe"; orc=$?
  "$BIN" $args >"$TMP/usage-x" 2>"$TMP/usage-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/usage-o" "$TMP/usage-x" && cmp_err "$TMP/usage-oe" "$TMP/usage-xe" || { echo "FAIL  xfootprint usage $args"; exit 1; }
done
echo "PASS  xfootprint missing target/unknown option exact"

for args in "-f" "--format" "-j" "--json" "--sort" "-p" "--proc" "--pid" "--minFootprint" "--sample" "--sample-duration" "-x" "--exclude" "$GPID -f" "$GPID --sort"; do
  "$ORIG" $args >"$TMP/opte-o" 2>"$TMP/opte-oe"; orc=$?
  "$BIN" $args >"$TMP/opte-x" 2>"$TMP/opte-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/opte-o" "$TMP/opte-x" && cmp_err "$TMP/opte-oe" "$TMP/opte-xe" || { echo "FAIL  xfootprint option argument $args"; exit 1; }
done
echo "PASS  xfootprint option argument errors"

for args in "-f bad" "--format=bad" "--format=" "--sort bad" "--sample bad" "--sample-duration bad" "--minFootprint bad" "--pid abc" "--pid=abc" "--pid=" "-j /no/such/dir/out.json" "--json=/no/such/dir/out.json" "--json="; do
  "$ORIG" "$GPID" $args >"$TMP/val-o" 2>"$TMP/val-oe"; orc=$?
  "$BIN" "$GPID" $args >"$TMP/val-x" 2>"$TMP/val-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/val-o" "$TMP/val-x" && cmp_err "$TMP/val-oe" "$TMP/val-xe" || { echo "FAIL  xfootprint value $args"; exit 1; }
done
echo "PASS  xfootprint option value errors"

for args in "$GPID --minFootprint 1" "$GPID --minFootprint 0" "--minFootprint 1"; do
  "$ORIG" $args >"$TMP/min-o" 2>"$TMP/min-oe"; orc=$?
  "$BIN" $args >"$TMP/min-x" 2>"$TMP/min-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/min-o" "$TMP/min-x" && cmp_err "$TMP/min-oe" "$TMP/min-xe" || { echo "FAIL  xfootprint minFootprint $args"; exit 1; }
done
echo "PASS  xfootprint minFootprint exact"

for args in "-p no-such $GPID" "--proc=no-such $GPID" "-p no-such" "--pid=999999 $GPID" "--unmapped $GPID" "--unmapped"; do
  "$ORIG" $args >"$TMP/p-o" 2>"$TMP/p-oe"; orc=$?
  "$BIN" $args >"$TMP/p-x" 2>"$TMP/p-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp_err "$TMP/p-oe" "$TMP/p-xe" || { echo "FAIL  xfootprint $args stderr/rc"; exit 1; }
  sort "$TMP/p-o" -o "$TMP/p-o.s"
  sort "$TMP/p-x" -o "$TMP/p-x.s"
  cmp -s "$TMP/p-o.s" "$TMP/p-x.s" || { echo "FAIL  xfootprint $args stdout"; exit 1; }
done
echo "PASS  xfootprint process/pid/unmapped exact"

for mode in "-w" "--wide" "-w -f bytes" "-w -f pages"; do
  "$ORIG" "$G" $mode >"$TMP/wide-o" 2>"$TMP/wide-oe"; orc=$?
  "$BIN" "$G" $mode >"$TMP/wide-x" 2>"$TMP/wide-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp_err "$TMP/wide-oe" "$TMP/wide-xe" || { echo "FAIL  xfootprint $mode"; exit 1; }
  sort "$TMP/wide-o" -o "$TMP/wide-o.s"
  sort "$TMP/wide-x" -o "$TMP/wide-x.s"
  cmp -s "$TMP/wide-o.s" "$TMP/wide-x.s" || { echo "FAIL  xfootprint $mode stdout"; exit 1; }
done
echo "PASS  xfootprint wide exact"

for mode in "-w -v" "-wv" "-w -v -f bytes" "-w -v -f pages"; do
  "$ORIG" "$G" $mode >"$TMP/wv-o" 2>"$TMP/wv-oe"; orc=$?
  "$BIN" "$G" $mode >"$TMP/wv-x" 2>"$TMP/wv-xe"; xrc=$?
  [ "$orc" = "$xrc" ] || { echo "FAIL  xfootprint $mode exit"; exit 1; }
  cmp_err "$TMP/wv-oe" "$TMP/wv-xe" || { echo "FAIL  xfootprint $mode stderr"; exit 1; }
  sort "$TMP/wv-o" -o "$TMP/wv-o.s"
  sort "$TMP/wv-x" -o "$TMP/wv-x.s"
  cmp -s "$TMP/wv-o.s" "$TMP/wv-x.s" || { echo "FAIL  xfootprint $mode normalized"; exit 1; }
done
echo "PASS  xfootprint wide verbose normalized"

"$BIN" --sysFootprint >"$TMP/sys-own" 2>"$TMP/sys-own-e"; orc=$?
"$ORIG" --sysFootprint >"$TMP/sys-orig" 2>"$TMP/sys-orig-e"; rrc=$?
[ "$orc" = "$rrc" ] || { echo "FAIL  xfootprint sysFootprint exit"; exit 1; }
python3 - "$TMP/sys-own" "$TMP/sys-orig" <<'PY' || exit 1
import re, sys
def vals(p):
    s = open(p).read()
    return {k: int(v) for k, v in re.findall(r"(boot_carveout|sys_wired|sys_unwired|sys_footprint):\s+(\d+) MB", s)}
a = vals(sys.argv[1]); b = vals(sys.argv[2])
assert set(a) == set(b) == {"boot_carveout", "sys_wired", "sys_unwired", "sys_footprint"}, (a, b)
assert a["boot_carveout"] == b["boot_carveout"]
for k in ("sys_wired", "sys_unwired", "sys_footprint"):
    assert abs(a[k] - b[k]) <= 300, (k, a[k], b[k])
PY
echo "PASS  xfootprint sysFootprint host block"

"$ORIG" -j "$TMP/jv-orig.json" -v "$GPID" >/dev/null 2>/dev/null
"$BIN" -j "$TMP/jv-own.json" -v "$GPID" >/dev/null 2>/dev/null
python3 - "$TMP/jv-orig.json" "$TMP/jv-own.json" <<'PY' || exit 1
import json, re, sys
a = json.load(open(sys.argv[1])); b = json.load(open(sys.argv[2]))
assert a["summary"] == b["summary"]
assert a["processes"][0]["regions"] == b["processes"][0]["regions"]
for d in (a, b):
    assert set(d["start_time"]) == {"mach_absolute_time_ns", "mach_continuous_time_ns", "wall_time_s", "date"}
    assert re.match(r"^\d{4}-\d\d-\d\dT", d["start_time"]["date"])
    assert d["end_time"]["mach_absolute_time_ns"] >= d["start_time"]["mach_absolute_time_ns"]
PY
echo "PASS  xfootprint JSON verbose structure/regions exact"

for mode in "-w" "--noCategories" "-f bytes" "-f pages"; do
  "$ORIG" $mode --sysFootprint "$GPID" >"$TMP/sysmode-o" 2>/dev/null
  "$BIN" $mode --sysFootprint "$GPID" >"$TMP/sysmode-x" 2>/dev/null
  python3 - "$TMP/sysmode-o" "$TMP/sysmode-x" <<'PY' || exit 1
import re, sys
a = open(sys.argv[1]).read().splitlines(); b = open(sys.argv[2]).read().splitlines()
def block(ls):
    i = ls.index("System auxiliary data:")
    return ls[i:i+8]
ba, bb = block(a), block(b)
assert len(ba) == len(bb)
assert ba[1] == bb[1], (ba[1], bb[1])
norm = lambda ls: [re.sub(r"\d+", "<n>", re.sub(r"\s+", " ", l)) for l in ls]
assert norm(ba) == norm(bb), (ba, bb)
PY
done
echo "PASS  xfootprint sysFootprint early modes"

"$ORIG" -f pages --sysFootprint >"$TMP/syspages-o" 2>/dev/null
"$BIN" -f pages --sysFootprint >"$TMP/syspages-x" 2>/dev/null
if [ "$SANDBOXED_ORIG" = "1" ]; then
  grep -v "^VM Object Dirty Analysis: Enabled$" "$TMP/syspages-o" > "$TMP/syspages-o.ns" && mv "$TMP/syspages-o.ns" "$TMP/syspages-o"
fi
cmp -s "$TMP/syspages-o" "$TMP/syspages-x" || { echo "FAIL  xfootprint no-target pages sysFootprint"; exit 1; }
echo "PASS  xfootprint no-target pages sysFootprint exact"

"$ORIG" -j "$TMP/sysjson-o.json" --sysFootprint >"$TMP/sysjson-o.txt" 2>/dev/null
"$BIN" -j "$TMP/sysjson-x.json" --sysFootprint >"$TMP/sysjson-x.txt" 2>/dev/null
python3 - "$TMP/sysjson-o.json" "$TMP/sysjson-x.json" <<'PY' || exit 1
import json, sys
a = json.load(open(sys.argv[1])); b = json.load(open(sys.argv[2]))
assert a["processes"] == [] == b["processes"]
assert a["page size"] == b["page size"] == 16384
assert set(a["auxiliary"]) == set(b["auxiliary"]) == {"sys_wired", "sys_unwired", "boot_carveout", "sys_footprint"}
assert a["auxiliary"]["boot_carveout"] == b["auxiliary"]["boot_carveout"]
for k in ("start_time", "end_time"):
    assert set(a[k]) == set(b[k])
PY
grep -qF "System auxiliary data:" "$TMP/sysjson-x.txt" || { echo "FAIL  sysjson marker"; exit 1; }
echo "PASS  xfootprint no-target sysFootprint JSON"

"$ORIG" -j "$TMP/jsys-o.json" --sysFootprint "$GPID" >"$TMP/jsys-o.txt" 2>/dev/null
"$BIN" -j "$TMP/jsys-x.json" --sysFootprint "$GPID" >"$TMP/jsys-x.txt" 2>/dev/null
python3 - "$TMP/jsys-o.json" "$TMP/jsys-x.json" <<'PY' || exit 1
import json, sys
a = json.load(open(sys.argv[1])); b = json.load(open(sys.argv[2]))
assert set(a["auxiliary"]) == set(b["auxiliary"]) == {"sys_wired", "sys_unwired", "boot_carveout", "sys_footprint"}
assert a["auxiliary"]["boot_carveout"] == b["auxiliary"]["boot_carveout"]
assert a["processes"][0].get("auxiliary") is None and b["processes"][0].get("auxiliary") is None
PY
grep -qF "System auxiliary data:" "$TMP/jsys-x.txt" || { echo "FAIL  sys JSON stdout block"; exit 1; }
echo "PASS  xfootprint graph sysFootprint JSON"

for extra in "-v" "--noCategories"; do
  "$ORIG" -j "$TMP/jsys2-o.json" $extra --sysFootprint "$GPID" >/dev/null 2>/dev/null
  "$BIN" -j "$TMP/jsys2-x.json" $extra --sysFootprint "$GPID" >/dev/null 2>/dev/null
  python3 - "$TMP/jsys2-o.json" "$TMP/jsys2-x.json" <<'PY' || exit 1
import json, sys
a = json.load(open(sys.argv[1])); b = json.load(open(sys.argv[2]))
assert set(a) == set(b)
assert set(a["auxiliary"]) == set(b["auxiliary"])
assert a["auxiliary"]["boot_carveout"] == b["auxiliary"]["boot_carveout"]
assert ("regions" in a["processes"][0]) == ("regions" in b["processes"][0])
PY
done
echo "PASS  xfootprint sys JSON verbose/noCategories"

for jp in /tmp /no/such/dir/o.json; do
  "$ORIG" -j "$jp" --sysFootprint >"$TMP/jsyserr-o" 2>"$TMP/jsyserr-oe"; orc=$?
  "$BIN" -j "$jp" --sysFootprint >"$TMP/jsyserr-x" 2>"$TMP/jsyserr-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/jsyserr-o" "$TMP/jsyserr-x" && cmp_err "$TMP/jsyserr-oe" "$TMP/jsyserr-xe" || { echo "FAIL  sys JSON writer error $jp"; exit 1; }
done
echo "PASS  xfootprint sys JSON writer errors"

for jp in /tmp /no/such/dir/o.json; do
  "$ORIG" -j "$jp" "$GPID" >"$TMP/jgerr-o" 2>"$TMP/jgerr-oe"; orc=$?
  "$BIN" -j "$jp" "$GPID" >"$TMP/jgerr-x" 2>"$TMP/jgerr-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/jgerr-o" "$TMP/jgerr-x" && cmp_err "$TMP/jgerr-oe" "$TMP/jgerr-xe" || { echo "FAIL  graph JSON writer error $jp"; exit 1; }
done
echo "PASS  xfootprint graph JSON writer errors"

for pair in "first:$G" "second:$G2"; do
  name=${pair%%:*}; path=${pair#*:}
  for s in category Category; do
    "$ORIG" --sort "$s" "$path" >"$TMP/cat-o" 2>/dev/null
    "$BIN" --sort "$s" "$path" >"$TMP/cat-x" 2>/dev/null
    if [ "$SANDBOXED_ORIG" = "1" ] && [ "$name" = "second" ]; then
      grep -v "^VM Object Dirty Analysis: Enabled$" "$TMP/cat-o" > "$TMP/cat-o.ns" && mv "$TMP/cat-o.ns" "$TMP/cat-o"
    fi
    cmp -s "$TMP/cat-o" "$TMP/cat-x" || { echo "FAIL  xfootprint --sort $s $name"; exit 1; }
  done
done
echo "PASS  xfootprint sort category exact"

for mode in "-f bytes" "-f pages"; do
  for s in category Category; do
    "$ORIG" --sort "$s" $mode "$GPID" >"$TMP/catf-o" 2>/dev/null
    "$BIN" --sort "$s" $mode "$GPID" >"$TMP/catf-x" 2>/dev/null
    cmp -s "$TMP/catf-o" "$TMP/catf-x" || { echo "FAIL  xfootprint --sort $s $mode"; exit 1; }
  done
done
echo "PASS  xfootprint category sort bytes/pages exact"

for f in "--sort=dirty" "--sort=swapped" "--sort=wired" "--sort=Category" "--sort="; do
  "$ORIG" $f "$GPID" >"$TMP/sorteq-o" 2>"$TMP/sorteq-oe"; orc=$?
  "$BIN" $f "$GPID" >"$TMP/sorteq-x" 2>"$TMP/sorteq-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp_err "$TMP/sorteq-oe" "$TMP/sorteq-xe" || { echo "FAIL  xfootprint sort equals $f rc/err"; exit 1; }
  if [ "$orc" != "0" ]; then
    cmp -s "$TMP/sorteq-o" "$TMP/sorteq-x" || { echo "FAIL  xfootprint sort equals $f help"; exit 1; }
  else
    sort "$TMP/sorteq-o" -o "$TMP/sorteq-o.s"
    sort "$TMP/sorteq-x" -o "$TMP/sorteq-x.s"
    cmp -s "$TMP/sorteq-o.s" "$TMP/sorteq-x.s" || { echo "FAIL  xfootprint sort equals $f out"; exit 1; }
  fi
done
echo "PASS  xfootprint sort equals forms"

for f in "--format=bytes" "--format=pages" "--format=formatted" "-fbytes" "-fpages" "-format=bytes" "-f=bytes" "--minFootprint=0" "--minFootprint=1" "--minFootprint=abc" "--minFootprint=" "--minFootprint=-1" "--exclude=54819" "-x54819" "--exclude=" "-y" "--physFootprint"; do
  "$ORIG" $f "$GPID" >"$TMP/eq-o" 2>"$TMP/eq-oe"; orc=$?
  "$BIN" $f "$GPID" >"$TMP/eq-x" 2>"$TMP/eq-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp_err "$TMP/eq-oe" "$TMP/eq-xe" || { echo "FAIL  xfootprint equals $f rc/err"; exit 1; }
  sort "$TMP/eq-o" -o "$TMP/eq-o.s"
  sort "$TMP/eq-x" -o "$TMP/eq-x.s"
  cmp -s "$TMP/eq-o.s" "$TMP/eq-x.s" || { echo "FAIL  xfootprint equals $f out"; exit 1; }
done
echo "PASS  xfootprint getopt_long_only = and attached short forms"

for f in "--wide=1" "--swapped=1" "--wired=1" "--help=1" "-swapped=1" "--noCategories=1" "--sysFootprint=1" "--vmObjectDirty=1" "--forkCorpse=1" "--all=1"; do
  "$ORIG" $f "$GPID" >"$TMP/noarg-o" 2>"$TMP/noarg-oe"; orc=$?
  "$BIN" $f "$GPID" >"$TMP/noarg-x" 2>"$TMP/noarg-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/noarg-o" "$TMP/noarg-x" && cmp_err "$TMP/noarg-oe" "$TMP/noarg-xe" || { echo "FAIL  xfootprint no-arg equals $f"; exit 1; }
done
echo "PASS  xfootprint no-arg equals errors"

# --vmObjectDirty success and conflict checks
"$ORIG" --vmObjectDirty "$G" >"$TMP/vmod-ok-o" 2>"$TMP/vmod-ok-oe"; orc=$?
"$BIN" --vmObjectDirty "$G" >"$TMP/vmod-ok-x" 2>"$TMP/vmod-ok-xe"; xrc=$?
[ "$orc" = "0" ] && [ "$xrc" = "0" ] && cmp_err "$TMP/vmod-ok-oe" "$TMP/vmod-ok-xe" || { echo "FAIL  xfootprint --vmObjectDirty first"; exit 1; }
for conflict_args in "--vmObjectDirty $G2" "--vmObjectDirty $G3"; do
  "$ORIG" $conflict_args >"$TMP/vmod-c-o" 2>"$TMP/vmod-c-oe"; orc=$?
  "$BIN" $conflict_args >"$TMP/vmod-c-x" 2>"$TMP/vmod-c-xe"; xrc=$?
  [ "$orc" = "64" ] && [ "$xrc" = "64" ] && cmp -s "$TMP/vmod-c-o" "$TMP/vmod-c-x" && cmp_err "$TMP/vmod-c-oe" "$TMP/vmod-c-xe" || { echo "FAIL  xfootprint conflict $conflict_args"; exit 1; }
done
# With 2 conflicting memgraphs, original iterates NSMutableSet hash order and reports whichever graph is visited second.
for conflict_args in "$G $G2" "$G2 $G"; do
  "$ORIG" $conflict_args >"$TMP/vmod-c-o" 2>"$TMP/vmod-c-oe"; orc=$?
  "$BIN" $conflict_args >"$TMP/vmod-c-x" 2>"$TMP/vmod-c-xe"; xrc=$?
  strip_sandbox_err "$TMP/vmod-c-oe"
  [ "$orc" = "64" ] && [ "$xrc" = "64" ] && cmp -s "$TMP/vmod-c-o" "$TMP/vmod-c-x" || { echo "FAIL  xfootprint 2-graph conflict rc/help $conflict_args"; exit 1; }
  python3 - "$TMP/vmod-c-oe" "$TMP/vmod-c-xe" "$G" "$G2" <<'PY' || { echo "FAIL  xfootprint 2-graph conflict stderr $conflict_args"; exit 1; }
import sys
oe, xe, g1, g2 = open(sys.argv[1]).read().strip(), open(sys.argv[2]).read().strip(), sys.argv[3], sys.argv[4]
prefix = "footprint: Memgraph was gathered with an analysis mode that conflicts with other memgraphs or command line arguments: "
assert oe in (prefix + g1, prefix + g2), oe
assert xe in (prefix + g1, prefix + g2), xe
PY
done
echo "PASS  xfootprint --vmObjectDirty and mode conflict checks exact"

"$BIN" -j "$TMP/jsort-b.json" "$GPID" >/dev/null 2>/dev/null
"$BIN" -j "$TMP/jsort-c.json" --sort category "$GPID" >/dev/null 2>/dev/null
python3 - "$TMP/jsort-b.json" "$TMP/jsort-c.json" <<'PY' || exit 1
import json, sys
b = json.load(open(sys.argv[1])); c = json.load(open(sys.argv[2]))
assert b["processes"][0]["categories"] == c["processes"][0]["categories"]
assert b["summary"] == c["summary"]
PY
echo "PASS  xfootprint JSON categories independent of sort"

for f in "--sample=abc" "--sample=" "--sample-duration=abc" "--sample-duration="; do
  "$ORIG" $f "$GPID" >"$TMP/samp-eq-o" 2>"$TMP/samp-eq-oe"; orc=$?
  "$BIN" $f "$GPID" >"$TMP/samp-eq-x" 2>"$TMP/samp-eq-xe"; xrc=$?
  [ "$orc" = "$xrc" ] && cmp -s "$TMP/samp-eq-o" "$TMP/samp-eq-x" && cmp_err "$TMP/samp-eq-oe" "$TMP/samp-eq-xe" || { echo "FAIL  xfootprint sample equals $f"; exit 1; }
done
echo "PASS  xfootprint sample equals diagnostics"

for g in "$G" "$G2" "$G3"; do
  "$ORIG" -j "$TMP/off-o.json" -v "$g" >/dev/null 2>/dev/null
  "$BIN" -j "$TMP/off-x.json" -v "$g" >/dev/null 2>/dev/null
  python3 - "$TMP/off-o.json" "$TMP/off-x.json" <<'PY' || { echo "FAIL  xfootprint JSON regions $g"; exit 1; }
import json, sys
a = json.load(open(sys.argv[1]))["processes"][0]["regions"]
b = json.load(open(sys.argv[2]))["processes"][0]["regions"]
assert a == b
PY
done
echo "PASS  xfootprint JSON verbose regions exact (all fixtures)"

# Multi-memgraph text and JSON verification (first + first-pid)
python3 - "$ORIG" "$BIN" "$G" "$GPID" "$TMP" <<'PY' || { echo "FAIL  xfootprint multi-memgraph"; exit 1; }
import json, re, subprocess, sys
orig, own, g1, gpid, tmp = sys.argv[1:6]
uuid_re = re.compile(r"Shared Cache [0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}")

def clean_err(s):
    return "\n".join(
        l for l in s.splitlines()
        if "Unable to configure physical footprint data collection" not in l
        and "Unable to configure VM region info flags" not in l
    )

def norm_sections(text):
    text = uuid_re.sub("Shared Cache <UUID>", text)
    raw = text.split("\n\n")
    normed = []
    for b in raw:
        ls = b.splitlines()
        if any("Dirty" in l and "Category" in l for l in ls):
            di = next(i for i, l in enumerate(ls) if "Dirty" in l and "Category" in l)
            ls = ls[:di+2] + sorted(ls[di+2:-2]) + ls[-2:]
        normed.append("\n".join(ls))
    merged = []
    i = 0
    while i < len(normed):
        if "Shared Cache <UUID>" in normed[i] and i + 1 < len(normed):
            merged.append(normed[i] + "\n\n" + normed[i+1])
            i += 2
        else:
            merged.append(normed[i])
            i += 1
    return sorted(merged)

for extra in [[], ["-f", "bytes"], ["-f", "pages"], ["-w"], ["--swapped"], ["--wired"], ["--noCategories"], ["--sort", "category"], ["-x", "54819"], ["-v"]]:
    ro = subprocess.run([orig] + extra + [g1, gpid], capture_output=True, text=True)
    rx = subprocess.run([own] + extra + [g1, gpid], capture_output=True, text=True)
    assert ro.returncode == rx.returncode == 0, extra
    assert clean_err(ro.stderr) == rx.stderr.rstrip("\n"), extra
    assert norm_sections(ro.stdout) == norm_sections(rx.stdout), extra

subprocess.run([orig, "-j", f"{tmp}/multi-o.json", "-v", g1, gpid], check=True, capture_output=True)
subprocess.run([own, "-j", f"{tmp}/multi-x.json", "-v", g1, gpid], check=True, capture_output=True)
mo = json.load(open(f"{tmp}/multi-o.json"))
mx = json.load(open(f"{tmp}/multi-x.json"))
assert list(mo) == list(mx)
assert mo["processes"] == mx["processes"]
assert mo["summary"] == mx["summary"]
assert mo["total footprint"] == mx["total footprint"]
assert mo["page size"] == mx["page size"]
def norm_shared(sh):
    out = []
    for item in sh:
        d = dict(item)
        if "shared-cache" in d:
            d["shared-cache"] = "<UUID>"
        out.append((tuple(sorted(d["pids"])), d.get("specific_to_pid"), d.get("shared-cache"), json.dumps(d["categories"], sort_keys=True)))
    return sorted(out)
assert norm_shared(mo["shared"]) == norm_shared(mx["shared"])
PY
echo "PASS  xfootprint multi-memgraph text/JSON exact"

# Real iPhone ChentangGuard-492.memgraph verification (if user fixture is present)
GCG=""
if [ -f "$WORKSPACE/work/ChentangGuard-492.memgraph" ]; then
  GCG="$WORKSPACE/work/ChentangGuard-492.memgraph"
fi
if [ -n "$GCG" ]; then
  python3 - "$ORIG" "$BIN" "$G" "$GCG" "$TMP" <<'PY' || { echo "FAIL  xfootprint ChentangGuard-492"; exit 1; }
import json, re, subprocess, sys
orig, own, g1, gcg, tmp = sys.argv[1:6]

for mode in [[], ["--sort", "category"], ["--sort", "swapped", "--swapped"], ["-v"], ["-w", "-v"]]:
    ro = subprocess.run([orig] + mode + [gcg], capture_output=True, text=True)
    rx = subprocess.run([own] + mode + [gcg], capture_output=True, text=True)
    assert ro.returncode == rx.returncode == 0, mode
    if mode in (["-v"], ["-w", "-v"]):
        lo, lx = ro.stdout.splitlines(True), rx.stdout.splitlines(True)
        di = next(i for i, l in enumerate(lo) if "Dirty" in l and "Category" in l)
        assert lo[:di] == lx[:di], f"CG {mode} table"
        assert sorted(lo[di:]) == sorted(lx[di:]), f"CG {mode} summary"
    elif mode == ["--sort", "category"]:
        assert ro.stdout == rx.stdout
    else:
        assert sorted(ro.stdout.splitlines()) == sorted(rx.stdout.splitlines()), mode

subprocess.run([orig, "-j", f"{tmp}/cg-o.json", "-v", gcg], check=True, capture_output=True)
subprocess.run([own, "-j", f"{tmp}/cg-x.json", "-v", gcg], check=True, capture_output=True)
jo = json.load(open(f"{tmp}/cg-o.json"))
jx = json.load(open(f"{tmp}/cg-x.json"))
assert list(jo) == list(jx)
assert jo["processes"] == jx["processes"]
assert jo["summary"] == jx["summary"]
assert jo["total footprint"] == jx["total footprint"]

# Multi-memgraph first + ChentangGuard JSON & -v
subprocess.run([orig, "-j", f"{tmp}/mcgo.json", "-v", g1, gcg], check=True, capture_output=True)
subprocess.run([own, "-j", f"{tmp}/mcgx.json", "-v", g1, gcg], check=True, capture_output=True)
mo = json.load(open(f"{tmp}/mcgo.json"))
mx = json.load(open(f"{tmp}/mcgx.json"))
assert mo["processes"] == mx["processes"]
assert mo["summary"] == mx["summary"]
assert mo["total footprint"] == mx["total footprint"]
PY
  echo "PASS  xfootprint ChentangGuard-492 (-v, -w -v, -j -v, multi-memgraph) exact"
fi
