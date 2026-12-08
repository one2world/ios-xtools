[简体中文](README.md) | **English**

# xheap

Pure-Rust cross-platform offline `heap` analyzer in `ios-xtools`. Performs exact censuses of heap allocations, Malloc zones, ObjC / Swift / C++ class instances, and runtime field layouts inside `.memgraph` files.

## Usage

```bash
cargo build --release -p xheap
./target/release/xheap [options] <memgraph>
```

### Common Options

- Default mode: Summarizes class totals and Malloc zones ordered by descending instance count.
- `-s` / `--sortBySize`: Orders tables by descending total byte size.
- `-H` / `--humanReadable`: Formats byte totals using human-readable units (`K` / `M` / `G`).
- `-z` / `--zones`: Emits per-zone size histograms and class breakdowns.
- `--showSizes`: Splits class summaries into `(class, allocation_size)` rows.
- `--guessNonObjects`: Infers likely owning classes for raw non-object allocations via incoming pointer edges.
- `--addresses=all|<pattern>`: Lists all live allocation addresses matching a class regex and optional size range (e.g. `CGContext`, `malloc[1k-4k]`).
- `--layouts=all|<pattern>`: Prints runtime ivar offsets, bitfields, Swift / ObjC ownership qualifiers, and anonymous union layouts.
- `--diffFrom=<baseline.memgraph>`: Reports only allocations added relative to a same-PID baseline snapshot.
- `--symbols <path|url>` / `--dsym <path>`: Loads external symbol sources for pointer/symbol attribution (see [`docs/en/tools/xheap.md`](../../docs/en/tools/xheap.md)).
- `-q` / `--quiet`: Suppresses the process header block.

## Verification

```bash
cargo test -p xheap
bash crates/xheap/verify.sh
```
