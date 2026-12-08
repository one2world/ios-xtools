[简体中文](../../zh-CN/tools/xvmmap.md) | **English**

# `xvmmap` Guide

`xvmmap` is a pure-Rust cross-platform offline implementation of Apple's `vmmap` tool, inspecting virtual address space maps, physical page accounting (Virtual / Resident / Dirty / Swapped), region coalescing, and VM allocation backtraces inside `.memgraph` files.

---

## 1. CLI Syntax & Options

```bash
xvmmap [options] <memgraph> [<address>]
```

| Option | Description |
|---|---|
| *(default)* | Prints non-writable and writable region tables, protection/sharing-mode legends (`SM=COW/PRV/SHM/...`), and per-category / per-zone summary tables |
| `-summary` | Prints only the region-category and Malloc-zone summary tables |
| `-pages` | Formats size columns as physical page counts (`bytes / vmPageSize`) rather than `K`/`M`/`G` byte units |
| `-v`, `-verbose` | Disables region coalescing and reveals unused `dyld_shared_cache` gap regions |
| `-w`, `-wide` | Prints untruncated image file paths and region detail annotations |
| `-noCoalesce` | Prevents merging adjacent VM regions that share identical permissions, sharing mode, and category |
| `-interleaved` | Prints all regions in a single ascending virtual-address table instead of splitting non-writable and writable tables |
| `-submap` | Includes VM submap entries |
| `-allSplitLibs` | Expands all split-library shared-cache segments |
| `-a`, `-attributes` | Displays extended VM region attribute columns |
| `-sortBySize` | Orders region and summary rows by descending `Dirty + Swapped` byte totals |
| `-stacks` / `-fullStacks` | Prints `mmap` / `vm_allocate` backtraces for tracked VM regions via `VMUGraphStackLogReader` |
| `--symbols <path\|url>` / `--dsym <path>` | Resolves `-stacks` / `-fullStacks` frames via external symbol stores or HTTP(S) symbol servers |
| `<address>` | Single-address query: locates and describes the enclosing VM region (and containing Malloc heap node, if any) |

---

## 2. Core Implementation Details

- **Region Coalescing**: In default mode, `xvmmap` mirrors `VMUVMRegionIdentifier` coalescing predicates—combining contiguous regions with matching `rwx/rwx` protections, sharing modes (`SM`), and category/image ownership while summing exact underlying `VIRTUAL`, `RESIDENT`, `DIRTY`, `SWAPPED`, and `VOLATILE` bytes in summary tables.
- **Home-Directory Redaction**: Supports native `/Users/.../` path normalization rules so exported reports avoid leaking local developer home paths.

---

## 3. Exit Codes

| Exit Code | Condition |
|---|---|
| `0` | Region report or address query completed successfully |
| `1` / `255` | Invalid CLI option, malformed `.memgraph`, or live PID/process name passed to offline analyzer |
