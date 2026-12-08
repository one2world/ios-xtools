[简体中文](README.md) | **English**

# xmalloc_history

Pure-Rust cross-platform offline `malloc_history` analyzer in `ios-xtools`. Parses Malloc and VM allocation stack logs inside `.memgraph` snapshots on macOS, Linux, and Windows without Apple private frameworks.

## Usage

```bash
cargo build --release -p xmalloc-history
./target/release/xmalloc_history <memgraph> -callTree [options] [<address> ... | <classes-pattern>]
```

### Modes & Common Options

- `-allEvents`: Lists allocation records in sequence with backtraces (supports `-showContent` / `-noContent` / `-readonlyContent`).
- `-allBySize` / `-allByCount`: Aggregates identical backtraces sorted by total bytes or allocation count.
- `-callTree`: Builds hierarchical call-tree aggregations supporting:
  - `-invert`, `-virtual`, `-ignoreThreads`, `-collapseRecursion`
  - `-chargeSystemLibraries`, `-consolidateAllBySymbol`, `-consolidateSystemFramesBySymbol`
  - Single or multiple target addresses (e.g. `0x1003c4000 0x100470000`)
  - Class regex and allocation size-range filters (e.g. `CFData[16k-]`, `malloc[1024]`)
- `-highWaterMark` / `-uniquingTableStats` / `-fullStacks` / `-machineReadableOutput` / `-q`
- `--symbols <path|url>` / `--dsym <path>` / `XTOOLS_SYMBOLS`: External symbol store, `.dSYM`, TSV sidecar, and HTTP(S) symbol-server support (see [`docs/en/tools/xmalloc-history.md`](../../docs/en/tools/xmalloc-history.md)).

## Verification

```bash
cargo test -p xmalloc-history
bash crates/xmalloc-history/verify.sh
bash scripts/verify-no-macos.sh
```
