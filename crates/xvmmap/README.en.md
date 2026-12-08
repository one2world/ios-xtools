[简体中文](README.md) | **English**

# xvmmap

Pure-Rust cross-platform offline `vmmap` analyzer in `ios-xtools`. Parses virtual-memory region maps, region-coalescing rules, physical page accounting, and VM allocation backtraces from `.memgraph` snapshots.

## Usage

```bash
cargo build --release -p xvmmap
./target/release/xvmmap [options] <memgraph> [<address>]
```

### Common Options

- Default mode: Prints writable/non-writable virtual-memory region tables, legends, and per-category / per-zone summaries.
- `-summary`: Prints only the region-type and Malloc-zone summary tables.
- `-pages`: Displays region sizes in physical page counts instead of byte units.
- `-v` / `-verbose`: Disables coalescing and reveals unused shared-cache regions.
- `-w` / `-wide`: Prints untruncated binary paths and region detail labels.
- `-submap` / `-noCoalesce` / `-allSplitLibs` / `-interleaved` / `-a, -attributes`
- `-sortBySize`: Orders region and summary rows by descending `Dirty + Swapped` size.
- `-stacks` / `-fullStacks`: Appends VM allocation backtraces for tracked regions.
- `--symbols <path|url>` / `--dsym <path>` / `XTOOLS_SYMBOLS`: Resolves `-stacks` frames and mapped symbols via external symbol stores or servers (see [`docs/en/tools/xvmmap.md`](../../docs/en/tools/xvmmap.md)).
- `<address>`: Queries detailed region or heap-allocation metadata containing the target virtual address.

## Verification

```bash
cargo test -p xvmmap
bash crates/xvmmap/verify.sh
```
