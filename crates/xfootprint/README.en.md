[简体中文](README.md) | **English**

# xfootprint

Pure-Rust cross-platform offline `footprint` analyzer in `ios-xtools`. Supports single- and multi-memgraph physical memory (`PhysFootprint`) category breakdowns, per-region ledgers, and structured JSON export.

## Usage

```bash
cargo build --release -p xfootprint
./target/release/xfootprint [options] <memgraph> [<memgraph> ...]
```

### Common Options

- Default mode: Prints total physical memory footprint and Dirty / Clean / Reclaimable / Regions category summary tables.
- `--noCategories`: Prints only top-level footprint and auxiliary summary metrics.
- `-f, --format <bytes|pages|formatted>`: Switches output between exact bytes, page counts, or human-readable units.
- `--sort <dirty|clean|reclaimable|swapped|wired|regions|category>`: Selects the primary sort column (case-insensitive).
- `--swapped` / `--wired` / `-w, --wide`: Includes Swapped / Wired columns and untruncated region paths.
- `-v`: Emits detailed per-region virtual-memory ledger tables alongside category summaries.
- `-j, --json <path>`: Writes structured JSON matching native `footprint -j` schema (including per-region `offset` fields when combined with `-v`).
- `--vmObjectDirty`: Enables VM Object Dirty accounting and validates multi-graph analysis-mode consistency.
- `--sysFootprint`: Queries host-wide Wired / Unwired / Boot Carveout metrics on macOS hosts.
- `--symbols <path|url>` / `--dsym <path>`: Loads external symbol sources for image metadata enrichment (see [`docs/en/tools/xfootprint.md`](../../docs/en/tools/xfootprint.md)).

## Verification

```bash
cargo test -p xfootprint
bash crates/xfootprint/verify.sh
```
