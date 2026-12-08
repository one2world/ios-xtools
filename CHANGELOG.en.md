[简体中文](CHANGELOG.md) | **English**

# Changelog

All notable changes to `ios-xtools` are documented in this file.

## [0.1.0] - 2026-12-08

### Added

- **`xsym` & `xsymbols`**: Pure-Rust cross-platform symbol engine and CLI (`xsymbols index`, `inspect`, `check`) supporting `LC_UUID`-sharded `XSYM 1` symbol stores (`<store>/symbols/<u[0..2]>/<u[2..]>.xsym.gz`), `.dSYM` bundles (DWARF v2–v5 + `.bcsymbolmap`), 32/64-bit & Universal Fat Mach-O binaries (including Xcode `iOS DeviceSupport`), `dyld_shared_cache` (+ subcaches & `.symbols`), Breakpad `.sym`, TSV overrides, and pure-Rust (`rustls`) HTTP/HTTPS symbol servers with local disk caching (`--symbols`, `--dsym`, `XTOOLS_SYMBOLS`, `XTOOLS_CACHE_DIR`).
- **`xmalloc_history`**: Pure-Rust cross-platform offline reimplementation of `malloc_history` supporting `-allEvents`, `-allBySize`, `-allByCount`, `-callTree` (including single/multiple addresses, class and size-range filters, `-invert`, `-virtual`, `-collapseRecursion`, `-chargeSystemLibraries`, `-consolidateAllBySymbol`, `-consolidateSystemFramesBySymbol`, `-ignoreThreads`, `-highWaterMark`, `-uniquingTableStats`, and external `--symbols` / symbol-server resolution).
- **`xheap`**: Pure-Rust cross-platform offline reimplementation of `heap` supporting class/zone censuses (`-s`, `-H`, `-z`, `-q`, `--showSizes`, `--guessNonObjects`), regex/size `--addresses` filtering, `--layouts=<pattern>` and `--layouts=all` (ObjC / Swift / C++ ivar and bitfield layouts), and `--diffFrom` snapshot comparison.
- **`xleaks`**: Pure-Rust cross-platform offline reimplementation of `leaks` supporting retain-cycle and leak trees, classic `--list`, `--groupByType`, `--nostacks`, `--fullStacks`, `-e/--exclude`, `--autoreleasePools` (iOS & macOS hot-to-cold thread pool chains), `--referenceTree`, `--dominatorTree` (unfiltered, class pattern, and address filters), `--trace` / `--traceTree`, `--debug` inspection modes, `--outputFile`, `--diffFrom`, and external `--symbols` resolution for both code frames and `__DATA` globals.
- **`xvmmap`**: Pure-Rust cross-platform offline reimplementation of `vmmap` supporting full virtual-memory region maps and `-summary`, `-pages`, `-v`, `-w`, `-submap`, `-noCoalesce`, `-allSplitLibs`, `-interleaved`, `-attributes`, `-sortBySize`, `-stacks` / `-fullStacks` VM allocation backtraces (with `--symbols` support), and `<address>` queries.
- **`xfootprint`**: Pure-Rust cross-platform offline reimplementation of `footprint` supporting single- and multi-memgraph physical footprint analysis, Dirty / Clean / Reclaimable / Swapped / Wired category breakdowns, `-f bytes` / `-f pages`, `--sort`, `-w`, `-v` detailed region tables, `-j` JSON export with exact per-segment offsets, `--vmObjectDirty` conflict detection, and macOS `--sysFootprint`.
- **`xmsl-collector`**: Native Rust DVT/DTX `remoteleaks` collector (`--dvt --udid`) for capturing Xcode-compatible `.memgraph` snapshots directly from iOS devices on Windows, Linux, and macOS over `usbmuxd` + Lockdown, plus macOS local `MallocStackLogging` uniquing-table and `.memgraph` capture.
- **Bilingual Documentation, Verification & CI/CD**: 1:1 mirrored Simplified Chinese and English documentation (`docs/zh-CN/` and `docs/en/`), zero-fixture unit tests and portable gates (`scripts/verify-no-macos.sh`, `scripts/verify-portable.sh`), user-supplied `.memgraph` differential suites (`scripts/verify-fast.sh`, `scripts/verify-all.sh`, `scripts/generate-test-memgraphs.sh`), and GitHub Actions multi-platform CI + release packaging workflows.
