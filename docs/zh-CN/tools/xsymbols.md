**简体中文** | [English](../../en/tools/xsymbols.md)

# `xsymbols` 使用与部署指南

`xsymbols` 是 `ios-xtools` 的跨平台符号库打包与诊断命令行工具，负责把分散的 `.dSYM`、系统 `iOS DeviceSupport`、`dyld_shared_cache` 与 Breakpad 符号统一索引为标准 `XSYM 1` 分片符号库，供局域网或云端 HTTP/HTTPS 静态符号服务器托管。

---

## 1. 子命令一览

### 1.1 `xsymbols index` — 构建或增量更新 UUID 分片符号库

```bash
xsymbols index --out <store_dir> <input_path> [<input_path> ...]
```

- `<input_path>` 支持混合传入任意数量的目录或单文件：
  - Xcode `iOS DeviceSupport/<Device_OS>/Symbols` 目录
  - App 与动态库 `.dSYM` 包（自动读取 DWARF v2–v5 与 `BCSymbolMaps/*.bcsymbolmap`）
  - 未剥离或半剥离的 Mach-O / Universal Fat 二进制
  - `dyld_shared_cache_*` 主文件（自动关联同目录下的 `.01`..`.99` 子缓存与 `.symbols`）
  - Breakpad `.sym` / `.sym.gz`
- 输出结构：
  - `<store_dir>/manifest.tsv`：汇总所有已索引镜像的 `uuid`、`arch`、`image_name` 与 `symbol_count`
  - `<store_dir>/symbols/<uuid[0..2]>/<uuid[2..32]>.xsym.gz`：按 `LC_UUID` 前两位分片的 Gzip 压缩段感知符号表
- 支持增量运行：对同一 `--out` 目录多次执行 `xsymbols index` 会自动合并并更新 `manifest.tsv`。

### 1.2 `xsymbols inspect` — 查看镜像 UUID 与符号统计

```bash
xsymbols inspect <target_path>
```

可检查 `.memgraph` 快照、`.dSYM` 包、单个 Mach-O 二进制、`XSYM 1` 符号库目录或单个 `.xsym.gz`，打印其中包含的每个模块 `LC_UUID`、CPU 架构、段数量及符号条目总数。

### 1.3 `xsymbols check` — 核验 `.memgraph` 符号覆盖率

```bash
xsymbols check <memgraph> --symbols <store_or_url> [--symbols <extra_source> ...]
```

扫描 `<memgraph>` 中引用的全部二进制镜像 `LC_UUID` 与回溯栈帧 PC：
- 列出每个镜像命中了内置 `symbolStore` 还是外部 `--symbols`（本地目录或 HTTP/HTTPS 符号服务器），或标记为 `MISSING`。
- 输出帧级符号命中率摘要，便于在 CI 或分析前快速确认缺失哪个系统版本或业务模块的 `.dSYM`。

---

## 2. 静态符号服务器部署示例

由于 `XSYM 1` 完全采用确定性静态路径（`<base>/symbols/<u[0..2]>/<u[2..32]>.xsym.gz`），无需编写任何后端 API 服务。

### 示例 A：使用 Nginx 托管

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

### 示例 B：本地快速启动临时 HTTP 符号服验证

```bash
python3 -m http.server 9000 --directory ./symbol-store
# 另一终端（或 Windows / Linux 分析机）：
xmalloc_history app.memgraph -callTree --symbols http://127.0.0.1:9000
```

### 示例 C：对象存储（S3 / OSS / MinIO）

直接将 `./symbol-store/symbols/` 与 `./symbol-store/manifest.tsv` 同步至存储桶前缀：

```bash
aws s3 sync ./symbol-store s3://my-symbol-bucket/ios-xtools/
export XTOOLS_SYMBOLS="https://my-symbol-bucket.s3.amazonaws.com/ios-xtools"
xleaks app.memgraph
```
