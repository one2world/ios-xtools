**简体中文** | [English](../../en/tools/xmalloc-history.md)

# `xmalloc_history` 使用与算法指南

`xmalloc_history` 是 Apple `malloc_history` 的纯 Rust 跨平台离线实现，解析 `.memgraph` 中的 Malloc 堆分配与 VM 虚拟内存区域回溯日志。

---

## 1. 命令行语法与运行模式

```bash
xmalloc_history <memgraph> [mode] [options] [<address> ... | <classes-pattern>]
```

### 四大主模式

| 模式 | 说明 |
|---|---|
| `-allEvents` | 按分配记录顺序逐条打印 `ALLOC` / `VM_ALLOC`（及 `DISKLOGS` 中的 `FREE` / `VM_DEALLOC`）事件、对象类型描述与完整单行调用栈 |
| `-allBySize` | 将完全相同的调用栈聚合，按累计分配字节数降序（字节相同时按次数降序）列出 |
| `-allByCount` | 将完全相同的调用栈聚合，按分配次数降序（次数相同时按字节降序）列出 |
| `-callTree` | 构建层次化调用树（默认按线程分组，使用 `+` / `!` / `:` / `\|` 双字符树分支缩进标记） |

### 过滤与调用树修饰参数

- **地址过滤**：传入一个或多个十六进制地址（如 `0x104e99a80 0x104ea0000`），定位包含该地址的存活堆块或 VM 区域并仅聚合匹配记录。
- **类名与尺寸范围过滤**：支持正则表达式与可选方括号容量区间（支持 `k` / `m` / `g` 单位），如 `NSConcreteData`、`CFData[16k-]`、`malloc[64-256]`。
- `-invert`：反转调用栈方向（从最热叶子分配点向调用方展开）。
- `-ignoreThreads`：合并所有线程，不在调用树顶层拆分 `Thread_<id>` 节点。
- `-collapseRecursion`：折叠同一函数在调用链上的连续或直接递归帧。
- `-chargeSystemLibraries`：将系统动态库内部的分配开销计入首次进入系统库的业务调用帧。
- `-consolidateAllBySymbol` / `-consolidateSystemFramesBySymbol`：按符号名合并不同指令偏移（PC）产生的兄弟节点。
- `-virtual`：VM 区域按完整虚拟地址跨度（`virtual_size`）计费，而非默认的 `dirty + swapped - purgable_volatile`。
- `-showContent` / `-noContent` / `-readonlyContent`：控制是否附加类名称与节点内容摘要（`CONTENT: ...`）。
- `-highWaterMark`：输出峰值内存四行摘要并渲染历史最高水位时刻的调用树。
- `-uniquingTableStats`：输出唯一化回溯表的槽位占用与碰撞统计。
- `--symbols <path|url>` / `--dsym <path>` / `XTOOLS_SYMBOLS`：加载外部符号库、`.dSYM`、TSV 覆盖表或 HTTP(S) 符号服务器。

---

## 2. 调用树构建与排序比较器算法

为了在跨平台环境下生成与原版 `VMUCallTreeRoot` / `VMUCallTreeNode` 一致的树结构，`xmalloc_history` 精确实现了两级排序规则：

1. **根节点比较器（`comparePuttingMainThreadFirst:`）**：
   - 包含主线程标识（`Main Thread` / `com.apple.main-thread`）的 `Thread_*` 节点始终置顶。
   - 其余顶层节点先按 `(bytes DESC, count DESC)` 排序；权重相同时按解析出的线程号升序排列。
2. **内部节点比较器（`compare:`）**：
   - 优先按 `(bytes DESC, count DESC)` 排序。
   - 当字节数与分配次数均相等时：对于无指令地址的伪节点（如 `CONTENT:` 内容汇总节点）按完整标签字符串字典序比较；对于代码帧节点依次比较符号名、所属镜像名、附加后缀、子节点存在性及指令地址。

当对比原版工具存在由运行时指针哈希引发的等权重兄弟顺序抖动时，可使用 `scripts/tools/normalize-calltree.py` 对连续等权重兄弟子树执行规范化比对。

---

## 3. 退出码约定

| 退出码 | 触发场景 |
|---|---|
| `0` | 正常完成分析并输出报告 |
| `1` | 命令行参数语法错误或未知选项 |
| `255` | 输入文件不存在、非合法 `.memgraph`、版本过高、未开启 `MallocStackLogging` 或传入了离线不支持的实时进程 PID |
