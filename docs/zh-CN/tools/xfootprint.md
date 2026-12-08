**简体中文** | [English](../../en/tools/xfootprint.md)

# `xfootprint` 使用与算法指南

`xfootprint` 是 Apple `footprint` 工具的纯 Rust 跨平台离线实现，用于精确计算进程物理内存水位（`PhysFootprint`，即 iOS Jetsam 终止判定所依据的核心指标）、按类别拆解物理页账本，并支持多快照联合汇总与结构化 JSON 导出。

---

## 1. 命令行语法与参数

```bash
xfootprint [options] <memgraph> [<memgraph> ...]
```

| 参数 | 说明 |
|---|---|
| （默认） | 输出单图或多图汇总的物理内存总占用（`Footprint`）、峰值（`Peak`）以及按内存类别排列的 `Dirty` / `Clean` / `Reclaimable` / `Regions` 表格（默认按 `Dirty` 降序） |
| `--noCategories` | 仅输出进程顶层总 Footprint 与辅助指标摘要，省略分类表 |
| `-f, --format <fmt>` | 数值显示单位：`formatted`（默认自适应 `KB`/`MB`/`GB`）、`bytes`（精确字节数）或 `pages`（按快照 `vmPageSize` 折算页数） |
| `--sort <column>` | 指定分类表排序列（大小写不敏感）：`dirty`、`clean`、`reclaimable`、`swapped`、`wired`、`regions` 或 `category` |
| `--swapped` / `--wired` | 在表格中显式展开 `Swapped`（压缩/交换页）或 `Wired`（锁定页）列 |
| `-w, --wide` | 不截断超长类别名与动态库路径 |
| `-v` | 在分类汇总之外输出逐个 VM 区域的详细物理账本表格 |
| `-j, --json <path>` | 将结构化报告写入 `<path>`（与系统 `footprint -j` Schema 完全一致；配合 `-v` 时输出 `processes[*].regions` 完整数组与段内 `offset`） |
| `--vmObjectDirty` | 切换为按底层 VM Object Dirty 口径统计，并在传入多份 `.memgraph` 时严格校验各快照采集口径一致性 |
| `--minFootprint <bytes>` | 多图模式下过滤掉总 Footprint 低于阈值的进程 |
| `-p, --proc <name>` / `--pid <pid>` | 在多快照输入集中按进程名或 PID 筛选目标报告 |
| `--sysFootprint` | 在 macOS 宿主机上额外读取内核级 Wired / Unwired / Boot Carveout 系统物理内存指标 |
| `--symbols <path\|url>` / `--dsym <path>` | 加载外部符号源辅助补充映射段名称 |

---

## 2. 核心实现细节

- **物理 Footprint 计费口径**：进程的 `Footprint` 核心由 `Dirty + Swapped`（扣除未计费易失可回收页，并纳入内核账本 `physFootprint` 记录的 IOKit / IOSurface / GPU 显存页）构成，与 iOS Jetsam 判定口径一致。
- **JSON 段内偏移（`offset`）精确还原**：在 `-v -j <file.json>` 模式下，`xfootprint` 结合 `SymbolOwner` 段表、`dyld_shared_cache` 映射区间与 Malloc Zone 元数据，精确计算每个 VM 区域相对所属镜像段（如 `__TEXT`、`__DATA`、`__LINKEDIT`）或共享缓存基址的字节 `offset`。
- **确定性排序消歧**：原版 `/usr/bin/footprint` 将类别聚合在以对象指针哈希为键的 `NSDictionary` 中，导致 `Dirty` 相等的类别行在不同运行间顺序随机跳动；`xfootprint` 在主排序键相等时按类别名字典序做确定性二级排序。

---

## 3. 退出码约定

| 退出码 | 触发场景 |
|---|---|
| `0` | 文本或 JSON 报告输出成功 |
| `64` (`EX_USAGE`) | 命令行参数语法错误或未知排序列名 |
| `66` (`EX_NOINPUT`) | 输入 `.memgraph` 不存在、格式错误或传入了离线模式不支持的实时进程名/PID |
