**简体中文** | [English](../../en/tools/xvmmap.md)

# `xvmmap` 使用与算法指南

`xvmmap` 是 Apple `vmmap` 工具的纯 Rust 跨平台离线实现，用于查看 `.memgraph` 中的虚拟地址空间分布、物理页账本（Virtual / Resident / Dirty / Swapped）、区域合并视图以及 VM 区域分配调用栈。

---

## 1. 命令行语法与参数

```bash
xvmmap [options] <memgraph> [<address>]
```

| 参数 | 说明 |
|---|---|
| （默认） | 输出只读/可写区域分段映射表、权限/共享模式图例（`SM=COW/PRV/SHM/...`），以及按区域类别与 Malloc Zone 的汇总表 |
| `-summary` | 仅输出底部的按区域类别与 Malloc Zone 汇总表，省略逐区域明细表 |
| `-pages` | 所有容量列以物理页数（`size / vmPageSize`）而非 `K`/`M`/`G` 字节单位显示 |
| `-v`, `-verbose` | 禁用相邻同属性区域合并（等价于打开 `-noCoalesce` 并展示未使用的 `dyld_shared_cache` 间隙区段） |
| `-w`, `-wide` | 禁用列宽截断，打印完整的动态库绝对路径与区域附加说明 |
| `-noCoalesce` | 禁止将地址相邻、权限一致且同属一个类别/镜像的连续 VM 区域合并为单行 |
| `-interleaved` | 不拆分为“Non-writable regions”与“Writable regions”两张表，直接按虚拟地址升序单表输出全部区域 |
| `-submap` | 展示内核子映射（Submap）区域记录 |
| `-allSplitLibs` | 展开共享缓存中的所有拆分库映射区段 |
| `-a`, `-attributes` | 附加虚拟内存页缓存/物理属性列 |
| `-sortBySize` | 按 `Dirty + Swapped` 字节数降序排列区域行与汇总表类别行 |
| `-stacks` / `-fullStacks` | 通过 `VMUGraphStackLogReader` 关联并打印每个被追踪 VM 区域的 `mmap` / `vm_allocate` 分配调用栈 |
| `--symbols <path\|url>` / `--dsym <path>` | 为 `-stacks` / `-fullStacks` 调用栈帧提供外部符号解析 |
| `<address>` | 单地址查询模式：定位包含该十六进制虚拟地址的 VM 区域（以及若落在堆内时的具体 Malloc 节点）并输出详情 |

---

## 2. 核心实现细节

- **相邻区域合并规则（Coalescing）**：默认模式下，`xvmmap` 与原版 `VMUVMRegionIdentifier` 一致地将地址连续（或位于同一 Malloc Zone / 镜像段内满足合并谓词）、读写执行权限（`rwx/rwx`）及共享模式（`SM`）匹配的区域聚合展示，并在汇总表中按原始区域精确累加 `VIRTUAL`、`RESIDENT`、`DIRTY`、`SWAPPED` 与 `VOLATILE`（可回收易失页）。
- **个人信息路径脱敏**：与原版默认脱敏策略一致，对宿主机用户主目录前缀（`/Users/<username>/...`）支持规范化展示，避免报告泄露本机隐私路径。

---

## 3. 退出码约定

| 退出码 | 触发场景 |
|---|---|
| `0` | 报告生成或地址查询成功 |
| `1` / `255` | 未知参数、文件损坏或传入了离线不支持的实时进程名/PID |
