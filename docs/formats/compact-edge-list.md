# `directedGraphInfo.compactEdgeList`

16-byte envelope + gzip.  Decompressed payload is a delta-coded edge array.

Disassembly of `-[VMUDirectedGraph initWithArchived:version:options:diskLogs:error:]`
shows each output struct is three u32 values (`source`, `destination`, `name`);
decoding walks the input `u32` stream for `edgeNamespaceSize` edges:

```c
word = next_u32();
if (word & 0x80000000) {          // large record: two words
    dest = word & 0x7fffffff;
    name = next_u32() & 0x7fffffff;
    advance = 2;
} else {                          // compact record: delta destination
    dest = (word >> shift) + previous_dest;
    name = word & ((1u << shift) - 1);
    advance = 1;
}
```

The first word in the sample is `0x80000000`, consistent with the first
record being a large/destination-zero entry.  `edgeNamespaceSize` and the
exact `shift` source are not yet decoded from the graph header, so this is
documented as a format lead for `xleaks`, not implemented.

## Runtime edge counts

Swizzling `-[VMUDirectedGraph edgeNamespaceSize]` on a `/tmp` copy of
`/usr/bin/leaks` (memgraph input) gives:

```text
third: 41112 edges
first: 833027 edges
```

The decompressed compact payload is:

```text
third: 41113 u32 words (one extra)
first: 833030 u32 words (three extra)
```

so the edge count is not simply `words` or `words - 1`; the header field that
sets `edgeNamespaceSize` is still unidentified.

## Edge count and shift

`referenceDetails` is the same 16-byte-envelope gzip stream as the compact
edge list, and its decompressed length / 4 equals `edgeNamespaceSize`:

```text
first: 3332108 / 4 = 833027
third:  164448 / 4 = 41112
```

The compact payload has 1-3 extra trailing u32 words.  For decoding, the
disassembly derives `shift` from the graph's node namespace size:

```text
shift = 32 - clz(nodeNamespaceSize)
```

(first = 17 bits, third = 16 bits).  This avoids the invalid high destinations
seen with an edge-count-derived shift.

`xleaks` now exposes:

```rust
reference_edge_count()   // referenceDetails uncompressed length / 4
node_namespace_size()
compact_edge_shift()     // 32 - clz(nodeNamespaceSize)
```

## Edge hook attempt

Swizzling `enumerateEdgesWithBlock:` / `enumerateEdgesOfNode:withBlock:` /
`_internalAccessRawEdgesWithBlock:` on a `/tmp` leaks copy produced no calls on
either the third graph or the leaking first graph.  `leaks` therefore reaches
the reference graph through a different enumerator (likely
`VMUGraphEnumerator`/dominator path), not these public edge APIs.  No edge
triples were captured.

## Record semantics

The decoded three-word record is `(edgeID, endpointA, endpointB)`.
`_adjustAdjacencyMap` ignores word 0 except for its `-2`/`-3` sentinel
values, and uses word 1 for the normal direction (word 2 when the graph is
inverted).  Therefore the compact stream yields directed pairs
`(endpointA, endpointB)`; edgeID is the sequential record index.

`MemGraph::compact_edges()` now decodes all 833027 first-graph edges and its
test verifies every endpoint is inside `nodeNamespaceSize`.

## Root node predicate

`_VMUGraphNodeIsRoot(details)` reads `*(u64 *)(details + 8)` and returns true
when:

```c
(hi = value >> 60) == 2 || hi == 3 || hi == 4
|| value == 0x1000000000000000
```

`_VMUCreateRootNodeMarkingMap` enumerates graph objects, calls this predicate,
and marks matching node indices in a bitset.  The raw node `w1` in the
memgraph does not itself satisfy this predicate, so the `details` record
passed to the predicate is a different in-memory view and still needs to be
mapped to the archived node metadata.
