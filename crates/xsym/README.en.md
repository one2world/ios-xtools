[简体中文](README.md) | **English**

# xsym

Core pure-Rust cross-platform symbol resolution, per-segment ASLR rebasing, and HTTP/HTTPS symbol-server client library powering `ios-xtools`. Resolves and demangles (C++ Itanium ABI / Swift) virtual addresses inside `.memgraph` snapshots on Windows, Linux, and macOS without `CoreSymbolication.framework`.

## Key Features

- **Automatic Multi-Format Detection**:
  - `XSYM 1` UUID-sharded symbol stores (`<store>/symbols/<u[0..2]>/<u[2..]>.xsym.gz`)
  - `.dSYM` bundles (`LC_SYMTAB`, DWARF v2–v5 `.debug_info`/`.debug_abbrev`/`.debug_str`/`.debug_line_str`, and `BCSymbolMaps/*.bcsymbolmap` Bitcode deobfuscation)
  - 32/64-bit Mach-O and Universal Fat binaries (including Xcode `iOS DeviceSupport/.../Symbols` and `LC_FUNCTION_STARTS` boundary sizing)
  - `dyld_shared_cache_*` (including `.01`..`.99` subcaches and `.symbols` local symbol companions)
  - Breakpad `.sym` / `.sym.gz` files
  - UTF-8 TSV override sidecars (`sym`, `name`, `owner`, `content`)
- **Per-Segment ASLR & Shared-Cache Rebasing**: Computes runtime slides independently across `__TEXT`, `__DATA`, `__DATA_CONST`, `__DATA_DIRTY`, `__AUTH`, and custom segments for both instruction PCs and global variables.
- **Pure-Rust HTTP/HTTPS Symbol Client**: Built on `ureq` + `rustls` (zero system OpenSSL dependency), probing `XSYM 1`, `debuginfod`, and Breakpad layouts with persistent local caching under `XTOOLS_CACHE_DIR`.

## Documentation

- [Cross-Platform Symbolication & Symbol Server Specification](../../docs/en/architecture/symbolication.md)

## Testing

```bash
cargo test -p xsym
```
