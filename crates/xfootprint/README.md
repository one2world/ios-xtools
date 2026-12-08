**简体中文** | [English](README.en.md)

# xfootprint

`ios-xtools` 中的跨平台纯 Rust `footprint` 离线分析工具，支持单图与多图物理内存（PhysFootprint）分类拆解、详细区域账本与结构化 JSON 报告导出。

## 用法

```bash
cargo build --release -p xfootprint
./target/release/xfootprint [options] <memgraph> [<memgraph> ...]
```

### 常用参数

- 默认模式：输出进程物理内存总占用（Footprint）及按类别拆解的 Dirty / Clean / Reclaimable / Regions 汇总表。
- `--noCategories`：仅输出进程总 Footprint 与辅助指标。
- `-f, --format <bytes|pages|formatted>`：切换精确字节数、物理页数或自适应单位显示。
- `--sort <dirty|clean|reclaimable|swapped|wired|regions|category>`：指定分类汇总表排序列（大小写不敏感）。
- `--swapped` / `--wired` / `-w, --wide`：展示 Swapped / Wired 列与完整路径。
- `-v`：输出逐个 VM 区域的详细账本表格及分类汇总。
- `-j, --json <path>`：导出与系统 `footprint -j` 结构兼容的 JSON 报告（配合 `-v` 包含精确 `regions` 与段内 `offset`）。
- `--vmObjectDirty`：启用 VM Object Dirty 统计模式并校验多图分析模式一致性。
- `--sysFootprint`：在 macOS 宿主机上额外采集系统级 Wired / Unwired / Boot Carveout 指标。
- `--symbols <path|url>` / `--dsym <path>`：加载外部符号源辅助镜像元数据解析（详见 [`docs/zh-CN/tools/xfootprint.md`](../../docs/zh-CN/tools/xfootprint.md)）。

## 验证

```bash
cargo test -p xfootprint
bash crates/xfootprint/verify.sh
```
