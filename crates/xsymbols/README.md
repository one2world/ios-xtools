**简体中文** | [English](README.en.md)

# xsymbols

`ios-xtools` 中的跨平台纯 Rust 符号库打包、镜像 `LC_UUID` 检查与 `.memgraph` 符号覆盖率核验 CLI 工具。

## 用法

```bash
# 1. 将 .dSYM、Mach-O、Xcode DeviceSupport、dyld_shared_cache 打包为规范 UUID 分片符号库
xsymbols index --out ./symbol-store ./MyApp.app.dSYM "./DeviceSupport/<Device_OS>/Symbols"

# 2. 查看 .memgraph、.dSYM、Mach-O 或符号库目录中的 UUID 与符号数量
xsymbols inspect app.memgraph
xsymbols inspect ./symbol-store

# 3. 核验指定符号目录或 HTTP(S) 符号服务器对某个 .memgraph 的符号覆盖情况
xsymbols check app.memgraph --symbols https://symbols.example.com
```

## 规范符号库目录结构（`XSYM 1`）

`xsymbols index` 生成的目录可直接通过任意静态 HTTP/HTTPS 服务（Nginx / S3 / OSS / MinIO / CDN）对外提供符号查询：

```text
<store_dir>/
  manifest.tsv                             # uuid, arch, image_name, symbol_count
  symbols/
    <uuid前2位>/
      <剩余30位>.xsym.gz                   # Gzip 压缩的段感知符号表（XSYM 1）
```

详细说明参见 [`docs/zh-CN/tools/xsymbols.md`](../../docs/zh-CN/tools/xsymbols.md) 与 [`docs/zh-CN/architecture/symbolication.md`](../../docs/zh-CN/architecture/symbolication.md)。

## 验证

```bash
cargo test -p xsymbols
bash crates/xsymbols/verify.sh
```
