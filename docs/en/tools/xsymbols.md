[简体中文](../../zh-CN/tools/xsymbols.md) | **English**

# `xsymbols` Guide

`xsymbols` is the cross-platform symbol-store indexing and diagnostic CLI in `ios-xtools`. It converts heterogeneous `.dSYM` bundles, Xcode `iOS DeviceSupport` trees, `dyld_shared_cache` images, and Breakpad `.sym` files into standardized `LC_UUID`-sharded `XSYM 1` stores ready for static HTTP/HTTPS hosting.

---

## 1. Subcommands

### 1.1 `xsymbols index` — Build or Incrementally Update a Sharded Store

```bash
xsymbols index --out <store_dir> <input_path> [<input_path> ...]
```

- `<input_path>` accepts any mix of directories and files:
  - Xcode `iOS DeviceSupport/<Device_OS>/Symbols` directories
  - App and framework `.dSYM` bundles (automatically extracting DWARF v2–v5 and `BCSymbolMaps/*.bcsymbolmap`)
  - Unstripped or partially stripped Mach-O / Universal Fat binaries
  - `dyld_shared_cache_*` root files (automatically discovering sibling `.01`..`.99` subcaches and `.symbols` companions)
  - Breakpad `.sym` / `.sym.gz` files
- Output structure:
  - `<store_dir>/manifest.tsv`: Tab-separated index of `uuid`, `arch`, `image_name`, and `symbol_count`
  - `<store_dir>/symbols/<uuid[0..2]>/<uuid[2..32]>.xsym.gz`: Gzip-compressed segment-aware `XSYM 1` symbol files sharded by the first two hex digits of `LC_UUID`
- Incremental updates: Running `xsymbols index` repeatedly against an existing `--out` directory merges new UUID shards and updates `manifest.tsv` idempotently.

### 1.2 `xsymbols inspect` — Inspect Image UUIDs & Symbol Counts

```bash
xsymbols inspect <target_path>
```

Inspects a `.memgraph`, `.dSYM`, Mach-O binary, `XSYM 1` store directory, or standalone `.xsym.gz` file and prints each module's `LC_UUID`, architecture, segment count, and symbol count.

### 1.3 `xsymbols check` — Audit `.memgraph` Symbol Coverage

```bash
xsymbols check <memgraph> --symbols <store_or_url> [--symbols <extra_source> ...]
```

Audits all binary images and backtrace PCs referenced by `<memgraph>`:
- Reports whether each `LC_UUID` resolved from the embedded `symbolStore`, from an external `--symbols` directory or HTTP(S) server, or is `MISSING`.
- Summarizes frame-level resolution percentages so missing OS `DeviceSupport` packs or app `.dSYM` archives are immediately identified.

---

## 2. Static Symbol-Server Deployment Examples

Because `XSYM 1` uses deterministic content-addressed paths (`<base>/symbols/<u[0..2]>/<u[2..32]>.xsym.gz`), any static file server or object store works with zero backend code.

### Example A: Nginx Static Virtual Host

```nginx
server {
    listen 443 ssl;
    server_name symbols.example.com;

    root /var/www/ios-xtools-symbols;
    autoindex off;

    location /symbols/ {
        types { application/octet-stream gz; }
        add_header Cache-Control "public, max-age=31536000, immutable";
    }
}
```

### Example B: Local Ad-Hoc HTTP Server Verification

```bash
python3 -m http.server 9000 --directory ./symbol-store
# From another terminal (or a Windows / Linux workstation):
xmalloc_history app.memgraph -callTree --symbols http://127.0.0.1:9000
```

### Example C: Cloud Object Storage (S3 / GCS / OSS / MinIO)

Sync `./symbol-store` directly to an object-storage prefix:

```bash
aws s3 sync ./symbol-store s3://my-symbol-bucket/ios-xtools/
export XTOOLS_SYMBOLS="https://my-symbol-bucket.s3.amazonaws.com/ios-xtools"
xleaks app.memgraph
```
