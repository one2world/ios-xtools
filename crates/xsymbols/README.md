# xsymbols

`ios-xtools` 中的跨平台纯 Rust 符号表索引打包、镜像 UUID 检查与 `.memgraph` 符号覆盖率核验工具。

## 用法

```bash
# 1. 将 .dSYM、Mach-O、Xcode DeviceSupport、dyld_shared_cache 或已有 memgraph 打包为规范 UUID 分片符号库
xsymbols index --input ./App.app.dSYM --input ./DeviceSupport/Symbols --out ./symbol-store

# 2. 查看 .memgraph、.dSYM、Mach-O 或符号库目录中的 UUID 与符号数量
xsymbols inspect app.memgraph
xsymbols inspect ./symbol-store

# 3. 核验指定符号目录或符号服务器对某个 .memgraph 的符号覆盖情况
xsymbols check --memgraph app.memgraph --symbols https://symbols.example.internal
```

## 规范符号库目录结构

`xsymbols index` 输出的目录可直接挂载或部署到任意静态 HTTP/HTTPS 服务（Nginx / S3 / OSS / MinIO）：

```text
<store_dir>/
  manifest.tsv                             # uuid, name, bundle_id, symbol_count
  symbols/
    <uuid前2位>/
      <剩余30位>.xsym.gz                   # Gzip 压缩的段感知符号表（XSYM v1）
```
