**简体中文** | [English](../../en/tools/xleaks.md)

# `xleaks` 使用与算法指南

`xleaks` 是 Apple `leaks` 工具的纯 Rust 跨平台离线实现，覆盖可达性泄漏检测、循环引用凝聚树、线程自动释放池还原、引用树、支配树与根路径追踪。

---

## 1. 命令行语法与核心功能

```bash
xleaks [options] <memgraph>
```

| 参数 | 说明 |
|---|---|
| （默认） | 执行可达性扫描与 Tarjan 强连通分量（SCC）分解，输出按根泄漏与循环引用（`ROOT LEAK` / `CYCLE`）组织的树状报告及分配调用栈 |
| `--list` | 以传统平铺地址列表格式输出所有泄漏块 |
| `--groupByType` | 在泄漏树、`--referenceTree`、`--dominatorTree` 与 `--autoreleasePools` 中将同类型兄弟节点合并计数 |
| `--nostacks` / `--fullStacks` | 隐藏泄漏块的分配调用栈，或显示不折叠系统入口帧的完整调用栈 |
| `-e, --exclude <sym>` | 忽略调用栈中包含指定符号的泄漏项（可重复传入） |
| `--autoreleasePools` | 按线程定位并遍历从冷到热（Cold -> Hot）的 `@autoreleasepool` 双向链表栈页，统计每个池边界（`POOL`）内排队待释放的对象 |
| `--referenceTree` | 从进程全部 Root 节点出发构建广度优先生成树，直观展示内存存活保持关系 |
| `--dominatorTree[=<filter>]` | 基于 Lengauer-Tarjan 算法构建内存支配树（计算每个节点独占支配的子树总内存 `retained size`），支持按类名正则或十六进制地址截取子树 |
| `--trace=<address>` | 搜索并打印从某个 Root 节点到目标地址的最短引用链（标注全局变量名、栈帧或对象字段偏移） |
| `--traceTree=<address>` | 构建指向目标地址的反向引用树，展示所有直接与间接持有者 |
| `--diffFrom=<baseline.memgraph>` | 仅报告目标快照相对同 PID 基线快照**新增**的泄漏块 |
| `--conservative` | 保守扫描模式（将非对齐或弱特征整数也视作潜在指针引用） |
| `--debug=<submode>` | 底层图结构诊断视图（支持 `histogram`、`layout`、`references`、`contents`、`stacks`、`<address>`、`<pattern>`、`help`） |
| `--outputFile <path>` | 将报告输出到指定文件 |
| `--symbols <path\|url>` / `--dsym <path>` | 对分配栈代码帧以及 `__DATA` / `__DATA_DIRTY` 全局根指针执行外部符号化 |

---

## 2. 关键算法说明

1. **Root 节点集与循环引用泄漏树**：
   - 将线程栈、寄存器快照、已加载镜像的数据段（`__DATA*`）及内核标记节点作为初始可达根集，沿强引用有向边遍历标记所有存活节点。
   - 对所有不可达的堆/VM 节点子图运行 Tarjan 强连通分量（SCC）算法：入度为 `0` 的单节点分量标记为 `ROOT LEAK`，多节点或自环强连通分量标记为 `ROOT CYCLE` / `CYCLE`，递归汇总每棵泄漏子树的总节点数与总字节数。
2. **跨平台 iOS / macOS `@autoreleasepool` 链解析**：
   - 同时兼容 macOS 与 arm64/arm64e iOS 真机的 `AutoreleasePoolPage`（魔数 `0xA1A1A1A1` / `BAD0F00D` 校验、线程 TLS 槽位 `key 43` 与 `dyld` 主线程结构偏移），准确识别空池与跨页嵌套的 `POOL_BOUNDARY` 哨兵。
3. **支配树（Dominator Tree）**：
   - 引入虚拟超级根连接所有进程 Root 节点，使用 `O(E log V)` Lengauer-Tarjan 算法求解每个可达节点的直接支配者（immediate dominator），精确计算释放某对象即可连带回收的独占字节数。

---

## 3. 退出码约定

与系统 `/usr/bin/leaks` 保持严格一致，便于直接接入 CI 门禁：

| 退出码 | 触发场景 |
|---|---|
| `0` | 分析完成且**未发现任何泄漏**（或处于 `--referenceTree` / `--dominatorTree` / `--autoreleasePools` 等非泄漏计数查询模式） |
| `1` | 分析完成且**检测到至少 1 个泄漏块** |
| `2` | 传入了仅实时采集器支持的参数（如 `--outputGraph=<path>`、`--atExit`），提示改用 `xmsl-collector` |
| `255` | 命令行用法错误、输入文件损坏、跨 PID `--diffFrom` 冲突或目标地址不存在 |
