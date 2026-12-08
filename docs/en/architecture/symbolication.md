[简体中文](../../zh-CN/architecture/symbolication.md) | **English**

# Cross-Platform Symbolication & Symbol Server Specification

When a `.memgraph` is captured on Windows, Linux, or a clean CI runner—or from a stripped Release iOS build—the snapshot's embedded `symbolStore` frequently lacks app symbols or system framework symbols.

`ios-xtools` solves this through the pure-Rust `xsym` engine and `xsymbols` CLI, enabling complete offline and symbol-server-backed symbolication without macOS or `CoreSymbolication.framework`.

---

## 1. CLI Flags & Environment Configuration

All offline analyzers (`xmalloc_history`, `xleaks`, `xvmmap`, `xheap`, `xfootprint`) and `xsymbols check` accept the same external symbol flags:

```bash
# Pass one or more local symbol stores, files, or HTTP(S) symbol-server base URLs:
xmalloc_history app.memgraph -callTree \
  --symbols https://symbols.example.com \
  --dsym ./MyApp.app.dSYM

xleaks app.memgraph --symbols ./symbol-store --symbols ./MyFramework.framework.dSYM
xvmmap -stacks --symbols ./symbol-store app.memgraph

# Or configure globally via environment variables (comma- or semicolon-separated):
export XTOOLS_SYMBOLS="https://symbols.example.com,./local-dsyms"
export XTOOLS_CACHE_DIR="/tmp/ios-xtools-symcache"   # optional custom HTTP cache directory
xmalloc_history app.memgraph -callTree
```

Resolution precedence:
1. Explicit CLI `--symbols <source>` and `--dsym <path>` arguments (merged in order, filling in or overriding missing embedded symbols).
2. Sources listed in `XTOOLS_SYMBOLS`.
3. Embedded `.memgraph` tables (`details.processGraphInfo.symbolStore` and `regionSymbolNameRanges`).

---

## 2. Standardized Symbol Store Format (`XSYM 1`)

Use `xsymbols index` to extract symbols once from multi-gigabyte Xcode `iOS DeviceSupport` trees, `dyld_shared_cache` files, and `.dSYM` bundles into a compact `LC_UUID`-sharded static directory:

```bash
xsymbols index \
  --out ./symbol-store \
  "~/Library/Developer/Xcode/iOS DeviceSupport/<Device_OS>/Symbols" \
  ./MyApp.app.dSYM \
  ./MyFramework.framework.dSYM
```

### 2.1 Directory Layout

The output store requires zero dynamic server logic and can be hosted directly on Nginx, Caddy, Amazon S3, GCS, OSS, MinIO, or any static CDN:

```text
<store>/
  manifest.tsv
  symbols/
    <uuid[0..2]>/
      <uuid[2..32]>.xsym.gz
```

Here `<uuid>` is the binary's 32-character lowercase dashless hex Mach-O `LC_UUID` (for example, `a1b2c3d4e5f60718293a4b5c6d7e8f90` maps to `symbols/a1/b2c3d4e5f60718293a4b5c6d7e8f90.xsym.gz`).

### 2.2 `XSYM 1` Wire Format

Each gunzipped `.xsym` payload is a line-oriented UTF-8 text file:

```text
XSYM 1
MODULE <uuid_32hex> <arch> <image_name>
SEG <seg_name> <hex_vmaddr> <hex_vmsize>
SYM <seg_index> <hex_offset_in_seg> <hex_size> <symbol_name>
```

- `SEG` declares link-time virtual addresses and sizes for every segment (`__TEXT`, `__DATA`, `__DATA_CONST`, `__DATA_DIRTY`, `__AUTH`, etc.).
- `SYM` records the owning segment index, segment-relative byte offset, symbol byte size, and symbol name (`xsym` automatically demangles C++ Itanium `_Z...` and Swift `$s...` / `_$s...` identifiers when formatting output).

---

## 3. Per-Segment ASLR & `dyld_shared_cache` Rebasing

On iOS and macOS, system images residing inside `dyld_shared_cache` map `__TEXT` separately from `__DATA`, `__DATA_CONST`, and `__AUTH` across disjoint address ranges—meaning the runtime slide is **not a single constant per image**.

At analysis time, `xsym`:
1. Extracts each image's 16-byte `LC_UUID` and per-segment runtime load ranges `[runtime_vmaddr, runtime_vmaddr + vmsize)` from the `.memgraph`'s `SymbolOwner` and `Binary Images` tables.
2. Pairs each static segment in the external symbol file with its matching runtime segment by name, mapping `runtime_addr = runtime_seg_vmaddr + offset_in_seg`.
3. Accurately resolves both `__TEXT` call-stack PCs and `__DATA` / `__DATA_DIRTY` global singleton root pointers in `xleaks` across arbitrary ASLR and shared-cache slides.

---

## 4. HTTP/HTTPS Symbol-Server Probing & Disk Cache

When `--symbols` or `XTOOLS_SYMBOLS` specifies an `http://` or `https://` base URL (`<base>`), `xsym`'s pure-Rust client (`ureq` + `rustls`) probes unresolved image UUIDs in the following order:

1. `<base>/symbols/<u[0..2]>/<u[2..32]>.xsym.gz` (canonical `XSYM 1` sharded layout)
2. `<base>/<u[0..2]>/<u[2..32]>.xsym.gz`
3. `<base>/symbols/<u[0..2]>/<u[2..32]>.sym.gz` / `.xsym` / `.sym`
4. `<base>/buildid/<uuid_32hex>/debuginfo` (`debuginfod`-compatible endpoint)
5. `<base>/<image_name>/<BREAKPAD_ID>/<image_name>.sym` (Mozilla / Breakpad symbol-server layout)

Fetched symbol payloads are persisted locally under `$XTOOLS_CACHE_DIR/<u[0..2]>/<u[2..32]>.symcache` (defaulting to `ios-xtools-symcache` inside the OS temporary cache directory), eliminating redundant network fetches across repeated runs.

---

## 5. Supported Input Formats

`xsym` and `xsymbols` auto-detect six input formats by magic bytes and directory layout:

1. **`XSYM 1` sharded stores and standalone `.xsym` / `.xsym.gz` files**.
2. **`.dSYM` bundles**: Scans `Contents/Resources/DWARF/*`, merges `LC_SYMTAB` with DWARF v2–v5 subprogram ranges (`.debug_info`, `.debug_abbrev`, `.debug_str`, `.debug_line_str`), and resolves Bitcode `__hidden#N_` placeholders via `BCSymbolMaps/<uuid>.bcsymbolmap`.
3. **32/64-bit Mach-O and Universal Fat directories**: Including raw Xcode `iOS DeviceSupport/<Device_OS>/Symbols` trees, synthesizing exact function bounds from `LC_FUNCTION_STARTS` when symbol table entries have zero size.
4. **`dyld_shared_cache_*` images**: Including `.01`..`.99` split subcaches and `.symbols` companion files.
5. **Breakpad `.sym` / `.sym.gz` files**: Parses `MODULE`, `FUNC`, and `PUBLIC` records.
6. **TSV Override Sidecars**: UTF-8 tab-separated text files useful for targeted overrides or migrating historical reports via `scripts/tools/sidecar-from-report.py`:

```text
# 1) ASLR-independent UUID + image-relative offset entry:
sym	<uuid_hex>	<hex_offset>	[hex_size]	<symbol_name>

# 2) Snapshot-specific runtime PC / owner / content overrides:
name	<hex_pc>	<full_name>	<display_name>
owner	<image_tail>	<owner_label>
content	<hex_addr>	[dec_size]	<content_description>
```
