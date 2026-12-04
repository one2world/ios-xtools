# `nodeLabels` structure (third.memgraph)

`details.processGraphInfo.nodeLabels` is a gzip NSKeyedArchive.  The archived
`NS.data` payload is the `VMUNodeToStringMap` serializer:

```text
offset 0   u32 reserved (0)
offset 4   u32 entries_at (16)
offset 8   u32 strings_at (324)
offset 12  u32 end (4933)
entries    entries_at .. strings_at, 8-byte records
strings    strings_at .. end, NUL-separated UTF-8 labels
```

For third.memgraph:

```text
data length 4933
entries      38 records
labels       25 strings
label[0]     "com.apple.libtrace.state.block-list" (from libsystem_trace.dylib)
label[1]     "content length 2020  Generic_Gray_Profile_data in VM:  __TEXT ..."
...
label[24]    last content label
```

The first records are:

```text
(25, 1479) (24, 1478) (23, 1477) (22, 1475)
(20, 1474) (19, 1473) ... (1, 1457)
(0, 1457)
```

The remaining records contain values such as `(258, 448)`, `(644, 841)`,
`(1037, 1233)`; these are not valid label indices.  Treating every 8-byte
record as `(label index, node index)` mislabels content runs and changes
group counts, so the decoder is not yet wired into rendering.

Open questions:

1. whether the first field is a 1-based label index, a length, or a string
   offset for the second record class;
2. whether `(0, 1457)` means "no label" or wraps to the last label;
3. how the 25 content labels map to the 25 CFData objects (baseline has 25
   CFData content rows, 24 with `content length`).

Until these are resolved, `-showContent` continues to use the class-info
label and the optional authoritative content sidecar.

## Updated mapping (round 8)

Reading all 38 records shows two record classes in one 8-byte stream:

```text
(1-based label index, node index)   label->node entries
(0, marker)                        label-less markers
(offset, end)                      string-range entries (e.g. 258,448)
```

The label->node entries are:

```text
(25,1479) (24,1478) (23,1477) (22,1475) (20,1474) (19,1473)
(18,1472) (17,1471) (16,1470) (15,1469) (14,1468) (13,1467)
(12,1466) (11,1465) (10,1463) (8,1462) (7,1461) (6,1460)
(5,1459) (4,188) (2,1456) (1,1458) (3,1464) (9,1476) (21,25)
```

All 25 labels map to nodes in the 1456..1479 range plus node 188/25.
`(0,1457)` and `(0,67)` are markers, not labels.  The remaining
`(258,448)`, `(644,841)`… entries are string ranges, not node labels.

An experimental decoder used `label_index-1` and `node_index` directly; it
produced 22 content-labelled rows where the baseline has 24, so either the
node index is 1-based or one content node is not in the live node set.  That
is the next check.

## Deserializer behavior (round 10)

`DVT_VMUNodeToStringMap initWithCoder:` shows:

- first `deserialize32` = number of node entries;
- each entry is two `deserialize32` values, inserted into
  `_nodeToStringIndexMap` (keyed by node);
- then `deserialize32` = number of strings;
- strings are read with `copyDeserializedStringWithError:`.

`copyDeserializedStringWithID:` treats the value as an **offset into a
separate string buffer** (`initWithUTF8String:` at `buffer + id`), not an
array index.  Therefore the second field is a **string offset**, and the
first field is the key used by `stringForNode:`.

The remaining ambiguity is the byte order/pair boundary: the observed
records start `(25,1479)`, but `stringForNode:` needs the key to be a node
index.  Reading the same bytes as `(node, string offset)` makes node 25 a
main-binary allocation and offset 1479 a ColorSync content string, which is
not plausible.  The next probe is to dump the actual `nodeToStringIndexMap`
from a stopped process or instrument `stringForNode:` for one known node.

## Resolved layout (round 11)

The correct serializer layout is:

```text
[reserved][entries_at=16][strings_at=324][end=4933]
entries_at + 0      u32 entry count (25)
entries_at + 4      25 * (u32 node, u32 zero-based label)
after the entries   u32 string count (25)
after the count     25 * u32 string offsets
strings_at          NUL-terminated string pool
```

The pair is `(node, zero-based label index)`, and the label is selected from
the offset table, **not** from an offset into the pool.  This mapping produces
the exact 24 `content length` rows in third `-showContent`.

Third no-sidecar result after this fix:

```text
allEvents / allBySize / allByCount / callTree / … logic 12/12
raw 11/12 (one equal-weight content tie)
```
