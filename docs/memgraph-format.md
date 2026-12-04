# memgraph Format (v2)

Status: implementation reference for the graphs used by `ios-xtools`.
Evidence: `first.memgraph`, `/tmp/third.memgraph` (macOS 26 lite),
`/tmp/second.memgraph` (macOS 26 full), and the arm64e
`SymbolicationDT` disassembly. Fields not exercised by these samples are
marked as such; no semantic is inferred for an unobserved field.

Conventions:

- all integers are little-endian;
- “observed” means present in a sampled graph and read by the decoder;
- “not read” / “not decoded” means the field is present but outside this
  implementation's current contract;
- offsets are hexadecimal, sizes are bytes.

## 1. Container

### 1.1 Classic binary plist

The file starts with `bplist00` and is a normal Apple binary property list.

### 1.2 `MEMGRAPH` container

macOS 26 writes a 48-byte header followed by the same binary-plist payload:

```text
offset  size  content
0x00    8     "MEMGRAPH"
0x08    8     zero in the observed sample
0x10    8     u64 payload offset (48 in the observed sample)
0x18    8     u64 payload length
0x20    8     not interpreted by this implementation
0x28    8     not interpreted by this implementation
0x30    ...   payload; starts with bplist00
```

The payload at `offset .. offset+length` is parsed exactly like a classic
bplist file. Bytes after `offset+length` are not part of the plist.

The graph version is read from `graphCompatibilityVersion`; the reference
ignores `graphEncodingVersion` entirely (0, 1, 2 and 3 are accepted).  A
missing, zero, or non-numeric compatibility version produces the original
format error; a value above 2 produces the original "graph version is too
new" error and exit 255.  Negative compatibility versions are accepted, as
are NSNumber real/bool values (truncated like `intValue`).
Unknown extra top-level fields are ignored.

Malformed input messages match the reference:

- empty/non-bplist container: `The data couldn’t be read because it isn’t in the correct format.`
- non-empty, non-bplist bytes: `File does not contain a memory graph in the correct format`
- invalid MEMGRAPH payload range: `The data couldn’t be read because it isn’t in the correct format.`

All are fatal, exit 255, prefixed with `malloc_history[pid]: [fatal] unable to read input graph:`.

## 2. Top-level plist

Required keys:

| key | type | meaning |
|---|---|---|
| `graphEncodingVersion` | integer | encoding version; observed 2 |
| `graphCompatibilityVersion` | integer | compatibility version; observed 2 |
| `graphIs64bit` | bool | address width; observed true |
| `nodeNamespaceSize` | integer | number of graph nodes |
| `edgeNamespaceSize` | integer | number of graph edges |
| `nodes` | integer | node count (same as `nodeNamespaceSize` in samples) |
| `edges` | integer | edge count (same as `edgeNamespaceSize` in samples) |
| `options` | dict | graph options; not read by `malloc_history` modes |
| `details` | dict | process/object/directed graph payloads |

`details` has three sections:

```text
details.processGraphInfo
details.directedGraphInfo
details.objectGraphInfo
```

## 3. Embedded data envelope

Most `data` values in `processGraphInfo` / `objectGraphInfo` / archive
`NS.data` values use a 16-byte envelope:

```text
offset  size  content
0x00    4     u32 16
0x04    4     u32 compressed payload length
0x08    4     u32 uncompressed payload length
0x0c    4     flags; observed 0x00010001
0x10    ...   payload
```

The payload is a gzip stream in every v2 sample inspected. The
`compressed length` field is the number of bytes after the header; the
`uncompressed length` field must equal the gzip output size. The header size
is not inferred from the field; it is fixed at 16.

Some reader buffers are wrapped twice:

```text
NS.data -> 16-byte envelope -> gzip -> 16-byte envelope -> gzip -> bytes
```

This is observed for `nodeToStackIdTable` and
`backtraceUniquingTableContents` in the macOS 26 lite graph. A decoder must
test the payload for the gzip magic `1f 8b` after each envelope instead of
assuming a single layer.

## 4. `details.processGraphInfo`

Observed keys (v2 sample):

| key | type | use |
|---|---|---|
| `processDescriptionString` | string | report header |
| `processName` | string | process name |
| `pid` | integer | process id |
| `zoneNames` | array | zone names |
| `binaryImagesDescription` | data | archived Binary Images text |
| `binarySectionNameRanges` | data | section-name archive; not read by modes |
| `regionSymbolNameRanges` | data | region-symbol archive (32-bit truncated range starts) |
| `regionData` | data | 128-byte VM region records |
| `regionDataSerializerCompressed` | data | region type string pool |
| `regionDataExtra` | data | extra region data; not read by modes |
| `regionCount` | integer | number of region records |
| `VMUVMRegionCurrentVersion` | integer | region record version; observed 2 |
| `stackLogReader` | data | archived stack-log reader |
| `symbolStore` | data | archived CoreSymbolication signature |
| `backtraces` | data | archived backtrace metadata; not read by modes |
| `threadNameRanges` | data | alternating `(thread number, string index)` records; read by `xleaks --trace` |
| `threadNamesForThreadPorts` | data | third-graph variant; not read |
| `pthreadOffsets` | dict | pthread field offsets |
| `machTime` | integer | mach absolute time |
| `physFootprint` / `physFootprintPeak` | integer | footprint accounting |
| `showsPhysFootprint` | bool | display option |
| `idleExitStatus` | integer | idle-exit status |
| `kernPageSize` / `vmPageSize` | integer | page sizes |
| `dyldSharedCacheBase` / `dyldSharedCacheLength` | integer | shared-cache range |
| `srcAddressToExtraAutoreleaseCountDict` | data | autorelease counts |
| `objectContentLevel` | integer | content level; observed 1 |
| `snapshotDate` | string | third-graph variant; not read |
| `nodeLabels` | data | third-graph variant; not read |
| `regionAttributesData` | data | third-graph variant; not read |
| `ledger` | data | third-graph variant; not read |
| `didPhysFootprintDirtyAccounting` | bool | third-graph variant; not read |

## 5. `stackLogReader`

### 5.1 Outer archive

`stackLogReader` is the 16-byte envelope + gzip of an
`NSKeyedArchiver` binary plist:

```text
$version
$archiver
$top
$objects
```

`$objects[1]` is the root dictionary; it has `$class` plus UID references.
A UID `n` resolves to `$objects[n]`. A buffer field resolves to:

```text
$objects[n]["NS.data"] -> bytes (16-byte envelope, possibly gzip)
```

Root class observed: `VMUGraphStackLogReader`.

### 5.2 Lite-schema root fields

| field | type | meaning |
|---|---|---|
| `classVersion` | UID | class version object |
| `nodeToStackIdTable` | UID | u32 per graph node |
| `backtraceUniquingTableContents` | UID | uniquing table bytes |
| `backtraceUniquingTableSize` | integer | table size in bytes |
| `backtraceUniquingTableFlags` | integer | observed 4 |
| `vmRegionTracker` | UID | nested archive; not read by modes |
| `functionNameRanges` | UID | nested archive; not read by modes |
| `coldestFrameIsNotThreadId` | bool | frame-order flag |
| `nodeToTimestampTable` | UID | third-graph only |
| `mslRecordsCount` | integer | third-graph only |
| `maxTimestampDelta` | integer | third-graph only |

`nodeToStackIdTable` is `nodeNamespaceSize` u32 values:

```text
0xffffffff  no stack
other       uniquing-table stack ID
```

The table length must equal `nodeNamespaceSize`.

### 5.3 Full-schema variant

`/tmp/second.memgraph` uses different root fields:

```text
nodeToMSLPayloadTable
originalUniquingTableContents
mslRecordsCount
maxTimestampDelta
```

They are present but not decoded by this implementation. A full-schema
decoder must not route these through the lite `nodeToStackIdTable` path.

### 5.4 Backtrace uniquing table

Each node is 16 bytes:

```text
offset  size  content
0x00    8     u64 pc
0x08    4     u32 parent index
0x0c    4     flags (not used by the walk)
```

For a stack ID `s`, start at node `s` and follow `parent`:

- emit the current node's `pc`;
- stop when `parent` is `0`, `0xffffffff`, or the reserved last node
  (`table_bytes/16 - 1`);
- stop on an out-of-range parent, a cycle, or 4096 frames.

The resulting list is hottest/leaf first. Callers that print root→leaf
reverse it; the allEvents printer drops trailing `pc == 0` sentinels.

## 6. `objectGraphInfo.objectDetails` (node table)

`objectDetails` is the 16-byte envelope + gzip of a u32 stream. Decode
exactly `nodeNamespaceSize` nodes in order. Addresses are delta-coded from
the previous decoded address.

### 6.1 Compact entry

A control word `v` with bit 31 clear:

```text
shift  = v & 0xf
delta  = (v >> 4) & 0x3ff
addr   = previous_addr + (delta << shift)
size   = ((v >> 14) & 0x1f) << shift
w1     = (size << 5) | 1 | ((v >> 19) << 41)
```

This consumes one u32.

### 6.2 Large entry

A control word with bit 31 set consumes four u32 words:

```text
addr = ((v & 0x7fffffff) << 32) | w[1]
w1   = (w[2] << 32) | w[3]
```

`w1` layout:

```text
bits  0..2   node type (1 malloc, 5 VM region)
bits  3..4   flags
bits  5..40  size (36 bits)
bits 41..63  metadata; the low 23 bits are the 1-based class index
```

`commonAddressBits`, when present in `objectGraphInfo`, is OR-ed into every
address whose node type is not 0, 3, or 4.

## 7. `regionData`

`regionData` is the 16-byte envelope + gzip. The payload is exactly
`regionCount * 128` bytes. Each record:

| offset | type | field |
|---|---|---|
| 0x00 | u64 | range start |
| 0x08 | u64 | size |
| 0x10 | u32 | zone index |
| 0x1c | u32 | type string id |
| 0x48 | u64 | resident size |
| 0x58 | u64 | swapped-out size |
| 0x60 | u64 | dirty size |
| 0x68 | u64 | purgable-volatile size |

Other bytes are present but not consumed by `malloc_history`.

The call-tree charge is:

```text
charged = dirty_size + swapped_out_size - purgable_vol_size
```

with saturating arithmetic. `-virtual` uses `size` instead.

## 8. Region type string pool

`regionDataSerializerCompressed` is the 16-byte envelope + gzip of an
`NSKeyedArchiver` containing one `NSMutableData`. The serializer buffer is:

```text
+0x08 u32 strings_offset
+0x0c u32 strings_end
```

The string pool is `bytes[strings_offset..strings_end]`; records reference
NUL-terminated strings by byte offset (`type_string_id`).

## 9. Binary Images

`binaryImagesDescription` is the 16-byte envelope + gzip of an
`NSKeyedArchiver` wrapping a single `NSString` (`$objects[1]`). The text is
the report's `Binary Images:` block. Image lines have this shape:

```text
0x1003c0000 - 0x1003c43cf +com.unity.chentangguard arm64 <uuid> /path/to/Binary
```

Fields used by the port:

- `lo`, `hi`: inclusive load range;
- name column: token after `+` (if present);
- path: text after `> ` (UUID terminator) or the last whitespace token;
- call-tree label: last path component, else name;
- allEvents label: name column, except `+` main binaries use the path tail.

`+` marks the main executable. A compatibility table maps nine
cache/bundle images to the owner names used by the original allEvents
output; it is keyed by `(name, basename)`, not by address.

## 10. `symbolStore` (CoreSymbolication signature)

`symbolStore` is the 16-byte envelope + gzip of an `NSKeyedArchiver`; the
root's `signature` UID resolves to an `NS.data` buffer. The signature
layout:

```text
header (24 bytes)
  u32 magic 0xff01ff02
  u32 version 1
  u32 cputype
  u32 cpusubtype
  u32 flags
  u32 symbol_owner_count

symbol owner, repeated:
  +0x00  UUID[16]
  +0x10  u32 cputype
  +0x14  u32 flags
  +0x18  u64
  +0x20  i64
  +0x28  u64
  +0x30  u32 segment_count
  +0x34  u32 segment_bytes
  +0x38  char path[segment_bytes]
  then    segment[segment_count] { char name[16]; u64 vmaddr; u64 vmsize; }

mmap archive, repeated while magic matches:
  outer: u32 magic 0xa1b22b1a
         u16 version 7
         u16 pad
         u32 magic
         u32 total_size
  body:
    u32 version
    u32 total_size
    u32 segments
    u32 sections
    u32 symbols
    u32 inlined
    u32 source_infos
    u32 flags
    u32 cputype
    u32 cpusubtype
    ...
    UUID at +0x34
    u32 strtab_len at +0x54
    u32 text_len at +0x58
    segments[segments] (32 bytes)
    sections[sections] (24 bytes)
    symbols[symbols] (24 bytes)
    symbol child indexes[symbols] (4 bytes)
    inlined[inlined] (36 bytes)
    source_infos[source_infos] (20 bytes)
    text[text_len]
    strtab[strtab_len]
```

Symbol entry:

```text
u32 address        relative to owner __TEXT vmaddr
u32 size
u32 flags
u32 extra
u32 name_offset    into strtab
u32 children_index
```

Resolution: find the owner whose segment range contains the PC, subtract the
owner `text_vmaddr`, binary-search the owner's symbols by relative address,
and reject an address outside `[symbol.address, symbol.address+size)` when
`size != 0`.

## 11. `archivedClassInfos`

`archivedClassInfos` is the 16-byte envelope + gzip of an
`NSKeyedArchiver` with one `NSMutableData` serializer buffer:

```text
+0x08 u32 strings_offset
+0x0c u32 strings_end
+0x14 u32 class_count
```

Class records sit at the tail of the field section and end at
`strings_offset`. Each record:

```text
+0x00 u64 id
+0x08 28 bytes (v)
      +0x04 u32 field_count          (record +0x0c)
      +0x18 u32 type_code            (record +0x20)
+0x24 field_count * u32              (field id table)
then 3 u32 string ids: class name, display name, binary path
then 1 u32 spare
```

The record walk starts at a 4-byte-aligned offset and must land exactly on
`strings_offset` after `class_count` records. The node's
`w1 >> 41` is the 1-based class index; `0` means no class.

Type codes used for content labels:

```text
0 empty, 1 ObjC, 2 C++, 4 CFType, 8/0x40 Swift,
0x10 C, 0x80 OSObj, 0x80000000 ObjC
```

## 12. `directedGraphInfo.compactEdgeList`

Observed as a 16-byte envelope + gzip blob. `directedGraphInfo.inverted` is
a bool. `malloc_history`'s four modes and the flags implemented here do not
consume the edge list; `leaks` reference graphs do. Its record layout is
therefore outside this document's scope.

## 13. Full-stack original uniquing table (observed)

`/tmp/second.memgraph` (full-stack) stores `originalUniquingTableContents`
instead of the 8 MiB lite table. The decompressed payload starts with:

```text
offset  size  content
0x0000  16    "MslUniquingTable"
0x0010  8     u64 64            (observed; semantics not decoded)
0x0018  8     u64 65536         (observed; matches table node count)
0x0020  8     u64 1048576       (observed; table data bytes)
0x0030  8     u64 0x1046f8000   (observed; not decoded)
0x0040  8     u64 10            (observed; not decoded)
0x0050  8     u64 1             (observed; not decoded)
0x4000  ...   table data
```

At `0x4000`, entries observed so far have the same 16-byte layout as the lite
table (`u64 pc`, `u32 parent`, `u32 flags`). The header fields are recorded
literally because their meaning is not yet established. Full-stack
`nodeToMSLPayloadTable` is one u64 per node with `0xffffffffffffffff` as the
no-payload sentinel; its mapping to a table entry is still unresolved.

## 14. `nodeLabels` (content descriptions)

Newer lite graphs include `processGraphInfo.nodeLabels`, observed only in the
third graph. It is the 16-byte envelope + gzip of an `NSKeyedArchiver`
whose root (`VMUNodeToStringMap`) holds `simpleSerializerData`.

Observed layout of the decompressed serializer buffer:

```text
+0x00 u32 0
+0x04 u32 0x10          start of the pair section
+0x08 u32 0x144         start of the string section
+0x0c u32 total length
+0x10 u32 pair_count    (25 in the sample)
+0x14 ...              pair_count pairs of u32 (string offset, node index)
then                   a u32 table of string starts (0, 0x43, 0x102, ...)
```

The pair area ends at `0x14 + pair_count*8`; the following table ends at
`+0x08`.  Pair offsets point into the middle of a string in the string
section (for example node 25 -> 0x70b), i.e. they are **suffixes**, not
string starts.  The exact prefix/suffix composition is not yet decoded; do
not use this table until that is established.  It is the source of the
`content length ... in VM: ...` suffixes that `-showContent` needs.

### Full-stack payload mapping

`nodeToMSLPayloadTable` is one u64 per node:

```text
0xffffffffffffffff  no stack
other               uniquing-table index = value >> 42
                    low 42 bits are the MSL payload/timestamp
```

The `originalUniquingTableContents` buffer is a `MslUniquingTable`:

```text
+0x00  "MslUniquingTable"
+0x18  u64 node count (65536 in the sample)
tail   node count * 16 bytes of (u64 pc, u32 parent, u32 flags)
```

There is no fixed data offset: `data = buffer[len - node_count*16 ..]`.
This mapping reproduces the original stack chain (node 187 -> index 62372;
node 188 -> 57891; node 189 -> 5207) and makes the second graph runnable.
Its allEvents output still differs (431 events), so the full-stack event
envelope/free records remain to be matched.

### Full-stack FREE / VM_DEALLOC records

The second graph's FREE addresses (for example `0x104e94670`) are **not**
present in the decoded node table, and type-2 nodes (~732) all have
`0xffffffffffffffff` in `nodeToMSLPayloadTable`.  `backtraces` is only a
484-byte envelope in this graph.  Therefore the 210 FREE + 2 VM_DEALLOC
records are not synthesized from node/payload rows; a separate full-stack
record table (or an edge-linked record representation) is still missing.

### `compactEdgeList`

The edge blob is ~4 bytes per declared edge plus one u32 sentinel
(`0x80000000` in the samples).  It is a reference/ownership edge list, not an
MSL record table: the second graph's FREE addresses are absent from the
decoded node table and from all decompressed graph blobs.  It therefore does
not supply the missing FREE/VM_DEALLOC record stream.

### Full-stack enumeration path (disassembly)

`-[VMUGraphStackLogReader enumerateMSLRecordsAndPayloads:]` has two paths:

- if `_originalUniquingTable` is null: iterate `nodeToStackIndexTable`
  (the lite path), convert an index with `_msl_payload_create_from_index`;
- if `_originalUniquingTable` is non-null: read one u64 per node from
  `_nodeToMSLPayloadTable` and validate it with `_msl_payload_is_invalid`.

Before that, when `_backtraceUniquingTable` is null and `_diskLogs` is
non-null, it calls:

```text
_msl_disk_stack_logs_enumerate_from_buffer(bytes, length, is64bit, block)
```

The block receives the full record stream.  Node type/address/size for the
node path come from `-[VMUGraph nodeDetails:forNode:]`: the top nibble
(`local_98 >> 0x3c`) is 1 for malloc and the VM-region predicate is used for
VM; it does not emit FREE from the node table.

Therefore full-stack FREE/VM_DEALLOC records must come from that disk-log
buffer, not from `nodeToMSLPayloadTable`.  The archive root in the sampled
second graph has no explicit `diskLogs` field; where that NSData is carried
(or how it is reconstructed) is still unknown.

### Archived reader keys (full-stack)

`-[VMUGraphStackLogReader initWithCoder:]` decodes exactly these archived
keys: `classVersion`, `backtraceUniquingTableContents`,
`backtraceUniquingTableFlags`, `backtraceUniquingTableSize`,
`originalUniquingTableContents`, `nodeToStackIdTable`,
`nodeToTimestampTable`, `nodeToMSLPayloadTable`, `functionNameRanges`,
`sourceInfoRanges`, `vmRegionTracker`, `coldestFrameIsNotThreadId`,
`maxTimestampDelta`, `mslRecordsCount`.

There is **no `diskLogs` key** in the archive.  The second graph has no
`diskLogs` field and no `sourceInfoRanges`; its FREE/VM_DEALLOC records
therefore cannot be reconstructed from the archived reader alone.  The
`backtraces` blob contains one `VMUBacktrace`, not the full record stream.

## `regionSymbolNameRanges` layout

The archive's serializer data uses the same header as the other range maps:

```text
0x00 reserved
0x04 entries_at (0x10)
0x08 strings_at
0x0c end
```

Entries are 20 bytes, starting at `entries_at + 4`:

```text
+0x00 1
+0x04 u64 range start (low 32 bits only)
+0x0c u64: low 32 bits length, high 32 bits string index
```

Range starts are truncated to 32 bits; a full address is reconstructed by
combining the low 32 bits with the containing node's high 32 bits.  Multiple
symbols can fall inside one VM node, so the referenced field address (not just
the first range) is required to choose the symbol the original prints.

## `objectGraphInfo.referenceDetailsLarge`

`referenceDetailsLarge` decompresses to 8-byte records (observed 1,062,832
records for 833,027 compact edges). Field values contain a `0x0100000000000000`
marker plus a low value, e.g.:

```text
0x01000000000000a8, 0x0000000000009c40,
0x01000000000002a0, 0x0000000000004000
```

It is not the compact edge list and has not been mapped to field addresses;
`xleaks --trace` currently does not use it.

### `referenceDetailsLarge` observed pairs

Entries appear as adjacent 8-byte words alternating between a small field
offset and a `0x0100000000000000`-flagged value, for example:

```text
0x1c28, 0x010000000000f8d8,
0x1c40, 0x010000000000f8e8
```

For the nonzero-root trace sample, the selected symbol address equals
`root_node_address + 0x1c28` (`0x1f6246740 + 7208 = 0x1f6248368`), and `0x1c28`
appears as a small pair value.  The second word's low bits are not yet mapped to
node ids or field addresses, so this is a lead rather than a decoder.
