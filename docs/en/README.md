[简体中文](../zh-CN/README.md) | **English**

# `ios-xtools` Technical Documentation

Welcome to the `ios-xtools` documentation suite. Every guide is maintained in 1:1 parity across Simplified Chinese (`docs/zh-CN/`) and English (`docs/en/`); use the language switcher at the top of any page to jump directly to its counterpart.

---

## 1. Architecture & Symbolication

- **[Architecture Overview & Platform Boundaries](architecture/overview.md)**: Workspace layering, separation between live target acquisition and zero-Apple-FFI offline analysis engines, and the macOS / Linux / Windows capability matrix.
- **[Cross-Platform Symbolication & Symbol Server Specification](architecture/symbolication.md)**: The `xsym` resolution engine, `XSYM 1` UUID-sharded symbol store layout, per-segment ASLR rebasing, HTTP/HTTPS symbol-server probe order and disk caching, and all supported symbol input formats (including TSV sidecars).

## 2. Binary & Serialization Formats

- **[`.memgraph` Container & Core Table Specification](formats/memgraph.md)**: `bplist00` v2 and 48-byte `MEMGRAPH` containers, single/double-wrapped 16-byte gzip envelopes, `processGraphInfo`, `objectDetails` delta-coded node tables, 128-byte `regionData` records, `archivedClassInfos` runtime layouts, and embedded `symbolStore` signatures.
- **[Compact Directed Edge List (`compactEdgeList`) Format](formats/compact-edges.md)**: Shift-width derivation (`32 - clz(nodeNamespaceSize)`), compact vs. large edge records, and `referenceDetails` edge-count alignment.
- **[Malloc Stack Logs & `DISKLOGS` Stream Format](formats/stack-logs.md)**: `VMUGraphStackLogReader` lite schema (`backtraceUniquingTableContents` + `nodeToStackIdTable`) vs. full schema (`MslUniquingTable` + `nodeToMSLPayloadTable`), 16-byte parent-chained backtrace frames, appended `DISKLOGS` streams, and high-water mark accounting.

## 3. CLI Tool Reference Guides

- **[`xmalloc_history` Guide](tools/xmalloc-history.md)**: Event listings, stack aggregations, call-tree sort comparators, address/class/size filters, and tree-consolidation modifiers.
- **[`xheap` Guide](tools/xheap.md)**: Class and zone censuses, Darwin `malloc_good_size` buckets, `--guessNonObjects` owner inference, `--layouts` ivar/bitfield decoding, and `--diffFrom` snapshot diffs.
- **[`xleaks` Guide](tools/xleaks.md)**: Root marking, Tarjan SCC retain-cycle leak trees, iOS / macOS `@autoreleasepool` page chains, Lengauer-Tarjan dominator trees, forward/reverse reference tracing, and exit status codes.
- **[`xvmmap` Guide](tools/xvmmap.md)**: Virtual-memory region coalescing rules, shared-cache splitting, physical page ledgers, `-stacks` VM allocation backtraces, and `<address>` queries.
- **[`xfootprint` Guide](tools/xfootprint.md)**: Physical footprint (Dirty / Clean / Reclaimable / Swapped / Wired) accounting rules, multi-graph comparison, `-j` JSON schema and per-segment `offset` calculation, `--vmObjectDirty`, and `--sysFootprint`.
- **[`xsymbols` Guide](tools/xsymbols.md)**: `index` / `inspect` / `check` subcommands, CI symbol archiving workflows, and static HTTP/HTTPS symbol-server deployment.
- **[`xmsl-collector` Guide](tools/xmsl-collector.md)**: Cross-platform `usbmuxd` + Lockdown + DTX `remoteleaks` iOS `.memgraph` capture, local macOS capture, and entitlement requirements.

## 4. Testing & Verification

- **[Testing, Fixture Placement Convention & Differential Verification](testing/verification.md)**: Fresh-clone zero-fixture unit tests, zero-Apple-FFI binary audits, standardized user-supplied `.memgraph` placement rules, `generate-test-memgraphs.sh`, and macOS `/usr/bin` differential verification with upstream nondeterminism normalization.
