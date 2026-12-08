[简体中文](README.md) | **English**

# ios-xtools

`ios-xtools` is a pure-Rust, cross-platform iOS / macOS memory profiling, symbol-server, and offline `.memgraph` analysis suite. It reimplements Apple's offline `.memgraph` memory analysis toolchain without any Apple private framework dependencies, alongside a native cross-platform iOS DVT memory-graph collector and a standardized symbol store builder:

```text
xmalloc_history   xheap   xleaks   xvmmap   xfootprint   xsymbols   xmsl-collector
```

All six offline analysis and symbol tools (`xmalloc_history`, `xheap`, `xleaks`, `xvmmap`, `xfootprint`, and `xsymbols`) have **zero Apple PrivateFramework / Objective-C / CoreFoundation / CoreSymbolication dependencies** and compile and run natively on **macOS, Linux, and Windows**. Combined with an HTTP/HTTPS symbol server or local symbol store, `.memgraph` snapshots captured on Windows or Linux can be fully symbolicated and analyzed without any macOS host.

---

## Components

| Binary / Crate | Apple Counterpart | Capabilities | Docs |
|---|---|---|---|
| `xsym` (library) | `CoreSymbolication` | Pure-Rust multi-format symbol resolution (`XSYM 1`, `.dSYM` DWARF v2–v5 + `.bcsymbolmap`, Mach-O / Fat, `iOS DeviceSupport`, `dyld_shared_cache`, Breakpad `.sym`, TSV sidecars), per-segment ASLR rebasing, and HTTP/HTTPS symbol-server client | [crates/xsym](crates/xsym/README.en.md) |
| `xsymbols` | `dsymutil` / symbol store CLI | Indexes system symbols and app `.dSYM` bundles into `LC_UUID`-sharded `XSYM 1` symbol stores, inspects image UUIDs, and audits `.memgraph` symbol coverage (`index` / `inspect` / `check`) | [crates/xsymbols](crates/xsymbols/README.en.md) |
| `xmalloc_history` | `malloc_history` | `-allEvents` / `-allBySize` / `-allByCount` / `-callTree`, single/multi-address queries, class and size-range filters (e.g. `CFData[16k-]`), `-invert` / `-virtual` / `-collapseRecursion` / `-consolidate*`, `-highWaterMark`, `--symbols` / `XTOOLS_SYMBOLS` | [crates/xmalloc-history](crates/xmalloc-history/README.en.md) |
| `xheap` | `heap` | Heap allocation census by class and zone (`-s` / `-H` / `-z` / `-q` / `--showSizes` / `--guessNonObjects`), `--addresses=<regex/size>`, `--layouts=<pattern\|all>` (ObjC / Swift / C++ field and bitfield layouts), `--diffFrom` snapshot comparison | [crates/xheap](crates/xheap/README.en.md) |
| `xleaks` | `leaks` | Retain-cycle and leak trees, `--list`, `--groupByType`, `--autoreleasePools` (including iOS / macOS thread autorelease-pool chains), `--referenceTree`, `--dominatorTree`, `--trace` / `--traceTree`, `--debug`, `--diffFrom`, `--symbols` stack and global symbolication | [crates/xleaks](crates/xleaks/README.en.md) |
| `xvmmap` | `vmmap` | Full virtual-memory region maps and `-summary`, `-pages`, `-v`, `-w`, `-submap`, `-noCoalesce`, `-allSplitLibs`, `-interleaved`, `-attributes`, `-sortBySize`, `-stacks` / `-fullStacks` (with `--symbols`), and `<address>` queries | [crates/xvmmap](crates/xvmmap/README.en.md) |
| `xfootprint` | `footprint` | Single- and multi-graph physical memory footprint (Dirty / Clean / Reclaimable / Swapped / Wired), `-f pages\|bytes`, `--sort`, `-w`, `-v` region tables, `-j` JSON export (with exact per-segment `offset`), `--vmObjectDirty` conflict validation, macOS `--sysFootprint` | [crates/xfootprint](crates/xfootprint/README.en.md) |
| `xmsl-collector` | Instruments `remoteleaks` / `MallocStackLogging` | Direct iOS device `.memgraph` capture over pure-Rust `usbmuxd` + Lockdown + DTX (`--dvt --udid`), plus macOS local process `MslUniquingTable` / `.memgraph` capture | [crates/xmsl-collector](crates/xmsl-collector/README.en.md) |

---

## Quick Start

### 1. Build

Requires a Rust Stable toolchain (1.75+):

```bash
cargo build --release --workspace
```

Release binaries are placed under `target/release/`:
- `target/release/xmalloc_history`
- `target/release/xheap`
- `target/release/xleaks`
- `target/release/xvmmap`
- `target/release/xfootprint`
- `target/release/xsymbols`
- `target/release/xmsl-collector`

### 2. Capture `.memgraph` from a Physical iOS Device (Windows / Linux / macOS)

Connect an iOS device with Developer Mode enabled (with `usbmuxd` or Apple Mobile Device Service running on the host):

```bash
# Launch an app by Bundle ID (automatically injecting MallocStackLogging) and save .memgraph
./target/release/xmsl-collector --dvt --udid <DEVICE_UDID> --bundle com.example.app --out app.memgraph

# Or attach to an already-running PID on the device
./target/release/xmsl-collector --dvt --udid <DEVICE_UDID> --pid <PID> --out app.memgraph
```

Capture a debuggable (`com.apple.security.get-task-allow`) local macOS process:

```bash
./target/release/xmsl-collector --pid <PID> --out local.memgraph --graph
```

### 3. Build a Cross-Platform Symbol Server & Symbolicate Anywhere (No Mac Required)

During CI builds or archive packaging, use `xsymbols` to package system frameworks (`iOS DeviceSupport` / `dyld_shared_cache`) and app `.dSYM` bundles into a static directory that can be hosted on any HTTP/HTTPS server (Nginx / S3 / OSS / MinIO / CDN):

```bash
# 1) Build a UUID-sharded symbol store (<store>/symbols/<uuid[0..2]>/<uuid[2..]>.xsym.gz + manifest.tsv)
./target/release/xsymbols index \
  --out ./symbol-store \
  "~/Library/Developer/Xcode/iOS DeviceSupport/<Device_OS>/Symbols" \
  ./MyApp.app.dSYM \
  ./MyFramework.framework.dSYM

# 2) Audit symbol coverage against a .memgraph
./target/release/xsymbols check app.memgraph --symbols https://symbols.example.com

# 3) Symbolicate directly on Windows, Linux, or macOS against a URL or local symbol store
./target/release/xmalloc_history app.memgraph -callTree --symbols https://symbols.example.com
./target/release/xleaks app.memgraph --symbols https://symbols.example.com

# Or configure globally via environment variables (comma- or semicolon-separated; HTTP hits cache in XTOOLS_CACHE_DIR)
export XTOOLS_SYMBOLS="https://symbols.example.com,./local-dsyms"
./target/release/xmalloc_history app.memgraph -allBySize
```

`--symbols` and `xsymbols` automatically detect **`XSYM 1` sharded stores**, **`.dSYM` bundles**, **Mach-O / `iOS DeviceSupport` trees**, **`dyld_shared_cache_*`**, **Breakpad `.sym`**, and **TSV sidecars**. Every symbol is rebased per segment (`__TEXT`, `__DATA`, `__DATA_CONST`, `__AUTH`, etc.) against runtime ASLR and shared-cache slides.

### 4. Common Offline Analysis Commands

```bash
# Physical memory footprint and JSON export
./target/release/xfootprint app.memgraph
./target/release/xfootprint -v -j footprint.json app.memgraph

# Memory leaks, autorelease pools, reference trees, and dominator trees
./target/release/xleaks app.memgraph
./target/release/xleaks --autoreleasePools app.memgraph
./target/release/xleaks --dominatorTree app.memgraph
./target/release/xleaks --traceTree=0x104e99a80 app.memgraph

# Heap object census, runtime layouts, and snapshot diffs
./target/release/xheap -s -H app.memgraph
./target/release/xheap --layouts=all app.memgraph
./target/release/xheap --diffFrom=baseline.memgraph app.memgraph

# Virtual memory map and VM allocation backtraces
./target/release/xvmmap -summary app.memgraph
./target/release/xvmmap -stacks app.memgraph

# Malloc allocation history and call trees
./target/release/xmalloc_history app.memgraph -callTree -invert
./target/release/xmalloc_history app.memgraph -allBySize
```

---

## Testing & Verification

For privacy and repository hygiene, **no `.memgraph` binary snapshots are committed to git**. All unit tests and default verification gates run out-of-the-box without external fixtures. To run extended `.memgraph` snapshot regressions or byte-exact differential comparisons against macOS `/usr/bin` system tools, place your own `.memgraph` files according to [`tests/fixtures/memgraph/README.en.md`](tests/fixtures/memgraph/README.en.md) (or generate disposable synthetic fixtures locally on macOS via `bash scripts/generate-test-memgraphs.sh`).

```bash
# Full workspace unit tests (Linux / Windows / macOS, zero external fixtures needed)
cargo test --workspace

# Pure-Rust zero-Apple-PrivateFramework dependency audit
bash scripts/verify-no-macos.sh

# Cross-platform portable baseline, xsymbols round-trip, and CLI validation (auto-runs fixture checks if present)
bash scripts/verify-portable.sh

# macOS fast differential verification against /usr/bin native tools
bash scripts/verify-fast.sh

# macOS full differential verification (including live collector integration and iPhone fixture suite)
bash scripts/verify-all.sh
```

---

## Repository Layout

```text
crates/
  xsym/                 Pure-Rust multi-format symbol parser, ASLR rebaser, and HTTP(S) client library
  xsymbols/             UUID-sharded symbol store builder and coverage checker CLI
  xmalloc-history/      Offline malloc_history implementation
  xheap/                Offline heap implementation
  xleaks/               Offline leaks / autoreleasePools / referenceTree / dominatorTree implementation
  xvmmap/               Offline vmmap implementation
  xfootprint/           Offline footprint implementation
  xmsl-collector/       iOS DVT/DTX and macOS MallocStackLogging collector
docs/
  zh-CN/                Simplified Chinese technical docs (architecture, formats, tool guides, testing)
  en/                   English technical docs (1:1 mirrored with docs/zh-CN)
scripts/
  tools/                Call-tree canonicalizer and TSV sidecar migration helpers
  verify-*.sh           Cross-platform and macOS differential verification scripts
  generate-test-memgraphs.sh  Optional macOS helper to generate local synthetic test .memgraph files
tests/
  fixtures/memgraph/    Drop-in directory for user-supplied .memgraph test fixtures (gitignored)
  golden/               Process-independent static golden baselines
```

For detailed specifications and design documentation, see **[`docs/en/README.md`](docs/en/README.md)** (简体中文: **[`docs/zh-CN/README.md`](docs/zh-CN/README.md)**):
- [Architecture Overview & Platform Boundaries](docs/en/architecture/overview.md)
- [Cross-Platform Symbolication & Symbol Server Specification](docs/en/architecture/symbolication.md)
- [`.memgraph` Container & Serialization Format](docs/en/formats/memgraph.md)
- [Compact Directed Edge List (`compactEdgeList`) Format](docs/en/formats/compact-edges.md)
- [Malloc Stack Logs & `DISKLOGS` Stream Format](docs/en/formats/stack-logs.md)
- [Testing, Fixture Placement Convention & Differential Verification](docs/en/testing/verification.md)

## License

Licensed under the [Apache-2.0](LICENSE) License.
