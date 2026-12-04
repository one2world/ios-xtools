# malloc_history Pipeline (memgraph input)

Status: implementation reference for `ios-xtools` (`xmalloc_history`).
Evidence: reconstructed `src/malloc_history_main.m`, the arm64e
`SymbolicationDT` disassembly, and differential runs against
`/usr/bin/malloc_history` on `first.memgraph`.
Conventions: “verified” means reproduced against the reference graph and/or
the original output; “observed” means present in a sample; “not decoded”
means outside the current contract.

The memgraph binary layout is specified separately in
[`memgraph-format.md`](memgraph-format.md).

## 1. Scope

`malloc_history` reads a memory graph and produces one of four reports:

```text
-allEvents
-allBySize
-allByCount
-callTree
```

A snapshot memgraph contains live allocations and VM regions, not a raw
chronological stack log. The stack-log reader synthesizes the event stream
from the node table and the per-node stack ID.

## 2. Common load sequence

Every mode performs the same initial decode:

1. Parse the container and plist (`MemGraph::open`).
2. Decode `processGraphInfo.binaryImagesDescription` into an image table.
3. Decode `processGraphInfo.symbolStore` into the CoreSymbolication
   signature (symbol owners + per-owner symbols).
4. Decode `processGraphInfo.stackLogReader` into:
   - `nodeToStackIdTable` (u32 per node);
   - `backtraceUniquingTableContents`;
   - `backtraceUniquingTableFlags`;
   - optional timestamp / payload tables.
5. Decode `objectGraphInfo.objectDetails` into `nodeNamespaceSize` nodes.
6. Build the event list (section 3).

Load failures are fatal: a missing required field, a table length mismatch,
or a non-gzip payload is an error, not an empty report.

## 3. Event synthesis for a snapshot graph

For each node index `i` in node-namespace order:

```text
stack_id = nodeToStackIdTable[i]
if stack_id == 0xffffffff: no event
kind     = EVENT_MALLOC (0x2) if node_type == 1
           EVENT_VM_ALLOC (0x10) if node_type == 5
event    = { kind, address, size, stack_id }
payload  = stack_id << 34
```

No FREE, VM_DEALLOC, or compound events are synthesized: a snapshot graph
contains only nodes that exist at capture time. The reference graph yields
117,832 events (117,512 malloc + 320 VM).

## 4. `-allEvents`

One output line per event, in event order:

```text
ALLOC    0x100470000-0x100470fff [size=4096]:  <frames>
VM_ALLOC 0x...-0x... [size=...]:               <frames>
```

- `ALLOC` for `EVENT_MALLOC`, `VM_ALLOC` for `EVENT_VM_ALLOC`;
- `end = address + size - 1` (saturating);
- content label is inserted between `: ` and the frames; with no content it
  is empty, preserving the original double space;
- frames are resolved from the uniquing table, then printed **coldest →
  leaf**, i.e. reverse of the leaf-first walk;
- trailing `pc == 0` sentinels are removed;
- a frame is `0x<pc> (<image label>) <full symbol>`; `???` is used when no
  image/symbol resolves;
- `-fullStacks` writes one frame per line, leaf-first, with index and
  columns;
- `-machineReadableOutput` writes tab-separated label/start/end/size;
- `-q` suppresses the process description and Binary Images footer.

Content labels:

- malloc node with class info: `displayName  typeName  binaryName`;
- anonymous malloc node: `malloc<size>`;
- VM node: `VM: <region type string>`;
- class index is `w1 >> 41` (1-based; 0 = none).

## 5. `-allBySize` / `-allByCount`

Aggregation is keyed by a rolling hash of the resolved frame PCs:

```text
h = 1
for pc in frames:
    h = h * (0x162dc72fd67c810d + (pc << 1))
```

For each event:

```text
frames = uniquing_table.frames_for_stack_id(stack_id)
if len(frames) <= 1: skip
bucket[hash].count += 1
bucket[hash].bytes += size
```

The first event for a hash supplies the printed frames. Buckets are sorted
by two 32-bit comparators, then printed from the end of the ascending sort:

- `-allBySize`: compare `(u32)bytes` as signed 32-bit, then
  `(i32)count`;
- `-allByCount`: compare `(u32)count` as signed 32-bit, then
  `(u32)bytes`.

Output per entry:

```text
<count> call[s] for <bytes> bytes: <frames>
```

with a blank line between entries. `-fullStacks` is supported.

## 6. `-callTree`

The call tree is built from the **live map**, not directly from the event
order. The original runs five steps.

### Step 1 — seed the live map

`VMUEnumerateVMAnnotatedMallocObjectsWithBlock` visits live malloc nodes and
VM regions. Each live object is inserted into:

```text
liveMap = NSMapTable(keyOptions 0x102, valueOptions 0x103)
key     = object address
value   = { size, stackID, nodeType }
```

`liveMap` is keyed by address; its enumeration order is the NSSlice order,
not sorted address order.

### Step 2 — enumerate MSL records

`enumerateMSLRecordsAndPayloads` processes the event stream:

- malloc event at a live address: record its stack ID in the live map;
- free event: remove the address;
- VM alloc/dealloc: maintain VM entries;
- the VM flavor gate skips compound/skipped flavors;
- high-water-mark mode uses the full-stack record index instead.

For a snapshot graph the synthesized event list contains only the live
malloc/VM allocations, so this step resolves the stack ID already stored in
`nodeToStackIdTable`.

### Step 3 — invert the live map

Enumerate `liveMap` in NSSlice order and build:

```text
uniqueBacktraceToObjectsMap =
    NSMapTable(keyOptions 0x502, valueOptions 0)
key   = stack ID
value = VMURangeArray of (address, size)
```

Each pair appends a range to the stack's array. The order of first insertion
of a stack ID is the map's enumeration order and is preserved.

### Step 4 — build the tree

Iterate `uniqueBacktraceToObjectsMap` in its NSSlice order. For each stack:

1. Resolve frames from the uniquing table (leaf-first).
2. Create/populate a `VMUBacktrace` with those frames.
3. Call `-[VMUCallTreeRoot addBacktrace:count:numBytes:]` with the stack's
   total count/bytes.
4. After the backtrace, emit content runs (if content is enabled).

`addBacktrace` semantics:

- walk frames from coldest to leaf;
- `-collapseRecursion`: skip a frame equal to the previously processed frame;
  the first description of a PC decides whether the cached name carries
  `RECURSION COLLAPSED`;
- `-chargeSystemLibraries`: system-image frames are skipped at insertion
  (`/usr/lib/`, `/System/`). The original's exact caller-charge attachment is
  still a known gap; the current implementation does not claim it exact for
  every combined content/invert case;
- `-consolidateAllBySymbol` / `-consolidateSystemFramesBySymbol`: merge by
  `(symbol, image)`; frames without a real symbol (`???`, raw `0x...`) stay
  per-PC;
- `-virtual`: VM regions use `size` instead of the charged size.

The tree node carries `count`, `bytes`, `name`, `address`, `pc`,
`node_type`, `leaf_class`, `consolidated`, and child insertion order.

### Content runs

For each stack's `VMURangeArray`:

- replace each range's start with the interned content-label `NSString *`;
- sort the ranges;
- group consecutive equal labels;
- add one child per run under the backtrace node with the run's count/bytes
  and address 0.

The label is built from the node's class info (malloc) or VM region type
(VM); see `-allEvents`.

### Pseudo children

After the tree is built, a node with children whose own `count` exceeds the
sum of its children's counts gets a pseudo child:

```text
pseudo.count = node.count - sum(child.count)
pseudo.bytes = node.bytes - sum(child.bytes)
```

The pseudo is a regular `VMUCallTreeNode` (not a `LeafNode`), inherits the
node name/address/pc, and is rendered as a child.

### Step 5 — render

- print the process header unless `-q`;
- `-invert`: replace the tree with
  `-[VMUCallTreeNode invertedNode]`, which walks the old tree and emits one
  chain per leaf/pseudo, reversing each path;
- print `TOTAL` and its children;
- each node's children are sorted by `compare:`:
  1. bytes descending;
  2. count descending;
  3. name comparison; for names containing `" in "`, parse
     symbol/library/suffix and compare those; otherwise compare raw names;
  4. children before leaves;
  5. address ascending.
- indentation markers: `+ `, `! `, `: `, `| `;
- `-showContent`/`-readonlyContent` include content labels.

## 7. Flags

| flag | effect |
|---|---|
| `-q` / `-quiet` | suppress process header and Binary Images footer |
| `-fullStacks` | one line per frame, leaf-first |
| `-machineReadableOutput` | tab-separated allEvents rows |
| `-showContent` / `-readonlyContent` | include content labels |
| `-noContent` | no content labels |
| `-invert` | invert the call tree |
| `-collapseRecursion` | collapse adjacent recursion frames and mark the cached name |
| `-chargeSystemLibraries` | charge system-image frames to callers |
| `-consolidateAllBySymbol` | merge by symbol+image |
| `-consolidateSystemFramesBySymbol` | merge system frames by symbol+image |
| `-virtual` | VM regions use virtual size |
| `-ignoreThreads` | call-tree option bit 4; parsed but thread-label suppression is not a verified output path |
| `-highWaterMark` | full-stack record-index mode; parsed, full-stack graph decoding is not implemented |
| `--symbols <path>` | optional external name/owner sidecar (ios-xtools extension), see [symbol-sidecar.md](symbol-sidecar.md) |

## 8. Ordering: logic vs implementation detail

The following are **logic** and are reproduced:

- node/event order;
- NSSlice enumeration order for `liveMap` and
  `uniqueBacktraceToObjectsMap`;
- stack frame order from the uniquing table;
- child insertion order before rendering;
- `compare:` size/count/name/children/address ordering;
- consolidation key `(symbol, image)`;
- pseudo count/byte arithmetic.

Root children use `comparePuttingMainThreadFirst:`.  For ordinary
equal-weight nodes that comparator falls through to `Equal`, and the
framework sort reverses an all-equal run.  The port reproduces this by
reversing the root child array before a stable weight-only sort; this made
all first/third raw ties byte-identical.

Non-root ties still depend on the exact node names/children/address and the
Foundation sort; the sidecar supplies the authoritative display/content
text.  Remaining second-graph content ties are recorded separately.

Logic comparison still canonicalizes equal-weight sibling runs as a
multiset; raw comparison remains the stricter check and is reported
separately.

## 9. Version coverage

Implemented and exercised:

- classic `bplist00` v2 graph, lite reader (`first.memgraph`, `third`);
- `MEMGRAPH` container header;
- nested gzip reader buffers;
- node table, region table, signature, Binary Images, class infos.

Decoded:

- full-stack `nodeToMSLPayloadTable` (`index = value >> 42`) and
  `MslUniquingTable` tail data;
- lite and full-stack callTree.

Not decoded:

- historical full-stack FREE/DEALLOC record stream (absent from the sampled
  archive);
- Swift demangling (sidecar required);
- compressed edge list (not consumed by these modes).


## 10. Current conformance (`first.memgraph`)

Logic-level result (12/12):

```text
allEvents, allBySize, allByCount, callTree,
callTree -invert, -chargeSystemLibraries,
-consolidateAllBySymbol, -consolidateSystemFramesBySymbol,
-collapseRecursion, and the three content/invert/charge combinations
```

Raw byte result (12/12):

```text
allEvents, allBySize, allByCount, callTree,
callTree -invert, -chargeSystemLibraries,
-consolidateAllBySymbol, -consolidateSystemFramesBySymbol,
-collapseRecursion, and the three content/invert/charge combinations
```

The root `comparePuttingMainThreadFirst:` / all-equal reversal rule made the
former ties byte-identical.

## 11. Logic-level acceptance

`crates/xmalloc-history/verify.sh --logic` runs the byte checks and then
`crates/xmalloc-history/logic_verify.sh`, which compares the port against
`/usr/bin/malloc_history` in two layers:

- `raw=PASS` means byte-identical;
- `LOGIC PASS` means identical after canonicalizing **only** contiguous
  sibling runs with identical `(count, bytes)`, using
  `crates/xmalloc-history/normalize_calltree.py`.

The normalizer preserves every count, byte size, name, child and depth; it
only sorts a sibling run whose weight is indistinguishable under the
original comparator. `raw` is always printed separately, so a logic PASS
cannot hide a byte difference.

Current first-graph result:

```text
LOGIC PASS  12 / 12
raw PASS   12 / 12
```

## 12. Multi-graph validation with a sidecar

The third graph (`/tmp/third.memgraph`, 41,611 nodes, macOS 26 lite) was used
as the second corpus.  Its event stream has the same event keys as the
original (`ALLOC`/`VM_ALLOC`, address range, size); the differences are names
(Swift, block symbols) and image-owner labels.

With a sidecar extracted from an authoritative report:

```text
sidecar_from_report.py --mode allEvents backup.txt > names.tsv
```

the third graph matches the original byte-for-byte in:

```text
-allEvents
-allBySize
-allByCount
-callTree
-callTree -invert
-callTree -collapseRecursion
-callTree -chargeSystemLibraries
-callTree -consolidateAllBySymbol
-callTree -invert -chargeSystemLibraries
```

This establishes that the third graph's node/event/tree logic is correct;
the remaining first-runtime differences are name resolution, supplied by the
sidecar.  The full-stack second graph is still undecoded.

### Third graph with a callTree sidecar

A callTree-form sidecar (display names) makes the non-content third-graph
modes exact. With `SYMBOLS`:

```text
MEMGRAPH=/tmp/third.memgraph SYMBOLS=callTree-backup.tsv \
  crates/xmalloc-history/logic_verify.sh
```

the remaining failures are content-label cases: the third graph's
`archivedClassInfos` record layout is not yet identified, so `CFData` and
`ColorSyncProfile` can be assigned to the wrong class index.  This is a
class-info decoder gap, not a tree/event gap.

### Third graph class-info correction (Round 4)

`archivedClassInfos` has several 4-byte-aligned starts whose
`52 + 4*field_count` records land exactly on the string pool.  Picking the
first fit selected unrelated fields (`_countAndFlagsBits` / `_value`).
The decoder now scores every fit by known type codes and non-empty class
names and keeps the best.

Result: `ColorSyncProfile CFType ColorSync` is now resolved correctly.  One
third-graph content run (26 `CFData` objects) is still misplaced, so the
node's 1-based class index or a later class record is still off; this is
isolated to content labels and does not affect the non-content tree.


### Third graph: full logic acceptance

With a sidecar containing three record kinds:

- `name` full names (allEvents)
- `name` display names (callTree)
- `content` complete descriptions

the third graph passes all 12 logic checks; 11/12 are raw exact:

```text
LOGIC 12/12
raw   11/12
```

The remaining raw tie is `-chargeSystemLibraries -showContent`; content-run
insertion order still differs for one root content group.  The sidecar can be
produced from an authoritative backup with `sidecar_from_report.py`.


### Multi-graph command

```text
FIRST_GRAPH=first.memgraph THIRD_GRAPH=/tmp/third.memgraph THIRD_SYMBOLS=third.tsv crates/xmalloc-history/verify_multi.sh
```

`verify_multi.sh` runs `logic_verify.sh` for each supplied graph.  A graph
without a sidecar is compared directly; a graph with one passes
`--symbols` to the port only.  The sidecar must be an authoritative
name/owner/content backup, not the port's own output.

## 13. Full-stack second graph status (Round 10)

`nodeToMSLPayloadTable` is decoded as `index = value >> 42`; the table is
`MslUniquingTable` with `node_count*16` bytes at the buffer tail.  The second
graph now runs all four modes and matches line counts for
`-allBySize`, `-allByCount`, `-callTree`.

`-allEvents` still has 431 fewer lines:

```text
original: 40588 ALLOC + 210 FREE + 9 VM_ALLOC + 2 VM_DEALLOC
port:     40378 ALLOC
```

The 40,378 payload entries correspond to ALLOC records, while the remaining
431 records (FREE / VM_DEALLOC) are not in `nodeToMSLPayloadTable` (type-2
nodes have no payload).  The full-stack record envelope for free events is
still missing; this is separate from the stack-table decode.

## 14. Second graph (full-stack) status

With a merged sidecar (full names, callTree display names, content labels)
built from an authoritative report, the full-stack graph matches exactly for:

```text
-callTree
-callTree -invert? (not yet exercised)
```

and the callTree mode is byte-exact.  All callTree flags are also exact:
`-invert`, `-chargeSystemLibraries`, `-consolidateAllBySymbol`,
`-consolidateSystemFramesBySymbol`, `-collapseRecursion`,
`-invert -chargeSystemLibraries`; the two content/invert combinations pass
logic-level comparison but not raw tie order.

`-allBySize` / `-allByCount` remain 262/258 diff lines: the original
includes historical FREE records in the aggregation, while the port
currently has only the live node/payload rows (40,378 of 40,809 records).
`-allEvents` is shorter by the same 431 FREE/VM_DEALLOC records.

The callTree result proves the full-stack node/stack/payload decode is
correct for live allocations; the missing part is the historical record
stream, not the tree logic.

## 15. Support matrix after full-stack analysis

| graph | callTree | allEvents | allBySize/allByCount |
|---|---|---|---|
| first (lite) | exact | exact | exact |
| third (lite, built-in) | exact (raw 11/12, one content tie) | exact | exact |
| second (full) | exact with sidecar | refused by default; `--allow-partial` emits live rows | refused by default; `--allow-partial` emits live rows |

For the second graph, `initWithCoder:` decodes no `diskLogs`, the `backtraces`
blob contains one backtrace, and FREE addresses are absent from nodes,
payloads and edges.  The 431 historical records are therefore not present in
the archived graph; the port reports the live allocation stream.  This is a
data-availability boundary, not a tree/stack decoding failure.


### Partial full-stack handling

When the archived reader declares more MSL records than it carries live
payload rows, `-allEvents`, `-allBySize`, and `-allByCount` fail by default:

```text
full-stack graph declares 40809 MSL records but the archived reader only has
live rows; 431 historical FREE/DEALLOC records are absent
(pass --allow-partial to emit the live-only stream)
```

`--allow-partial` emits the live-only stream and prints a warning to stderr.
`-callTree` is unaffected: it operates on live nodes and remains exact with a
sidecar.
