**简体中文** | [English](../../en/testing/verification.md)

# 测试体系、样本放置规范与差分验证指南

`ios-xtools` 的测试体系分为**零外部样本门禁（Fresh-Clone Gate）**与**用户自备样本扩展差分门禁（Fixture & Differential Gate）**两层：既保证克隆仓库后无需任何私有二进制文件即可在 Windows / Linux / macOS CI 上 100% 通过编译与测试，又支持随时放入真实或合成 `.memgraph` 执行深度校验。

---

## 1. 零外部样本门禁（默认开箱即用）

仓库默认不携带任何 `.memgraph` 文件。在全新克隆的任意操作系统环境下均可直接执行：

```bash
# 1. 编译全工作区 Release 二进制
cargo build --release --workspace

# 2. 运行所有 crate 的内存合成单元测试（DWARF/Mach-O/XSYM 解析、堆布局 diff、调用树排序、边解码等）
cargo test --workspace

# 3. 审计 6 个离线/符号二进制零 Apple 私有框架与零 Objective-C 符号依赖
bash scripts/verify-no-macos.sh

# 4. 运行跨平台可移植校验（CLI 退出码契约、黄金帮助基线、xsymbols 内存合成符号库闭环）
bash scripts/verify-portable.sh
```

---

## 2. 用户自备 `.memgraph` 样本约定

所有脚本与可选测试统一从 `tests/fixtures/memgraph/`（已被 `.gitignore` 忽略）按固定文件名发现样本：

| 标准路径 | 用途说明 |
|---|---|
| `tests/fixtures/memgraph/first.memgraph` | 主测试样本（建议开启 `MallocStackLogging=lite`），激活全部 6 个离线工具的解析、剥离内置符号后通过 `xsymbols` 外部回填闭环以及 macOS 原版差分测试 |
| `tests/fixtures/memgraph/second.memgraph` | 全量栈日志样本（`--fullStackHistory`），激活 `MslUniquingTable` / `DISKLOGS` / `-highWaterMark` 以及同 PID `--diffFrom` 双快照增量对比测试 |
| `tests/fixtures/memgraph/third.memgraph` | 独立进程快照样本，激活 48 字节 `MEMGRAPH` 容器、跨 PID `--diffFrom` 错误拦截与多图 `xfootprint` 测试 |
| `tests/fixtures/memgraph/iphone.memgraph` | iOS 真机采集样本（或通过 `IPHONE_MEMGRAPH=/path/to/file.memgraph` 指定），激活 `scripts/verify-iphone-graph.sh` 真机专项差分验证 |

### 在 macOS 上自动生成本地合成测试样本

若手头暂无现成样本，可在 macOS 开发机上执行：

```bash
bash scripts/generate-test-memgraphs.sh
```

该脚本会在 `/tmp` 下编译一个 35 行一次性测试程序并生成 `first.memgraph`、`second.memgraph`、`third.memgraph`（包含真实分配栈、循环引用泄漏块与多尺寸堆对象），测试完毕后直接 `rm -f tests/fixtures/memgraph/*.memgraph` 即可清理。详细采集方式参见 [`../../../tests/fixtures/memgraph/README.md`](../../../tests/fixtures/memgraph/README.md)。

---

## 3. macOS 原版工具差分回归套件

当在 macOS 上放置了上述一个或多个 `.memgraph` 后，可运行与 `/usr/bin/{malloc_history,heap,leaks,vmmap,footprint}` 的逐模式对比套件：

```bash
# 快速差分回归（覆盖全部子工具 verify.sh 与可移植闭环）
bash scripts/verify-fast.sh

# 全量回归（额外运行 xmsl-collector 本机 /tmp 受控目标采集集成测试与真机样本套件）
bash scripts/verify-all.sh

# 单独验证某份 iOS 真机或任意自定义 .memgraph
bash scripts/verify-iphone-graph.sh /path/to/your_app.memgraph
```

---

## 4. 原版工具已知非确定性（Nondeterminism）归一化策略

经反汇编与重复运行验证，macOS 系统自带的部分工具在特定平局场景下受自身 ASLR 指针哈希影响，连续运行两次会产生顺序差异。差分脚本仅在以下已证实的非确定性位置做结构等价比较，其余模式均采用严格的逐字节比较（`cmp -s`）：

1. **`/usr/bin/footprint` 等值类别行与 JSON 键序**：
   - 原版使用以对象指针为键的 `NSDictionary` 汇总类别，当两个类别的排序列字节数相等（如均为 `0 B` Swapped）时输出行序随每次进程 ASLR 变化；`xfootprint` 采用确定性字典序消歧，差分脚本对等值分组排序比对并对 `-j` JSON 解析后做全字段精确比较（仅对运行起止时间戳 `start_time`/`end_time` 校验类型与单调性）。
2. **`/usr/bin/vmmap -sortBySize` 汇总表等尺寸类别行**：
   - 对汇总表中 `Dirty + Swapped` 相等的行做平局归一化比对，而区域明细表与非 `-sortBySize` 模式保持逐字节完全一致。
3. **`/usr/bin/malloc_history -callTree -showContent` 等权重兄弟节点**：
   - 使用 `scripts/tools/normalize-calltree.py` 仅对 `(count, size)` 完全相等的相邻兄弟节点按子树键做规范化排序，确保每个节点的计数、字节数、符号名与父子层级 100% 一致。
4. **诊断消息中的分析器自身 PID**：
   - 错误前缀如 `leaks[<pid>]:` 包含本次命令自身的进程号，比对前统一归一化为 `[PID]`。
