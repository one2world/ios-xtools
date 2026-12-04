# ios-xtools

`ios-xtools` 是一套使用纯 Rust 实现的跨平台 iOS / macOS 内存性能采集、符号服务与离线分析工具集，完整复刻 Apple 系统性能工具链对 `.memgraph` 内存快照的分析能力，并提供跨平台直连 iOS 真机的原生 DVT 内存图采集器与标准符号库工具：

```text
xmalloc_history   xheap   xleaks   xvmmap   xfootprint   xsymbols   xmsl-collector
```

6 个离线分析与符号工具（`xmalloc_history`、`xheap`、`xleaks`、`xvmmap`、`xfootprint`、`xsymbols`）**零 Apple 私有框架 / Objective-C / CoreFoundation / CoreSymbolication 依赖**，可在 **macOS、Linux、Windows** 上直接编译运行；配合符号服务器（HTTP/HTTPS）或本地符号包，无需 Mac 环境即可完成 Windows/Linux 采集 `.memgraph` 的完整符号化分析。

---

## 组件一览

| 二进制 | 对应系统工具 | 核心能力 |
|---|---|---|
| `xmalloc_history` | `malloc_history` | `-allEvents` / `-allBySize` / `-allByCount` / `-callTree`、单/多地址回溯、类与大小过滤（如 `CFData[16k-]`）、`-invert` / `-virtual` / `-collapseRecursion` / `-consolidate*`、`-highWaterMark`、`--symbols` / `XTOOLS_SYMBOLS` 外部符号与符号服支持 |
| `xheap` | `heap` | 堆分配按类与 Zone 统计（`-s` / `-H` / `-z` / `-q` / `--showSizes` / `--guessNonObjects`）、`--addresses=<regex/size>`、`--layouts=<pattern\|all>`（ObjC / Swift / C++ 字段与位域布局）、`--diffFrom` 快照增量对比 |
| `xleaks` | `leaks` | 循环引用与泄漏树 / `--list`、`--groupByType`、`--autoreleasePools`（含 iOS/macOS 线程自动释放池链）、`--referenceTree`、`--dominatorTree`（支持类名与地址过滤）、`--trace` / `--traceTree`、`--debug` 全子模式、`--diffFrom`、`--symbols` 栈与全局变量符号化 |
| `xvmmap` | `vmmap` | 虚拟内存区域完整映射与 `-summary`、`-pages`、`-v`、`-w`、`-submap`、`-noCoalesce`、`-allSplitLibs`、`-interleaved`、`-attributes`、`-sortBySize`、`-stacks` / `-fullStacks` VM 分配栈（支持 `--symbols` 外部符号）及 `<address>` 查询 |
| `xfootprint` | `footprint` | 单图与多图物理内存占用（Dirty / Clean / Reclaimable / Swapped / Wired）、`-f pages\|bytes`、`--sort`、`-w`、`-v` 区域明细、`-j` JSON 报告（含精确段内 `offset`）、`--vmObjectDirty` 冲突校验、macOS `--sysFootprint` |
| `xsymbols` | `dsymutil` / 符号库管理 | 将 `.dSYM`（含 DWARF v2–v5 与 `.bcsymbolmap`）、Mach-O / Universal Fat、`iOS DeviceSupport`、`dyld_shared_cache`、Breakpad `.sym` 打包为按 `LC_UUID` 分片的标准符号库（`XSYM 1`），并支持符号覆盖率诊断（`index` / `inspect` / `check`） |
| `xmsl-collector` | Instruments `remoteleaks` / `MallocStackLogging` | 通过原生 Rust `usbmuxd` + Lockdown + DTX 协议直连 iOS 真机拉起或附加进程并导出 `.memgraph`（`--dvt --udid`），以及 macOS 本地进程 `MslUniquingTable` / `.memgraph` 采集 |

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

### 2. 从 iOS 真机采集 `.memgraph`（支持 Windows / Linux / macOS）

连接已开启开发者模式的 iOS 设备（确保宿主机运行 `usbmuxd` / iTunes MobileDevice 服务）：

```bash
# 按 Bundle ID 启动应用（自动注入 MallocStackLogging）并抓取 .memgraph
./target/release/xmsl-collector --dvt --udid <DEVICE_UDID> --bundle com.example.app --out app.memgraph

# 或附加到设备上已运行的进程 PID
./target/release/xmsl-collector --dvt --udid <DEVICE_UDID> --pid <PID> --out app.memgraph
```

在 macOS 本机采集受控目标进程：

```bash
./target/release/xmsl-collector --pid <PID> --out local.memgraph --graph
```

### 3. 跨平台符号服务器构建与按需符号化（无需 Mac 环境）

当在 Windows/Linux 采集 `.memgraph` 或目标 App 为已 strip 的 Release 包时，可在构建机或离线归档阶段使用 `xsymbols` 将系统库（`iOS DeviceSupport` / `dyld_shared_cache`）与业务 `.dSYM` 统一打包上传至静态 HTTP/HTTPS 符号服务器（Nginx / S3 / OSS / CDN）：

```bash
# 1) 构建标准 UUID 分片符号库 (<store>/symbols/<uuid[0..2]>/<uuid[2..]>.xsym.gz + manifest.tsv)
./target/release/xsymbols index \
  --out ./symbol-store \
  "~/Library/Developer/Xcode/iOS DeviceSupport/iPhone10,3 16.7.16 (20H392)/Symbols" \
  ./MyApp.app.dSYM \
  ./UnityFramework.framework.dSYM

# 2) 检查 .memgraph 的符号命中率
./target/release/xsymbols check app.memgraph --symbols https://symbols.example.com

# 3) 在任意操作系统（Windows / Linux / macOS）直接传入符号服务器 URL 或本地目录完成符号化分析
./target/release/xmalloc_history app.memgraph -callTree --symbols https://symbols.example.com
./target/release/xleaks app.memgraph --symbols https://symbols.example.com

# 也可通过环境变量全局配置（支持逗号或分号分隔多个源，HTTP 命中自动缓存至 XTOOLS_CACHE_DIR）
export XTOOLS_SYMBOLS="https://symbols.example.com,./local-dsyms"
./target/release/xmalloc_history app.memgraph -allBySize
```

`--symbols` 与 `xsymbols` 同时支持自动识别：**`XSYM 1` 分片库**、**`.dSYM` 包**、**Mach-O / `iOS DeviceSupport` 目录**、**`dyld_shared_cache_*`**、**Breakpad `.sym`** 以及 **TSV sidecar**。所有符号按各段（`__TEXT`、`__DATA`、`__DATA_CONST`、`__AUTH` 等）独立计算 ASLR / Shared Cache 偏移重定位。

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

## 测试与验证

```bash
# 单元测试（全平台）
cargo test --workspace

# 跨平台可移植黄金基线、符号库与 SHA-256 校验（Linux / Windows / macOS 通用）
bash scripts/verify-portable.sh

# 纯 Rust 零 Apple 私有框架依赖审计
bash crates/xmalloc-history/verify_no_macos.sh

# macOS 与系统 /usr/bin 原版工具逐字节差分快速回归
bash scripts/verify-fast.sh

# macOS 全量差分矩阵回归（含 xmalloc_history 大矩阵与修饰符）
bash scripts/verify-all.sh
```

---

## 仓库目录结构

```text
crates/
  xsym/              纯 Rust 跨平台多格式符号解析、ASLR 重定位与 HTTP(S) 符号客户端库
  xsymbols/          标准 UUID 分片符号库构建与覆盖率诊断 CLI
  xmalloc-history/   malloc_history 离线分析实现
  xheap/             heap 离线分析实现
  xleaks/            leaks / autoreleasePools / referenceTree / dominatorTree 实现
  xvmmap/            vmmap 离线分析实现
  xfootprint/        footprint 离线分析实现
  xmsl-collector/    iOS DVT/DTX 与 macOS MallocStackLogging 采集器
docs/                .memgraph 格式规范、跨平台符号规范与验收说明
scripts/             跨平台与 macOS 差分回归脚本
tests/
  fixtures/memgraph/ 标准回归测试内存图样本
  golden/            各工具逐字节黄金输出基线
```

详细格式与设计文档参见：
- [跨平台外部符号与符号服务器规范](docs/symbol-sidecar.md)
- [`.memgraph` 容器与序列化格式](docs/memgraph-format.md)
- [紧凑边表编码格式](docs/formats/compact-edge-list.md)
- [套件等价状态与原版非确定性说明](docs/suite/STATUS.md)
- [验收与跨平台门禁说明](docs/ACCEPTANCE.md)

## 许可证

本项目基于 [Apache-2.0](LICENSE) 许可证开源。
