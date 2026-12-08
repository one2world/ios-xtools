**简体中文** | [English](README.en.md)

# `.memgraph` 测试样本放置说明

由于 `.memgraph` 内存快照包含采集时的进程堆内容、虚拟内存地址空间、二进制路径与系统镜像元数据，为保护隐私并保持仓库精简：**本仓库不提交任何 `.memgraph` 文件**（`.gitignore` 已默认忽略 `*.memgraph`）。

所有单元测试（`cargo test --workspace`）与默认校验脚本（`scripts/verify-no-macos.sh`、`scripts/verify-portable.sh`）在**未放置任何 `.memgraph` 文件时均可直接通过**。

当你需要运行针对真实内存快照的扩展测试，或在 macOS 上与系统原版 `/usr/bin/{malloc_history,heap,leaks,vmmap,footprint}` 执行逐字节差分验证时，可将自备的 `.memgraph` 文件按以下约定名称放入本目录（`tests/fixtures/memgraph/`）。

---

## 标准样本文件名约定

验证脚本与可选单元测试会自动检测 `tests/fixtures/memgraph/` 下的以下文件名：

| 文件名 | 推荐采集方式 / 特征 | 触发的测试范围 |
|---|---|---|
| `first.memgraph` | 开启 `MallocStackLogging=lite`（或 `MallocStackLoggingNoCompact=1`）采集的常规进程快照（建议包含堆对象、自动释放池或已知泄漏块） | 全套离线工具（`xmalloc_history`、`xheap`、`xleaks`、`xvmmap`、`xfootprint`、`xsymbols`）的基础解析、剥离符号回填闭环与 macOS 差分对比 |
| `second.memgraph` | 开启完整栈日志（`leaks --outputGraph=... --fullStackHistory` 或 `MallocStackLogging=1`）采集的快照，可附带 `DISKLOGS` 流 | 全量栈日志（`MslUniquingTable` / `nodeToMSLPayloadTable` / `DISKLOGS`）、`-highWaterMark` 以及 `xheap` / `xleaks` 的 `--diffFrom` 双图增量对比 |
| `third.memgraph` | 第二个独立进程快照（例如 macOS 26 `MEMGRAPH` 48 字节头部容器或不同进程的 `MallocStackLogging=lite` 快照） | 容器兼容性、`nodeLabels` 内容描述、跨 PID `--diffFrom` 报错校验与多图 `xfootprint` 对比 |
| `iphone.memgraph` | 通过 `xmsl-collector --dvt` 或 Xcode 从 iOS 真机导出的 `.memgraph`（亦可通过环境变量 `IPHONE_MEMGRAPH=/path/to/app.memgraph` 指定路径） | `scripts/verify-iphone-graph.sh` 真机 arm64/arm64e 内存图与线程自动释放池链回归验证 |

> 提示：你不需要一次性准备全部 4 个文件；放置其中任意一个（例如仅放置 `first.memgraph`），各验证脚本就会自动对该样本执行对应的回归检查，并跳过未放置的可选样本。

---

## 获取或生成测试样本的三种方式

### 方式一：在 macOS 上一键生成本地合成测试样本（最快）

如果你正在 macOS 开发机上验证代码，可直接运行内置辅助脚本，它会在 `/tmp` 下编译一个 35 行的临时测试程序并调用 `/usr/bin/leaks --outputGraph` 自动生成 `first.memgraph`、`second.memgraph`、`third.memgraph`：

```bash
bash scripts/generate-test-memgraphs.sh
```

### 方式二：使用 `xmsl-collector` 从 iOS 真机采集（Windows / Linux / macOS）

```bash
cargo build --release -p xmsl-collector
./target/release/xmsl-collector \
  --dvt \
  --udid <DEVICE_UDID> \
  --bundle com.example.demo \
  --out tests/fixtures/memgraph/iphone.memgraph
```

### 方式三：使用 macOS `leaks` 或 Xcode Memory Graph 导出

- **命令行采集受控本地进程**（需目标具备 `get-task-allow` 调试权限）：
  ```bash
  MallocStackLogging=lite ./your_debug_binary &
  TARGET_PID=$!
  /usr/bin/leaks --outputGraph=tests/fixtures/memgraph/first.memgraph "$TARGET_PID"
  /usr/bin/leaks --fullStackHistory --outputGraph=tests/fixtures/memgraph/second.memgraph "$TARGET_PID"
  kill "$TARGET_PID"
  ```
- **Xcode 导出**：在 Xcode 调试器点击 **Debug Memory Graph** -> 菜单栏 **File -> Export Memory Graph...**，保存为 `tests/fixtures/memgraph/first.memgraph`。

---

## 放置样本后运行验证

```bash
# 1. 运行全量单元测试（自动发现并校验已放置的样本）
cargo test --workspace

# 2. 跨平台结构化不变量与剥离符号回填测试（Linux / Windows / macOS）
bash scripts/verify-portable.sh

# 3. macOS 与系统 /usr/bin 原生工具逐字节差分快速回归
bash scripts/verify-fast.sh

# 4. iOS 真机样本专项差分回归（默认读取 tests/fixtures/memgraph/iphone.memgraph，或传入路径）
bash scripts/verify-iphone-graph.sh tests/fixtures/memgraph/iphone.memgraph

# 5. macOS 全量回归矩阵
bash scripts/verify-all.sh
```
