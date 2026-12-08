**简体中文** | [English](README.en.md)

# ios-xtools

`ios-xtools` 是一套使用纯 Rust 实现的跨平台 iOS / macOS 内存性能采集、符号服务与离线分析工具集。它在不依赖 Apple 私有框架的前提下完整实现了 `.memgraph` 内存快照的离线解析能力，并提供跨平台直连 iOS 真机的原生 DVT 内存图采集器与标准符号库工具：

```text
xmalloc_history   xheap   xleaks   xvmmap   xfootprint   xsymbols   xmsl-collector
```

其中 6 个离线分析与符号工具（`xmalloc_history`、`xheap`、`xleaks`、`xvmmap`、`xfootprint`、`xsymbols`）**零 Apple 私有框架 / Objective-C / CoreFoundation / CoreSymbolication 依赖**，可在 **macOS、Linux、Windows** 上直接编译运行；配合 HTTP/HTTPS 符号服务器或本地符号目录，无需 macOS 环境即可完成跨平台采集 `.memgraph` 的完整符号化分析。

---

## 组件一览

| 二进制 / 库 | 对应系统工具 | 核心能力 | 文档 |
|---|---|---|---|
| `xsym`（库） | `CoreSymbolication` | 纯 Rust 多格式符号解析（`XSYM 1`、`.dSYM` DWARF v2–v5 + `.bcsymbolmap`、Mach-O / Fat、`iOS DeviceSupport`、`dyld_shared_cache`、Breakpad `.sym`、TSV sidecar）、按段 ASLR 重定位与 HTTP/HTTPS 符号服务器客户端 | [crates/xsym](crates/xsym/README.md) |
| `xsymbols` | `dsymutil` / 符号库管理 | 将系统符号与业务 `.dSYM` 打包为按 `LC_UUID` 分片的标准符号库（`XSYM 1`），并支持镜像检查与 `.memgraph` 符号覆盖率核验（`index` / `inspect` / `check`） | [crates/xsymbols](crates/xsymbols/README.md) |
| `xmalloc_history` | `malloc_history` | `-allEvents` / `-allBySize` / `-allByCount` / `-callTree`、单/多地址回溯、类与大小范围过滤（如 `CFData[16k-]`）、`-invert` / `-virtual` / `-collapseRecursion` / `-consolidate*`、`-highWaterMark`、`--symbols` / `XTOOLS_SYMBOLS` | [crates/xmalloc-history](crates/xmalloc-history/README.md) |
| `xheap` | `heap` | 堆分配按类与 Zone 统计（`-s` / `-H` / `-z` / `-q` / `--showSizes` / `--guessNonObjects`）、`--addresses=<regex/size>`、`--layouts=<pattern\|all>`（ObjC / Swift / C++ 字段与位域布局）、`--diffFrom` 快照增量对比 | [crates/xheap](crates/xheap/README.md) |
| `xleaks` | `leaks` | 循环引用与泄漏树、`--list`、`--groupByType`、`--autoreleasePools`（含 iOS / macOS 线程自动释放池链）、`--referenceTree`、`--dominatorTree`、`--trace` / `--traceTree`、`--debug`、`--diffFrom`、`--symbols` 栈帧与全局变量符号化 | [crates/xleaks](crates/xleaks/README.md) |
| `xvmmap` | `vmmap` | 虚拟内存区域完整映射与 `-summary`、`-pages`、`-v`、`-w`、`-submap`、`-noCoalesce`、`-allSplitLibs`、`-interleaved`、`-attributes`、`-sortBySize`、`-stacks` / `-fullStacks`（支持 `--symbols`）及 `<address>` 查询 | [crates/xvmmap](crates/xvmmap/README.md) |
| `xfootprint` | `footprint` | 单图与多图物理内存占用（Dirty / Clean / Reclaimable / Swapped / Wired）、`-f pages\|bytes`、`--sort`、`-w`、`-v` 区域账本、`-j` JSON 报告（含精确段内 `offset`）、`--vmObjectDirty` 冲突校验、macOS `--sysFootprint` | [crates/xfootprint](crates/xfootprint/README.md) |
| `xmsl-collector` | Instruments `remoteleaks` / `MallocStackLogging` | 通过原生 Rust `usbmuxd` + Lockdown + DTX 协议直连 iOS 真机拉起或附加进程并导出 `.memgraph`（`--dvt --udid`），以及 macOS 本机进程 `MslUniquingTable` / `.memgraph` 采集 | [crates/xmsl-collector](crates/xmsl-collector/README.md) |

---

## 快速开始

### 1. 编译构建

需要 Rust Stable 工具链（1.75+）：

```bash
cargo build --release --workspace
```

编译产物位于 `target/release/`：
- `target/release/xmalloc_history`
- `target/release/xheap`
- `target/release/xleaks`
- `target/release/xvmmap`
- `target/release/xfootprint`
- `target/release/xsymbols`
- `target/release/xmsl-collector`

### 2. 从 iOS 真机采集 `.memgraph`（Windows / Linux / macOS）

连接已启用开发者模式的 iOS 设备（宿主机运行 `usbmuxd` 或 Apple Mobile Device 服务）：

```bash
# 按 Bundle ID 启动应用（自动注入 MallocStackLogging）并抓取 .memgraph
./target/release/xmsl-collector --dvt --udid <DEVICE_UDID> --bundle com.example.app --out app.memgraph

# 或附加到设备上已运行的进程 PID
./target/release/xmsl-collector --dvt --udid <DEVICE_UDID> --pid <PID> --out app.memgraph
```

在 macOS 本机采集具备调试权限（`com.apple.security.get-task-allow`）的目标进程：

```bash
./target/release/xmsl-collector --pid <PID> --out local.memgraph --graph
```

### 3. 跨平台符号服务器构建与按需符号化（无需 Mac 环境）

在构建机或符号归档阶段，使用 `xsymbols` 将系统库（`iOS DeviceSupport` / `dyld_shared_cache`）与业务 `.dSYM` 统一打包上传至任意静态 HTTP/HTTPS 服务（Nginx / S3 / OSS / MinIO / CDN）：

```bash
# 1) 构建标准 UUID 分片符号库 (<store>/symbols/<uuid[0..2]>/<uuid[2..]>.xsym.gz + manifest.tsv)
./target/release/xsymbols index \
  --out ./symbol-store \
  "~/Library/Developer/Xcode/iOS DeviceSupport/<Device_OS>/Symbols" \
  ./MyApp.app.dSYM \
  ./MyFramework.framework.dSYM

# 2) 核验指定 .memgraph 的符号命中率
./target/release/xsymbols check app.memgraph --symbols https://symbols.example.com

# 3) 在任意操作系统（Windows / Linux / macOS）传入符号服务器 URL 或本地目录完成符号化分析
./target/release/xmalloc_history app.memgraph -callTree --symbols https://symbols.example.com
./target/release/xleaks app.memgraph --symbols https://symbols.example.com

# 也可通过环境变量全局配置（支持逗号或分号分隔多个源，HTTP 命中自动缓存至 XTOOLS_CACHE_DIR）
export XTOOLS_SYMBOLS="https://symbols.example.com,./local-dsyms"
./target/release/xmalloc_history app.memgraph -allBySize
```

`--symbols` 与 `xsymbols` 支持自动识别：**`XSYM 1` 分片库**、**`.dSYM` 包**、**Mach-O / `iOS DeviceSupport` 目录**、**`dyld_shared_cache_*`**、**Breakpad `.sym`** 以及 **TSV sidecar**。所有符号按各段（`__TEXT`、`__DATA`、`__DATA_CONST`、`__AUTH` 等）独立计算 ASLR / Shared Cache 偏移重定位。

### 4. 离线分析常用命令

```bash
# 物理内存占用（Footprint）与 JSON 导出
./target/release/xfootprint app.memgraph
./target/release/xfootprint -v -j footprint.json app.memgraph

# 内存泄漏检测、自动释放池、引用树与支配树
./target/release/xleaks app.memgraph
./target/release/xleaks --autoreleasePools app.memgraph
./target/release/xleaks --dominatorTree app.memgraph
./target/release/xleaks --traceTree=0x104e99a80 app.memgraph

# 堆对象统计、结构体布局与双快照增量对比
./target/release/xheap -s -H app.memgraph
./target/release/xheap --layouts=all app.memgraph
./target/release/xheap --diffFrom=baseline.memgraph app.memgraph

# 虚拟内存映射与分配栈
./target/release/xvmmap -summary app.memgraph
./target/release/xvmmap -stacks app.memgraph

# Malloc 分配历史与调用树
./target/release/xmalloc_history app.memgraph -callTree -invert
./target/release/xmalloc_history app.memgraph -allBySize
```

---

## 测试与回归验证

出于隐私与体积考虑，仓库默认**不包含任何 `.memgraph` 二进制样本文件**。所有单元测试与默认校验脚本均支持零样本环境直接运行；如需启用针对 `.memgraph` 的扩展测试或 macOS 原生工具逐字节差分回归，请按 [`tests/fixtures/memgraph/README.md`](tests/fixtures/memgraph/README.md) 说明放置自备样本（或在 macOS 上执行 `bash scripts/generate-test-memgraphs.sh` 本地生成合成样本）。

```bash
# 全工作区单元测试（Linux / Windows / macOS，无需外部样本）
cargo test --workspace

# 纯 Rust 零 Apple 私有框架依赖审计
bash scripts/verify-no-macos.sh

# 跨平台可移植基线、xsymbols 闭环与 CLI 校验（放置样本后自动启用快照回归）
bash scripts/verify-portable.sh

# macOS 与系统 /usr/bin 原版工具逐字节差分快速回归
bash scripts/verify-fast.sh

# macOS 全量差分回归（含采集端到端测试与真机样本回归）
bash scripts/verify-all.sh
```

---

## 仓库目录结构

```text
crates/
  xsym/                 纯 Rust 跨平台多格式符号解析、ASLR 重定位与 HTTP(S) 符号客户端库
  xsymbols/             标准 UUID 分片符号库构建与覆盖率诊断 CLI
  xmalloc-history/      malloc_history 离线分析实现
  xheap/                heap 离线分析实现
  xleaks/               leaks / autoreleasePools / referenceTree / dominatorTree 实现
  xvmmap/               vmmap 离线分析实现
  xfootprint/           footprint 离线分析实现
  xmsl-collector/       iOS DVT/DTX 与 macOS MallocStackLogging 采集器
docs/
  zh-CN/                简体中文技术文档（架构、二进制格式规范、各工具指南、测试规范）
  en/                   英文技术文档（与 docs/zh-CN 1:1 镜像对照）
scripts/
  tools/                调用树规范化与 TSV sidecar 迁移辅助脚本
  verify-*.sh           跨平台与 macOS 差分验证脚本
  generate-test-memgraphs.sh  本地合成测试 .memgraph 生成脚本（macOS 可选）
tests/
  fixtures/memgraph/    用户自备 .memgraph 测试样本放置目录（默认不入库）
  golden/               与具体进程无关的静态黄金基线
```

详细技术文档参见 **[`docs/zh-CN/README.md`](docs/zh-CN/README.md)**（English: **[`docs/en/README.md`](docs/en/README.md)**）：
- [架构总览与跨平台边界](docs/zh-CN/architecture/overview.md)
- [跨平台外部符号与符号服务器规范](docs/zh-CN/architecture/symbolication.md)
- [`.memgraph` 容器与序列化格式规范](docs/zh-CN/formats/memgraph.md)
- [紧凑有向边表（`compactEdgeList`）编码规范](docs/zh-CN/formats/compact-edges.md)
- [Malloc 栈日志与 `DISKLOGS` 格式规范](docs/zh-CN/formats/stack-logs.md)
- [测试、样本放置规范与差分验证指南](docs/zh-CN/testing/verification.md)

## 许可证

本项目基于 [Apache-2.0](LICENSE) 许可证开源。
