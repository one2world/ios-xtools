**简体中文** | [English](CHANGELOG.en.md)

# 更新日志（Changelog）

本文件记录 `ios-xtools` 的所有重要版本变更。

## [0.1.0] - 2026-12-08

### 新增（Added）

- **`xsym` 与 `xsymbols`**：纯 Rust 跨平台符号解析引擎与符号库 CLI（`xsymbols index`、`inspect`、`check`），支持按 `LC_UUID` 分片的 `XSYM 1` 符号库（`<store>/symbols/<u[0..2]>/<u[2..]>.xsym.gz`）、`.dSYM` 调试包（DWARF v2–v5 与 `.bcsymbolmap`）、32/64 位及 Universal Fat Mach-O（含 Xcode `iOS DeviceSupport`）、`dyld_shared_cache`（含分片子缓存与 `.symbols`）、Breakpad `.sym`、TSV 覆盖表，以及带本地磁盘缓存的纯 Rust（`rustls`）HTTP/HTTPS 符号服务器客户端（`--symbols`、`--dsym`、`XTOOLS_SYMBOLS`、`XTOOLS_CACHE_DIR`）。
- **`xmalloc_history`**：`malloc_history` 的纯 Rust 跨平台离线实现，支持 `-allEvents`、`-allBySize`、`-allByCount`、`-callTree`（含单/多地址查询、类名与大小范围过滤、`-invert`、`-virtual`、`-collapseRecursion`、`-chargeSystemLibraries`、`-consolidateAllBySymbol`、`-consolidateSystemFramesBySymbol`、`-ignoreThreads`、`-highWaterMark`、`-uniquingTableStats`，以及外部 `--symbols` 与符号服务器符号化）。
- **`xheap`**：`heap` 的纯 Rust 跨平台离线实现，支持按类与 Malloc Zone 统计（`-s`、`-H`、`-z`、`-q`、`--showSizes`、`--guessNonObjects`）、类名正则与大小范围 `--addresses` 过滤、`--layouts=<pattern>` 与 `--layouts=all`（ObjC / Swift / C++ 字段偏移与位域布局）以及 `--diffFrom` 双快照增量对比。
- **`xleaks`**：`leaks` 的纯 Rust 跨平台离线实现，支持循环引用与泄漏树、经典 `--list`、`--groupByType`、`--nostacks`、`--fullStacks`、`-e/--exclude`、`--autoreleasePools`（iOS 与 macOS 线程从热到冷自动释放池链）、`--referenceTree`、`--dominatorTree`（全图、类名模式、地址过滤）、`--trace` / `--traceTree`、`--debug` 全子模式、`--outputFile`、`--diffFrom`，以及代码段与 `__DATA` 全局变量的外部 `--symbols` 符号化。
- **`xvmmap`**：`vmmap` 的纯 Rust 跨平台离线实现，支持完整虚拟内存区域映射表及 `-summary`、`-pages`、`-v`、`-w`、`-submap`、`-noCoalesce`、`-allSplitLibs`、`-interleaved`、`-attributes`、`-sortBySize`、`-stacks` / `-fullStacks` VM 分配回溯栈（支持 `--symbols`）以及 `<address>` 查询。
- **`xfootprint`**：`footprint` 的纯 Rust 跨平台离线实现，支持单图与多图物理内存占用分析、Dirty / Clean / Reclaimable / Swapped / Wired 分类拆解、`-f bytes` / `-f pages`、`--sort`、`-w`、`-v` 详细区域账本、`-j` 结构化 JSON 报告（含精确段内 `offset`）、`--vmObjectDirty` 模式一致性校验及 macOS `--sysFootprint`。
- **`xmsl-collector`**：原生 Rust DVT/DTX `remoteleaks` 真机采集器（`--dvt --udid`），支持在 Windows / Linux / macOS 上通过 `usbmuxd` + Lockdown 直连 iOS 设备导出标准 `.memgraph`，以及 macOS 本机 `MallocStackLogging` 唯一化表与 `.memgraph` 采集。
- **双语文档、验证体系与 CI/CD**：完整的中英文 1:1 对照文档体系（`docs/zh-CN/` 与 `docs/en/`）、零外部样本即可运行的单元测试与跨平台验证脚本（`scripts/verify-no-macos.sh`、`scripts/verify-portable.sh`）、用户自备 `.memgraph` 扩展差分套件（`scripts/verify-fast.sh`、`scripts/verify-all.sh`、`scripts/generate-test-memgraphs.sh`）以及 GitHub Actions 多平台构建发布流水线。
