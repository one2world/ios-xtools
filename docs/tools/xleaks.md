# `xleaks` inventory / status

Original: `/usr/bin/leaks`; offline input: memory-graph-file.

Current implementation covers the no-leak report shape:

```text
process description
leaks Report Version: 4.0, multi-line stacks
Process <pid>: <n> nodes malloced for <KB> KB
Process <pid>: 0 leaks for 0 total leaked bytes.
```

This is byte-exact on the third fixture (which has no leaks).  The first
fixture reports 50 leaks / 5410144 bytes and is not implemented yet; leak
detection, stack grouping, `--list`, and reference trees; `--outputGraph` is
explicitly unsupported because the analyzer only consumes existing memgraphs
remain to be reconstructed.

## Leak summary implemented

Root nodes are `node_type` 2, 3, or 4 (the in-memory `nodeDetails+8`
predicate), plus the special `0x1000000000000000` word.  Marking is a BFS over
the decoded compact reference edges.

Results:

```text
first: 50 leaks / 5410144 bytes   EXACT
third: 0 leaks / 0 bytes          EXACT
```

The per-leak STACK OF trees / `--list` / reference trees are not implemented;
the summary lines and no-leak report are byte-identical.

## `--list --nostacks` implemented

Leaked nodes are sorted by ascending address.  Each line is:

```text
Leak: <address>  size=<bytes>  zone: <zone>   <label>  <TYPE>  <binary>
```

First graph `--list --nostacks` is byte-identical, including the 50 records;
third remains exact.

`--nostacks` currently prints the correct report header and the flat
size/address sorted root list, but not the reference-tree nesting; its diff
against the reference is 51 lines on the first graph.  `--list --nostacks`
is fully exact.

`--nostacks` now builds a reference forest from leaked-node edges and prints
nested counts, but node-namespace mapping between compact edge endpoints and
the archived node table is not yet exact; only the first large-object roots
match.  `--list --nostacks` remains fully exact.

## `--nostacks` reference forest exact

The reference tree is a BFS shortest-path forest over leaked-node reference
edges, not a single-parent edge walk.  Roots are leaked nodes with no incoming
edge (plus unreachable leftovers); BFS first discovery fixes the CGContext /
CGGStateCreate / CGGStack nesting.  Child lists are emitted size-desc,
address-asc, with blank lines before multi-node roots.

First graph `--nostacks` is now byte-identical; `verify.sh` checks both
`--list` and `--nostacks`.

Default `STACK OF` output still needs frame rendering.  The stack-uniquing
table implementation is now imported into the crate (`uniquing.rs`) so the
next step can resolve each root's `node_to_stack_id` to frame PCs.

## Default STACK OF grouping

Attempting to group reference-tree roots by their own MSL stack ID produced
wrong `STACK OF` sections (first section had one instance instead of three).
The reference groups leaked instances by the allocation stack of the leaked
blocks (or by the leak tree's stack key), not by the root's `node_to_stack_id`.
The wrong implementation was reverted; default output remains summary-only.

The three 288K `ROOT LEAK` nodes (0x12359c000/0x123620000/0x123690000) share
stack ID 245161, so grouping by leaked block stack ID does produce the
reference's `STACK OF 3 INSTANCES`.  The earlier wrong first section was a
group-order issue, not a count issue: root_info was size-sorted.  Default
ordering remains to be matched (likely stack-ID order).

Default STACK section order is not stack-ID sorted.  Extracted first-root
addresses/stack IDs:

```text
0x12359c000  stack 245161
0x119e28000  stack 273681
0x119e00000  stack 484254
0x12e300000  stack  40582
0x12e328000  stack 202889
```

The order is the leak tree/root discovery order, not numeric stack ID; it
still needs the exact roots-vector ordering.

Default section grouping was re-attempted: sorting STACK groups by total bytes
reproduces the reference first section (3 / 864K) and the 640K/320K order,
but frame rendering still differs (trailing space and one symbol offset) and
later trees are not yet exact.  The partial implementation was reverted rather
than emitting wrong default output.

Third graph is now checked in and covered by `--list --nostacks` and
`--nostacks`; zero-leak `--nostacks` emits only the summary line (no TOTAL
tree).

Third-graph default (no leaks) is byte-identical and covered by
`tests/golden/xleaks/third-default.txt`.

Default STACK ordering is defined by
`-[DVT_VMUCallTreeNode comparePuttingRetainCycleNodesAtTop:]`:

```text
retain-cycle trees first
then compareSizeAndCount:
  size desc, count desc
then name compare (parseNameIntoSymbol/library/address)
```

The tree array is built from `rootLeakAddressToStackIDMap`, one call-tree per
stack ID, then `addChildCountsIntoNode` and this selector sort.


## Platform note

The macOS build uses Foundation's `NSMapTable` only to reproduce the original
root-group enumeration order. Non-macOS builds use a deterministic insertion
order fallback, so they can analyze the same memgraph but equal-total root
groups may be ordered differently. All numeric/stack/leak content is unchanged.
