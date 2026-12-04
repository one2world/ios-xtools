# `xvmmap` status

Original: `/usr/bin/vmmap`; offline input: memory-graph-file.

Current crate opens the memgraph and emits the process description plus a
placeholder summary/region table.  The exact `vmmap -summary` totals,
coalescing, region attributes, per-type table and submap/stacks modes are not
implemented yet.  Do not treat this output as compatible.

`xvmmap` now emits a first-cut `-summary` region table from
`regionData`/`regionDataSerializerCompressed`: virtual/resident/dirty/swapped
and counts, with a `0K`/`K`/`M` formatter.  The ReadOnly/Writable summary
lines, malloc-zone subtable, exact column spacing, optional columns and TOTAL
accounting rules are still missing; output is not yet compatible.

The region table now matches reference rows/format for most types (after
4096-byte K threshold and count/suffix spacing), but still lacks the
ReadOnly/Writable header calculations, `unused but dirty shlib __DATA`
special grouping, TOTAL rules, and the MALLOC ZONE subtable.

Further alignment: unused `__AUTH/__TEXT/...` rows are excluded from TOTAL,
G formatting was added, and TOTAL now prints all columns.  Remaining diff is
30 lines: the two summary header lines, one `unused but dirty shlib __DATA`
row, and the MALLOC ZONE subtable.

The ReadOnly library summary line is now exact:

```text
ReadOnly portion of Libraries: Total=860.9M resident=143.1M(17%) swapped_out_or_unallocated=717.8M(83%)
```

It is computed from `__TEXT` + `__LINKEDIT` virtual/resident sizes.
Remaining diff is 28 lines: Writable header, the special
`unused but dirty shlib __DATA` row, TOTAL rules, and MALLOC ZONE subtable.

`VmRegion` now retains the record's protection byte (`0x39`), which
distinguishes `r-x` (5), `r--` (1), and `rw-` (2).  This is the field needed
for the Writable summary; the header formula itself is still unresolved.


### Writable candidate set (third graph)

`protection == 2` regions, excluding the 235552K `Submap`:

```text
Memory Tag 22          65552K
MALLOC_SMALL           29856K
MALLOC_SMALL (empty)   15200K
Stack                   8176K
MALLOC_TINY             4096K
MALLOC metadata          928K
page table in kernel      320K
Kernel Alloc Once          32K
Performance tool data      16K
```

Sum is about 124.7M vs reference Writable Total 122.3M; resident/dirty
also differ slightly.  The precise exclusion/rounding rule is still open.

The MALLOC ZONE subtable is now implemented and byte-identical for the third
graph, including zone virtual/resident/dirty, allocation counts/bytes,
fragmentation percentage and region counts.  Remaining `-summary` diff is:
Writable header, the special `unused but dirty shlib __DATA` row, and the
main table TOTAL details.

The `unused but dirty shlib __DATA` special row is now synthesized from all
`unused ...` regions with dirty bytes, and Performance-tool-data is displayed
but excluded from TOTAL.  This makes the main table TOTAL values and count
exact, and reduces `vmmap -summary` diff to the single Writable header line
(plus its blank line).

### Writable generation function (evidence)

`DVT_VMUVMRegionIdentifier descriptionForRegionTotals:memorySizeDivisor:` at
`0x7091c` generates both summary lines.  The Writable total loop:

```text
for region in regions:
    if region.summarized == 0
       and (region.prot >> 1) & 1 != 0
       and region.external_pager == 0:
        total += region.range.size
        region.summarized = 1
```

So the summary uses `DVT_VMUVMRegion::prot` (not necessarily the raw
record byte), a **summarized** dedup flag, and excludes `external_pager`
regions.  The written/resident/swapped/unallocated values come from the same
loop's accumulators.  This is the first concrete path to the remaining line;
the exact ivar offsets and accumulator formulas still need mapping.

Raw-field mapping from `DVT_VMUVMRegion initWithVMRegionData:`:

```text
raw 0x38 -> object+0x31 = external_pager
raw 0x39 -> object+0x32 = prot
raw 0x44 -> object+0x84 flags
```

`summarized` (object+0x30) is runtime state, not a raw record field.
So Writable's predicate is:

```text
record.prot (0x39) has write bit
&& record.external_pager (0x38) == 0
&& !runtime summarized
```

The remaining 2.4M difference is therefore explained by runtime
`summarized` state (e.g. regions already consumed by the read-only/library
pass or submaps), not by another raw protection field.


`_cumulateLibraries` (0x7178c) only summarizes a region when:

```text
!summarized && region.type == "__TEXT" or "__LINKEDIT" && share_mode == 1
```

So the library pass marks only shared library regions, not every
`__TEXT/__LINKEDIT`.  The Writable loop is independent and still needs its
`external_pager`/`summarized` state modeled.

Correction: raw record offsets map as:

```text
0x14 = prot (object+0x18)
0x18 = maxProt (object+0x1c)
0x38 = external_pager (object+0x31)
0x39 = share_mode (object+0x32)
```

Using `prot (0x14)` write bit and `external_pager (0x38)==0` now gives:

```text
third: total=125232K resident=31728K swapped=0
first: total=1336944K resident=495136K swapped=124848K
```

which matches the reference Writable Total/Resident/Swapped (122.3M/31.0M/0
for third; 1.3G/483.5M/121.9M for first).  Unallocated =
total - resident - swapped also matches.  Only the `written` accumulator
still needs its exact field/formula.

`vmmap -summary` is now byte-identical for the third graph, including the
Writable line.  Writable uses `raw_prot (0x14)`, `external_pager (0x38)`,
and `share_mode`:

```text
total/resident/swapped/unallocated: all eligible regions
written: share_mode==2 ? resident+swapped : shared_now_private
```

First graph still differs because original summary coalesces some MALLOC
metadata/region rows; third has no such overlap.

First-graph refinements: MALLOC_* regions with no live allocation node are
classified `(empty)`; the K/M threshold is 9.5 MiB; VM_ALLOCATE (reserved)
gets its fixed suffix.  Remaining first-graph diff is 62 lines, concentrated
in MALLOC/metadata and MALLOC_LARGE-metadata classification plus one duplicate
__DATA/__OBJC_RW region.

First-graph MALLOC classification:

```text
MALLOC metadata with zone_index == 3 -> MALLOC
MALLOC_LARGE size == 256K -> MALLOC_LARGE metadata
```

This reproduces the reference MALLOC/MALLOC metadata/MALLOC_LARGE metadata
rows.  Remaining first-graph diff is 47 lines: duplicate __DATA/__OBJC_RW
counts and the multi-zone MALLOC ZONE table (dynamic column widths, swapped
and frag values).

First-graph MALLOC rows now split via zone_index == 3 and the 256K
MALLOC_LARGE metadata case.  unused `(dirty|swapped)` rows and conditional
`TOTAL, minus reserved VM space` are included.  Remaining first diff (47
lines) is the multi-zone table's dynamic column width/percent values and two
duplicate region counts.

MALLOC ZONE fragmentation now uses `dirty + swapped - allocated` (ceil percent),
matching first/third zone rows.  Remaining first diff is 47 lines, mainly the
multi-zone table's dynamic column width plus two duplicate region counts.

MALLOC ZONE column width is dynamic: `name_width = max(42, maxZoneName+3)`,
header indent `maxZoneName+4`, with matching header/separator suffix.  Third
graph remains exact; first diff is now 44 lines, only the duplicate
__DATA/__OBJC_RW counts.

`vmmap -summary` is now byte-identical for both first and third graphs,
including dynamic MALLOC ZONE widths, first-graph MALLOC classification,
purgable columns, Writable line, and reserved-VM totals.

`crates/xvmmap/verify.sh` compares first-graph `-summary` against
`tests/golden/xvmmap/first-summary.txt`; third-graph summary was verified
against the local oracle.

The third graph is now checked in as `tests/fixtures/memgraph/third.memgraph`
with `tests/golden/xvmmap/third-summary.txt`; `verify.sh` checks both first
and third summaries.

The second graph is checked in and `-summary` is exact for first, second, and third.
Single-zone summaries omit the closing separator and TOTAL row.
