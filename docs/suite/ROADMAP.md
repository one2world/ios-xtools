# Reconstruction roadmap

## Completed & Regression-locked (Phase 1 Offline Suite)

```text
xmalloc_history  first/second/third + iPhone graph: allEvents, allBySize,
                 allByCount, callTree (single & multi-address + all modifiers),
                 class/size patterns, highWaterMark, uniquingTableStats,
                 error/abort matrix, pure-Rust linkage gate
xheap            first/second/third + iPhone graph: default, -q, -s, -H, -z,
                 --addresses (regex + size ranges + zone combos), --showSizes,
                 --guessNonObjects, --layouts=<pattern>, --layouts=all,
                 --diffFrom (same-file, same-inode, cross-PID, same-PID diff),
                 single/double-hyphen CLI options, error matrix
xleaks           first/second/third + iPhone graph: default leak trees, --list,
                 --nostacks, -q, --groupByType, -e/--exclude,
                 --autoreleasePools (iOS non-empty chains & macOS empty pools),
                 --referenceTree, --dominatorTree (unfiltered/pattern/address),
                 --debug (all sub-modes), --trace & --traceTree (0-root &
                 non-zero-root exact node binary search), --outputFile,
                 --diffFrom, --conservative, CLI/error matrix
xvmmap           first/second/third + iPhone graph: default map & -summary,
                 -pages, -v, -w, -submap, -noCoalesce, -allSplitLibs,
                 -interleaved, -attributes, -sortBySize, -stacks/-fullStacks,
                 <address> queries, CLI/error matrix
xfootprint       first/second/third + iPhone graph: single & multi-memgraph
                 summary, --noCategories, -f pages/bytes, --sort (incl. byte-
                 exact category), --swapped, --wired, -w, -v, -w -v, -j/--json
                 (all region offsets exact), --vmObjectDirty & conflict checks,
                 --sysFootprint, getopt_long_only CLI/error matrix
xmsl-collector   strict CLI validation, local Mach-port MslUniquingTable &
                 memgraph end-to-end capture, iOS DVT SerializedGraph capture
```

## Proven Original Nondeterminism

- `/usr/bin/footprint` equal-value category row order and JSON dictionary key order vary across runs due to Objective-C pointer-hash iteration; regression tests compare byte-identical output on deterministic modes (`--sort category`, `-v` region table, diagnostics) and normalized tie/JSON structures where the system tool varies.
- `/usr/bin/vmmap -sortBySize` equal-size summary ties are similarly normalized while all other `xvmmap` modes and region tables are compared byte-for-byte (`cmp -s`).

## Future Optional Work (Phase 2, Out of Current Offline Scope)

- Optional consolidation of independently reconstructed per-tool memgraph/symbolication modules into shared internal crates now that behavioral equivalence is locked (`AGENTS.md` §1a).
- Optional live-PID / `--outputGraph` / `--atExit` process-attach integration delegating directly to `xmsl-collector`.
