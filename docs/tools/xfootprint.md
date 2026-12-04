# `xfootprint` status

Original: `/usr/bin/footprint`; offline input: memgraph.

Current scaffold emits the header, region-category table and auxiliary lines
from `processGraphInfo` (`physFootprint`, `vmPageSize`, `regionData`,
`regionDataSerializerCompressed`).

Not exact yet:

- category-label normalization differs from the reference
  (`performance tool data`, `page table`, `stack`, ...);
- dirty/clean/reclaim formulas do not yet match (reference zeroes Clean for
  many categories and merges MALLOC_SMALL variants);
- JSON/wide/format/sort/category options are not implemented.

First-step footprint accounting: Dirty now uses `dirty_size + swapped_out_size`
(physical footprint dirty), and basic category normalization (`performance tool
data`, `stack`, `untagged (VM_ALLOCATE)`) is applied.  Clean/reclaimable/
category merging and footprint header are still incorrect; output remains WIP.

Reverse-engineering evidence:

```text
FPMemgraphProcess _populateMemoryRegionWithPageQueries:regionInfo:
```

sets `FPMemoryRegion.dirtySize = regionInfo+0x24` and
`swappedSize = regionInfo+0x20`, then
`_addSubrangesForRegion:purgeState:` splits by page disposition chunks
(`_enumerateDispositionChunks...`) and calls
`FPMemoryRegion addSubrange:memoryTotal:` → `FPRangeList addRange:memoryTotal:`.
Clean/reclaimable are therefore accumulated from the same disposition chunks,
not simple region fields.  Exact xfootprint requires reproducing this chunk
pipeline.

The page-disposition source is live `_mach_vm_page_range_query` in
`FPUserProcess _enumerateDispositionChunksWithStartAddr:pagesToQuery:block:`.
For a memgraph, the equivalent state must come from the archived graph's page
accounting, so reproducing xfootprint requires substituting that archived
disposition source while preserving the chunk→subrange accumulation.

Symbolication.framework is not present as a standalone binary; its image lives
in the dyld shared cache at
`/System/Volumes/Preboot/Cryptexes/OS/System/Library/dyld/dyld_shared_cache_arm64e`.
No `dyld_shared_cache_util` is installed, so the framework's
`VMUProcessObjectGraph` footprint/decomposition implementation cannot be read
directly without a separate cache extractor.  This blocks the remaining
page-disposition reconstruction path.

The shared-cache blocker was removed for analysis: `dsc_extractor.bundle`
(`dyld_shared_cache_extract_dylibs_progress`) successfully extracted the
arm64e cache to `/tmp/Symbolication.framework` (temporary, not committed).  The extracted
`Symbolication.framework` exposes `VMUVMRegion dirtyLength`,
`isReadonlyAndClean`, `pages_swapped_out`, `resident_size`, and
`VMUProcessObjectGraph` footprint accessors.  The remaining work is to map
these to the FP category clean/reclaimable accounting.

Current experimental accounting:

```text
clean = resident of __TEXT/__LINKEDIT/mapped-file regions below 0x180000000
        (non-dyld-shared-cache file-backed pages)
reclaim = purgable_empty_size for all regions
dirty = dirty_size + swapped_out_size
```

This matches the original clean total (62 MB) and IOAccelerator reclaim
(1952 KB) on the first graph, but category counts/order, malloc-zone reclaim,
footprint header, and size formatting still differ.

Additional accounting now in code: footprint header falls back to total
dirty+swapped; size formatting uses KB below 10 MB and floored MB in the
header; empty MALLOC_SMALL/TINY/NANO regions add dirty+swapped to reclaim.
First-graph clean total and IOAccelerator reclaim match, but category counts,
remaining malloc reclaim, and row ordering still differ.

Category normalization now merges `shared memory` into
`untagged (VM_ALLOCATE)` and names `VM_ALLOCATE (reserved)` as
`untagged (VM_ALLOCATE) (reserved)`.  Empty MALLOC_SMALL/TINY/NANO regions
contribute dirty+swapped to reclaim.  Remaining diff is ~58 lines; stack
region count is exactly 2x the number of `Stack` regions in the graph,
suggesting footprint counts subranges rather than regions for stacks.

Category normalization now also maps kernel/stack/guard/unused/submap labels,
preserves first-seen region order, and floors the footer dirty/clean while
keeping reclaim in KB. First-graph diff is down to ~43 lines; remaining
differences are malloc-zone reclaim (864/256/32 KB), __DATA clean 16 KB,
and a few equal-value row-order ties.

Reclaimable now comes from `regionDataExtra` second u64 plus
`purgable_empty_size`; this matches IOAccelerator 1952 KB and
MALLOC_SMALL/TINY/NANO reclaim exactly.  Remaining first-graph diff is ~41
lines: MALLOC_SMALL/NANO dirty rounding, one 16 KB __DATA clean region, and
equal-value row ordering.

The last discrepancy is explained by footprint counting **page-disposition
subranges**, not whole VM regions: a region typed `unused __TEXT` can carry
path `"on dirty page  unused system shared lib __DATA"` and contributes its
16 KB to `__DATA` clean, while stack region counts are exactly 2x the number
of `Stack` regions.  Exact xfootprint therefore requires the subrange
accounting pipeline, not further region-level post-processing.

A path-based adjustment for `"on dirty page  unused system shared lib __DATA"`
was tested but does not generalize to the third graph, so it is not applied.
`STACK GUARD` merges into `stack`, and labels `page table in kernel` /
`Memory Tag N` normalize to `page table` / `tag N`.  First-graph diff is ~41
lines and third-graph ~46; category enumeration order and the remaining
MALLOC/__DATA_CONST differences are unresolved.

A path-targeted clean adjustment was tested but does not generalize across
graphs (`__DATA` vs `__DATA_CONST`), so it was removed.  Current diffs are
first ~41, second ~30, third ~48 lines; remaining differences are subrange
clean/empty classification and equal-value row order.

`footprint -v` exposes the per-region oracle columns:

```text
start - end [object-id]  VRT DRT CLN RCL  tag
```

For `third.memgraph`, graph `regionData` has six `MALLOC_SMALL (empty)`
records while the summary reports three empty regions, so category counts are
aggregated at the zone/subrange level rather than one-per-graph-record.  This
is the remaining blocker for exact output.

## Runtime probe recipe (macOS, /tmp copy only)

Copy `/usr/bin/footprint`, ad-hoc sign it, and inject a pause dylib so LLDB
can attach before summary construction:

```text
DYLD_INSERT_LIBRARIES=/tmp/pause.dylib /tmp/footprint-copy <memgraph>
lldb --attach <pid>
breakpoint set -r _categoriesForObjects
continue
finish
po $x0
```

`$x0` is an `NSDictionary` of category name -> `FPMemoryCategory`.  The
category exposes `totalDirtySize`, `totalSwappedSize`, `totalCleanSize`,
`totalReclaimableSize`, and `totalRegions`.  These are the exact summary
values; the remaining task is deriving them from graph fields.

`FPMemoryCategory addMemoryObject:` is not used on this path, and
`_categoriesForObjects:` does not take an ordinary NSArray argument.

### Page-level region values

Disassembly of `-[FPMemgraphProcess _populateMemoryRegionWithPageQueries:regionInfo:]`
(0x100001d28) shows `FPMemoryRegion.dirtySize` and `swappedSize` are set
from the supplied region-info fields at `+0x24` and `+0x20`; `dirtySize` is
not recomputed from the aggregate graph `regionData` record.  For the first
graph's `0x100800000` MALLOC object the getter reports 45 dirty pages while
the graph record's `dirty_size` is 46 pages, confirming a page-level source.
The raw graph record has no 45/46 page-count field, so matching this summary
requires the page-query regionInfo layer, not just regionData aggregation.


## Platform note

Graph analysis is platform-independent. On non-macOS builds the Mach-based
`--sysFootprint` host-memory path is unavailable and reports that explicitly;
JSON timestamps use a portable wall-clock stamp. macOS output remains
byte-exact.
