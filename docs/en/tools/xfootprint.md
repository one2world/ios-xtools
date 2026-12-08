[简体中文](../../zh-CN/tools/xfootprint.md) | **English**

# `xfootprint` Guide

`xfootprint` is a pure-Rust cross-platform offline implementation of Apple's `footprint` utility. It computes physical memory footprint (`PhysFootprint`—the primary metric governing iOS Jetsam limits), breaks down physical pages by category, aggregates multiple snapshots, and exports structured JSON reports.

---

## 1. CLI Syntax & Options

```bash
xfootprint [options] <memgraph> [<memgraph> ...]
```

| Option | Description |
|---|---|
| *(default)* | Prints single- or multi-graph total physical `Footprint`, `Peak`, and per-category `Dirty` / `Clean` / `Reclaimable` / `Regions` tables (sorted by descending `Dirty` bytes) |
| `--noCategories` | Prints only top-level process footprint and auxiliary summary metrics |
| `-f, --format <fmt>` | Output unit format: `formatted` (default `KB`/`MB`/`GB`), `bytes` (exact integer bytes), or `pages` (divided by snapshot `vmPageSize`) |
| `--sort <column>` | Primary sort column (case-insensitive): `dirty`, `clean`, `reclaimable`, `swapped`, `wired`, `regions`, or `category` |
| `--swapped` / `--wired` | Adds explicit `Swapped` (compressed/swapped) or `Wired` columns |
| `-w, --wide` | Prints untruncated category labels and binary paths |
| `-v` | Emits detailed per-VM-region physical ledger tables alongside category summaries |
| `-j, --json <path>` | Exports structured JSON matching native `footprint -j` schema (including `processes[*].regions` and exact segment `offset` values when combined with `-v`) |
| `--vmObjectDirty` | Enables VM Object Dirty accounting and enforces mode consistency across multi-graph inputs |
| `--minFootprint <bytes>` | Filters out processes below the specified byte threshold in multi-graph runs |
| `-p, --proc <name>` / `--pid <pid>` | Filters multi-snapshot inputs by process name or PID |
| `--sysFootprint` | Queries live host kernel Wired / Unwired / Boot Carveout counters on macOS hosts |
| `--symbols <path\|url>` / `--dsym <path>` | Loads external symbol stores to enrich mapped segment metadata |

---

## 2. Core Implementation Details

- **Physical Footprint Accounting**: Tracks `Dirty + Swapped` memory (excluding volatile purgeable pages while incorporating kernel ledger `physFootprint` entries such as IOKit / IOSurface allocations), matching iOS Jetsam accounting.
- **Exact Per-Region JSON `offset` Calculation**: Under `-v -j <file.json>`, `xfootprint` correlates `SymbolOwner` segment tables, `dyld_shared_cache` bounds, and Malloc zone metadata to compute exact byte `offset` fields across `__TEXT`, `__DATA`, `__LINKEDIT`, and shared-cache regions.
- **Deterministic Tie-Breaking**: Whereas `/usr/bin/footprint` iterates `NSDictionary` buckets hashed by ASLR object pointers (causing equal-value category rows to permute randomly across runs), `xfootprint` applies deterministic lexicographical category tie-breaking.

---

## 3. Exit Codes

| Exit Code | Condition |
|---|---|
| `0` | Text or JSON report generated successfully |
| `64` (`EX_USAGE`) | Invalid CLI syntax or unknown `--sort` column |
| `66` (`EX_NOINPUT`) | Missing/malformed `.memgraph` or live PID/process name passed in offline mode |
