[简体中文](../../zh-CN/tools/xleaks.md) | **English**

# `xleaks` Guide

`xleaks` is a pure-Rust cross-platform offline implementation of Apple's `leaks` tool, supporting reachability leak detection, retain-cycle SCC condensation trees, per-thread autorelease-pool inspection, reference trees, dominator trees, and root-to-object reference traces.

---

## 1. CLI Syntax & Capabilities

```bash
xleaks [options] <memgraph>
```

| Option | Description |
|---|---|
| *(default)* | Performs reachability marking and Tarjan strongly-connected-component (SCC) condensation, printing hierarchical `ROOT LEAK` / `CYCLE` trees with allocation backtraces |
| `--list` | Prints leaked allocations in classic flat-list order |
| `--groupByType` | Aggregates sibling nodes of the same class across leak trees, `--referenceTree`, `--dominatorTree`, and `--autoreleasePools` |
| `--nostacks` / `--fullStacks` | Suppresses allocation backtraces or prints unclipped full backtraces |
| `-e, --exclude <sym>` | Excludes leaks whose allocation stack contains `<sym>` (repeatable) |
| `--autoreleasePools` | Locates and walks per-thread `@autoreleasepool` doubly-linked stack pages from cold to hot, summarizing queued objects inside each `POOL` sentinel |
| `--referenceTree` | Builds a breadth-first spanning reference tree rooted at all process Roots |
| `--dominatorTree[=<filter>]` | Computes the Lengauer-Tarjan memory dominator tree with retained subtree sizes, optionally filtered by class pattern or hex node address |
| `--trace=<address>` | Finds and prints a shortest reference path from a process Root to `<address>` (annotating global variable symbols, stack slots, and ivar names/offsets) |
| `--traceTree=<address>` | Builds an inverted incoming-reference tree showing every direct and transitive holder of `<address>` |
| `--diffFrom=<baseline.memgraph>` | Reports only leaks newly introduced relative to a same-PID baseline snapshot |
| `--conservative` | Treats unaligned or ambiguous pointer-sized values as valid references |
| `--debug=<submode>` | Low-level graph inspection (`histogram`, `layout`, `references`, `contents`, `stacks`, `<address>`, `<pattern>`, `help`) |
| `--outputFile <path>` | Writes the report directly to `<path>` |
| `--symbols <path\|url>` / `--dsym <path>` | Applies external symbol stores or servers to both code frames and `__DATA` / `__DATA_DIRTY` global root pointers |

---

## 2. Key Algorithms

1. **Root Set & Retain-Cycle Condensation Trees**:
   - Seeds reachability from thread stacks, saved register contexts, loaded `__DATA*` segments, and kernel-pinned nodes, traversing strong directed edges.
   - Runs Tarjan's SCC algorithm over the unreachable subgraph: zero-indegree singleton components report as `ROOT LEAK`, while multi-node or self-referential SCCs report as `ROOT CYCLE` / `CYCLE` with rolled-up subtree counts and byte totals.
2. **Cross-Platform iOS / macOS `@autoreleasepool` Page Walking**:
   - Handles both macOS and arm64/arm64e iOS `AutoreleasePoolPage` layouts (validating `0xA1A1A1A1` magic headers, TLS slot `key 43`, and `dyld` `_main_thread` pointers) across empty pools and multi-page nested `POOL_BOUNDARY` sentinels.
3. **Lengauer-Tarjan Dominator Tree**:
   - Connects a synthetic super-root to all process Roots and runs `O(E log V)` Lengauer-Tarjan immediate-dominator resolution to compute exact exclusive retained memory per object.

---

## 3. Exit Codes

Matches `/usr/bin/leaks` exit semantics so CI leak gates work unchanged:

| Exit Code | Condition |
|---|---|
| `0` | Completed cleanly with **zero leaks detected** (or ran a non-leak inspection mode such as `--referenceTree`, `--dominatorTree`, or `--autoreleasePools`) |
| `1` | Completed cleanly and **detected one or more leaked allocations** |
| `2` | Invoked with a live-capture flag (`--outputGraph=<path>`, `--atExit`, etc.) handled by `xmsl-collector` |
| `255` | Invalid CLI usage, unreadable `.memgraph`, cross-PID `--diffFrom` mismatch, or target address not found |
