# Cross-Platform External Symbolication (`--symbols`, `XTOOLS_SYMBOLS`, `xsymbols`)

All offline analysis tools (`xmalloc_history`, `xleaks`, `xvmmap`, `xheap`, `xfootprint`) support external symbol tables so `.memgraph` files captured on Windows, Linux, or CI hosts (where system `DeviceSupport` or `.dSYM` bundles were absent at capture time) can be symbolicated completely offline or against an HTTP(S) symbol server — without macOS or `CoreSymbolication.framework`.

## CLI & Environment Usage

```bash
# Pass one or more symbol directories, files, or HTTP(S) symbol server URLs:
xmalloc_history app.memgraph -callTree --symbols https://symbols.example.com --dsym ./MyApp.app.dSYM
xleaks          app.memgraph --symbols ./symbol-store --symbols ./UnityFramework.dSYM
xvmmap          -stacks --symbols ./symbol-store app.memgraph

# Or configure globally via XTOOLS_SYMBOLS (separated by ',' or ';'):
export XTOOLS_SYMBOLS="https://symbols.example.com,./MyApp.app.dSYM"
export XTOOLS_CACHE_DIR="/tmp/ios-xtools-symcache"   # optional local HTTP cache dir
xmalloc_history app.memgraph -callTree
```

## Building a Standardized Symbol Server Store (`xsymbols`)

Use `xsymbols` to extract symbols once from Xcode `iOS DeviceSupport`, `dyld_shared_cache`, `.xcarchive` / `.dSYM` bundles (including DWARF v2–v5 and `.bcsymbolmap`), stripped/unstripped Mach-O binaries, or Breakpad `.sym` files into a compact UUID-sharded store:

```bash
# 1. Index iOS DeviceSupport + App dSYMs into a static symbol store
xsymbols index \
  --out ./symbol-store \
  "~/Library/Developer/Xcode/iOS DeviceSupport/iPhone10,3 16.7.16 (20H392)/Symbols" \
  ./MyApp.app.dSYM \
  ./UnityFramework.framework.dSYM

# 2. Inspect store or check resolution coverage against a memgraph
xsymbols inspect ./symbol-store
xsymbols check app.memgraph --symbols ./symbol-store
```

### Standardized Store Layout (`XSYM 1`)

Static directory layout (serve directly with Nginx, S3, GCS, Caddy, or `python3 -m http.server`):

```text
<store>/
  manifest.tsv
  symbols/
    <uuid[0..2]>/
      <uuid[2..32]>.xsym.gz
```

Each `.xsym.gz` stores segment-relative symbol records (`__TEXT`, `__DATA`, `__DATA_CONST`, `__DATA_DIRTY`, `__AUTH`, etc.) keyed by the binary's 16-byte `LC_UUID` (lowercase hex, no dashes). At analysis time, each tool reads the runtime segment load addresses from the `.memgraph`'s `SymbolOwner` table and rebases every segment independently across ASLR and `dyld_shared_cache` slides.

When `--symbols <http(s)://base>` is given, the pure-Rust HTTP/HTTPS client probes:
1. `<base>/symbols/<u[0..2]>/<u[2..]>.xsym.gz`
2. `<base>/<u[0..2]>/<u[2..]>.xsym.gz`
3. `<base>/symbols/<u[0..2]>/<u[2..]>.sym.gz` / `.xsym` / `.sym`
4. `<base>/buildid/<uuid_hex>/debuginfo` (`debuginfod` compatible)
5. `<base>/<image_name>/<BREAKPAD_ID>/<image_name>.sym` (Mozilla/Breakpad symbol server compatible)

Successful responses are cached under `$XTOOLS_CACHE_DIR/<u[0..2]>/<u[2..]>.symcache`.

## Supported Input Formats

`xsym` and `--symbols` auto-detect all of the following without external tools:
1. **`XSYM 1` sharded stores & `.xsym.gz` files**
2. **`.dSYM` bundles** (`Contents/Resources/DWARF/*`, `LC_SYMTAB` + DWARF `.debug_info`/`.debug_abbrev`/`.debug_str`/`.debug_line_str`, `BCSymbolMaps/*.bcsymbolmap`, `Info.plist`)
3. **Mach-O (32/64-bit) & Universal Fat binaries**, including raw Xcode `iOS DeviceSupport/.../Symbols` directories (`LC_SYMTAB` + `LC_FUNCTION_STARTS` boundary sizing)
4. **`dyld_shared_cache_*`** (including `.01`..`.99` subcaches and `.symbols` local symbol files)
5. **Breakpad `.sym` / `.sym.gz` files** (`MODULE`, `FUNC`, `PUBLIC`)
6. **TSV Override Sidecars** (UTF-8 tab-separated text):

```text
# ASLR-independent UUID + offset symbol entry:
sym	<uuid>	<hex_offset>	[hex_size]	<symbol_name>

# Per-graph PC / owner / content overrides:
name	<pc>	<full name>	<display name>
owner	<image tail>	<owner label>
content	<pc>	[size]	<content description>
```
