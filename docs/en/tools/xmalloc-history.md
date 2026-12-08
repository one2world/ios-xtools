[简体中文](../../zh-CN/tools/xmalloc-history.md) | **English**

# `xmalloc_history` Guide

`xmalloc_history` is a pure-Rust cross-platform offline implementation of Apple's `malloc_history`, decoding Malloc heap and VM region allocation stack histories from `.memgraph` snapshots.

---

## 1. CLI Syntax & Modes

```bash
xmalloc_history <memgraph> [mode] [options] [<address> ... | <classes-pattern>]
```

### Primary Modes

| Mode | Description |
|---|---|
| `-allEvents` | Prints `ALLOC` / `VM_ALLOC` (and `DISKLOGS` `FREE` / `VM_DEALLOC`) events sequentially with class/content summaries and single-line backtraces |
| `-allBySize` | Aggregates identical stack traces sorted by descending total bytes (tie-broken by descending count) |
| `-allByCount` | Aggregates identical stack traces sorted by descending allocation count (tie-broken by descending bytes) |
| `-callTree` | Renders hierarchical call trees (grouped by thread by default, formatted with 2-character `+ ` / `! ` / `: ` / `\| ` branch markers) |

### Filters & Call-Tree Modifiers

- **Address Filtering**: One or more hex addresses (e.g. `0x104e99a80 0x104ea0000`) select containing live heap blocks or VM regions and aggregate matching records.
- **Class & Size-Range Filtering**: Regex pattern with an optional bracketed byte range (`k` / `m` / `g` suffixes supported), such as `NSConcreteData`, `CFData[16k-]`, or `malloc[64-256]`.
- `-invert`: Inverts the tree so leaf allocation sites appear at the root and callers expand downward.
- `-ignoreThreads`: Merges stacks across all threads instead of grouping under top-level `Thread_<id>` nodes.
- `-collapseRecursion`: Collapses recursive self-calls along each call chain.
- `-chargeSystemLibraries`: Charges allocations inside system libraries to the caller frame that entered system code.
- `-consolidateAllBySymbol` / `-consolidateSystemFramesBySymbol`: Merges sibling frames sharing the same function symbol across distinct PC offsets.
- `-virtual`: Charges VM regions by full `virtual_size` instead of `dirty + swapped - purgable_volatile`.
- `-showContent` / `-noContent` / `-readonlyContent`: Controls class and `CONTENT:` payload annotations.
- `-highWaterMark`: Prints the four peak-memory header lines and renders the high-water live-set call tree.
- `-uniquingTableStats`: Reports slot occupancy and chain depth metrics for the uniquing table.
- `--symbols <path|url>` / `--dsym <path>` / `XTOOLS_SYMBOLS`: Resolves frames against external symbol stores, `.dSYM` bundles, TSV sidecars, or HTTP(S) symbol servers.

---

## 2. Call-Tree Construction & Comparator Semantics

To match `VMUCallTreeRoot` / `VMUCallTreeNode` output deterministically across operating systems, `xmalloc_history` implements Apple's two-level tree comparators:

1. **Root Comparator (`comparePuttingMainThreadFirst:`)**:
   - `Thread_*` nodes representing the main thread (`Main Thread` / `com.apple.main-thread`) sort ahead of all other roots.
   - Remaining roots sort by `(bytes DESC, count DESC)`, tie-breaking by ascending numeric thread ID.
2. **Internal Node Comparator (`compare:`)**:
   - Primary order is `(bytes DESC, count DESC)`.
   - Equal-weight ties compare full label strings lexicographically for zero-address pseudo-nodes (such as `CONTENT:` leaves), or `(symbol_name, image_name, suffix, has_children, address)` for instruction frames.

When comparing against native macOS runs that exhibit pointer-hash ordering variance on equal-weight siblings, `scripts/tools/normalize-calltree.py` canonicalizes contiguous equal-weight sibling runs while preserving exact counts, sizes, and labels.

---

## 3. Exit Codes

| Exit Code | Condition |
|---|---|
| `0` | Report generated successfully |
| `1` | Invalid CLI flag or usage error |
| `255` | Missing/malformed `.memgraph`, unsupported compatibility version, missing stack logs, or live PID passed to offline binary |
