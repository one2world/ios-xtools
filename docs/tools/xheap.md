# `xheap` inventory (Phase 0)

Original: `/usr/bin/heap`. Offline input: memory-graph-file (memgraph).

## Usage

```text
heap [-sz] [--showSizes] [--noContent] [--addresses=all|<classes-pattern>]
     <process | memory-graph-file>
```

Flags: `-h/--help`, `-s/--sortBySize`, `-H/--humanReadable`, `-z/--zones`,
`--addresses=...`, `--forkCorpse`, `--guessNonObjects`,
`--diffFrom=<memgraph>`, `--layouts=all|<pattern>`, `--noContent`,
`--showSizes`, `--sumObjectFields`, `-q/--quiet`.

## Default output shape (third.memgraph)

```text
Process: hog [56896]
... process header ...
----

Process 56896: 3 zones

All zones: 40868 nodes malloced -
  Sizes: 256KB[1] 8KB[1] ... 16[5]

Found:  164 ObjC classes  45 Swift classes  67 CFTypes
Derived 22 type names for non-objects from allocation backtraces

-----------------------------------------------------------------------
All zones: 40868 nodes (27235392 bytes)

   COUNT      BYTES       AVG   CLASS_NAME              TYPE    BINARY
   =====      =====       ===   ==========              ====    ======
   20000   25600000    1280.0   NSConcreteMutableData (Bytes Storage)  C  Foundation
   ...
```

Key layers:

1. process description header (same memgraph process description as
   `xmalloc_history`);
2. zone count from `processGraphInfo.zoneNames` (third: 3);
3. live node count and size histogram;
4. object type census (ObjC/Swift/CFTypes counts);
5. derived non-object type count from allocation backtraces;
6. grouped class table:
   - count, total bytes, average bytes;
   - class name;
   - type (`ObjC`, `Swift`, `CFType`, `C`, `C++`, `<unknown>`);
   - binary name.

## Captured oracle outputs

- `tests/golden/xheap/third-*.txt`
  - default, `-q`, `-s`, `-H`, `-z`, `--showSizes`
- `tests/golden/xheap/first-*.txt`
  - same variants on `tests/fixtures/memgraph/first.memgraph`

Line counts:

```text
third: default 96, -q 75, -s 96, -H 96, -z 119, --showSizes 142
first: default 1277, -q 1261, -s 1277, -H 1277, -z 1397
```

## Open implementation questions

- zone assignment per node (the Rust node table currently exposes address,
  size, type and class index; the original's `VMUNodeDetails` zone index must
  be located);
- exact class-info name construction (`NSConcreteMutableData (Bytes Storage)`
  style);
- non-object type derivation from backtraces;
- sort order and ties;
- `--addresses`/`--layouts`/`--sumObjectFields` schemas;
- `--diffFrom` object matching.

These are the next reverse-engineering targets before writing the heap
classifier.

## Current implementation status

`crates/xheap` now reproduces:

- process description header;
- `Process <pid>: <n> zones`;
- live malloc-node count;
- complete size histogram, including `KB` formatting;
- class census rows with count/bytes/avg/class/type/binary;
- `-q`.

Header and histogram are byte-exact on the first fixture.  The census
top rows match the oracle, but the class-universe counters
(`Found: ... classes`) and zone assignment are still under investigation;
the current class-info table contains extra entries relative to `heap`'s
counts.

## Class-universe investigation

Counts from the decoded `archivedClassInfos`:

```text
all records by type:       1320 ObjC, 12 Swift, 123 CFTypes
distinct display names:    1191 ObjC, 12 Swift,  92 CFTypes
distinct class_name:       1226 ObjC, 12 Swift,  92 CFTypes
```

Reference `heap` reports:

```text
1225 ObjC, 10 Swift, 123 CFTypes
Derived 445 non-object type names
```

So the reference is not simply counting all archive records nor distinct
names; ObjC class_name is closest (off by one), while CFTypes matches the
total record count.  The filtering rule and the 445 backtrace-derived names
remain to be located before committing a formula.

## `realizedClasses` evidence

`/usr/bin/heap`'s class counters go through
`VMUProcessObjectGraph.realizedClasses`; the framework implementation simply
returns `VMUObjectGraph.indexedClassInfos`.  It does not use the complete
`archivedClassInfos` array directly.

Current archive stats confirm the difference:

```text
archive totals:       1320 ObjC, 12 Swift, 123 CFTypes
distinct class_name:  1226 ObjC, 12 Swift,  92 CFTypes
reference:            1225 ObjC, 10 Swift, 123 CFTypes
```

The serializer's indexed/realized class selection (and its flags) is the
remaining piece; no approximation is committed.

## Realized class filter solved

Every class record has an id at offset 0.  Referenced/realized records have a
non-zero id; `realizedClasses` omits id-0 records.  Filtering `record_id != 0`
reproduces the reference counters exactly:

```text
Found:  1225 ObjC classes  10 Swift classes  123 CFTypes
```

The Rust parser now retains `record_id`.  The derived non-object count (445)
is still separate.

## Census grouping progress

Grouping rows by `(display_name, class_name)` plus realized filtering gives:

```text
Found counters exact
CFString 36611 exact
NSDictionary rows 585 / 12 / 7 exact
```

Remaining duplicate-name differences (e.g. `__NSMallocBlock__` 239 + 22) suggest
the reference also separates some rows by a property not yet decoded,
most likely zone identity; this is the same open zone question as `-z`.

## Zone / derived-name investigation

- The high 10 metadata bits above the class index are zero for every live
  malloc node in both fixtures; zone is not stored there.
- `nodeLabels` contains no `non-object` labels, so `Derived 445` is computed
  from allocation backtraces at heap time, not read from the graph labels.
- Therefore zone identity and derived names require decoding a separate
  `VMUNodeDetails`/stack path; the current census remains zone-agnostic.

## Zone identity solved

Each malloc node belongs to the first `regionData` record that contains its
address; that record's `zone_index` maps to `processGraphInfo.zoneNames`.

For the third graph this gives exactly the reference split:

```text
zone 0 (DefaultMallocZone):                490 nodes
zone 1 (MallocStackLoggingLiteZone):     40378 nodes
```

So `-z` can group nodes by `region.zone_index`.  The default aggregated table
is *not* grouped by zone (splitting by zone made CFDictionary storage rows
wrong), so the remaining duplicate class rows have another cause.

## Zone overall size

Summing `regionData.size` by `zone_index` reproduces the reference `-z`
capacity line exactly for the third graph:

```text
Default zone:        20627456 bytes = 20144KB
MallocStackLogging: 30474240 bytes = 29760KB
```

So `-z` can use:

```text
overall_size[zone] = sum(region.size where region.zone_index == zone)
allocated[zone]    = sum(node.size for nodes in that zone)
percent            = allocated * 100 / overall_size
```

No live zone introspection is needed for the offline path.

## `-z` implemented

`xheap -z` now emits:

- per-zone `Overall size` from summed region sizes;
- per-zone node counts and allocated bytes/capacity percentage;
- per-zone size histograms;
- all-zones histogram;
- per-zone class tables, including empty-zone table headers.

Third graph: the only remaining output difference is `Derived` and the
known duplicate class rows.  First graph `-z` is likewise identical apart
from those two issues.

## Census grouping solved

The reference groups a class row as:

- realized record (`record_id != 0`): by record id;
- unrealized record (`record_id == 0`): by `(class_name, binary_name)`.

Rows are then sorted by count (or bytes with `-s`), bytes, and class name.
With this, default and `-z` first/third outputs differ from the reference only
in the `Derived ...` line.

## Status after grouping fix

`first` and `third` default / `-q` / `-s` / `-z` outputs now differ from the
reference only in the `Derived ...` line (16 and 11 diff lines respectively).

`-H` is not yet exact: byte/sq totals are humanized, but the AVG column needs
a separate formatter (reference keeps one-decimal raw averages for small
values and uses K/M for larger ones).

## `-H` exact

Heap's human-readable byte/AVG formatter uses a 4096-byte threshold:

- below 4096: raw bytes / one-decimal raw average;
- above: rounded `K`, one-decimal `M`/`G`.

With the correct spacing, `-H` on the first fixture also differs only in the
`Derived` line.

## Derived count exclusions

Measured on first/third:

```text
id-0 class records:        738 / 61
distinct id-0 names:       655 / 61
nodes using id-0 classes: 109818 / 20800
distinct names on nodes:    646 / 40
```

None matches `Derived 445 / 22`, so the count is not a property of the
archived id-0 class set.  It must be produced by heap's allocation-backtrace
name derivation (VMUClassInfo.isDerivedFromStackBacktrace), which is not yet
decoded offline.

## Derived solved

`classInfosDerivedFromStackBacktraces` is an `NSIndexSet` inside the
`archivedClassInfos` keyed archive (not a class record field).  The index set's
`NSLength` is the derived-name count:

```text
first: 445
third: 22
```

`xheap` now parses that index set, and with the trailing blank line the whole
default / `-q` / `-s` / `-H` / `-z` output is byte-identical on the first
fixture; third default and `-z` are byte-identical too.

## `--addresses` implemented

`--addresses=all` and `--addresses=<class>` with `--noContent` are
byte-identical on the third graph (default address order).  `--sortBySize`
still differs in tie ordering.

## `--addresses -s` tie observation

For equal-size objects the reference order is not address or node-index
order.  Example 64-byte CFData addresses map to node indices:

```text
0xa1ec60280 idx 1466
0xa1ec60080 idx 1458
0xa1ec60400 idx 1472
0xa1ec60580 idx 1478
...
```

but the reference keeps that hash/enumeration order.  `xheap` currently
tie-breaks by class name and address, leaving 48 lines of `-s` difference.

## Acceptance

`crates/xheap/verify.sh` checks default, `-q`, `-s`, `-H`, and `-z` byte-for-byte
against the first fixture.  It currently reports 5/5 PASS.

`--addresses=all -s` is byte-identical on the first graph and is checked by a
SHA-256 acceptance entry in `crates/xheap/verify.sh` (117,820 lines).

Both `--addresses=all` and `--addresses=all -s` are exact on the first graph
and locked by SHA-256 checks in `crates/xheap/verify.sh`.

`--addresses=<class-pattern>` is also exact; `--addresses=CGContext` is a
small golden check in `crates/xheap/verify.sh`.

The checked-in third graph is now covered for default, `-q`, `-s`, `-H`,
`-z`, and `--addresses=CGContext` by `verify.sh`.

`--addresses` now emits `nodeContentLabels` content strings (CFData, dispatch
queues).  First-graph `--addresses=all` remains exact.  Third-graph content
lines are present but their equal-size ordering still differs (48 lines).

Content labels sort after size/class by the **content label text** itself
(lexicographic), which makes both first and third `--addresses=all -s`
byte-identical.  Third output is now locked by SHA-256 in `verify.sh`.

Third-graph `--addresses=all` (unsorted) is also exact and SHA-256 locked.

`--addresses=all` and `--addresses=all -s` are now exact for the second graph as well.


## Platform note

macOS uses libSystem `malloc_good_size`. Other platforms use a portable
rounding implementation for the `--layouts` allocation-size column; layout
fields/counts are platform-independent. macOS regression remains byte-exact.
