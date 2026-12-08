[简体中文](README.md) | **English**

# xsymbols

Pure-Rust cross-platform CLI tool in `ios-xtools` for indexing symbol stores, inspecting `LC_UUID` metadata, and auditing `.memgraph` symbolication coverage.

## Usage

```bash
# 1. Package .dSYM bundles, Mach-O binaries, Xcode DeviceSupport, or dyld_shared_cache into a UUID-sharded store
xsymbols index --out ./symbol-store ./MyApp.app.dSYM "./DeviceSupport/<Device_OS>/Symbols"

# 2. Inspect image UUIDs and symbol counts inside a .memgraph, .dSYM, Mach-O, or symbol store
xsymbols inspect app.memgraph
xsymbols inspect ./symbol-store

# 3. Check symbol resolution coverage of a local store or HTTP(S) symbol server against a .memgraph
xsymbols check app.memgraph --symbols https://symbols.example.com
```

## Standardized Symbol Store Layout (`XSYM 1`)

Directories produced by `xsymbols index` can be served directly from any static HTTP/HTTPS file host (Nginx / S3 / OSS / MinIO / CDN):

```text
<store_dir>/
  manifest.tsv                             # uuid, arch, image_name, symbol_count
  symbols/
    <uuid[0..2]>/
      <uuid[2..32]>.xsym.gz                # Gzip-compressed segment-aware symbol file (XSYM 1)
```

See [`docs/en/tools/xsymbols.md`](../../docs/en/tools/xsymbols.md) and [`docs/en/architecture/symbolication.md`](../../docs/en/architecture/symbolication.md) for details.

## Verification

```bash
cargo test -p xsymbols
bash crates/xsymbols/verify.sh
```
