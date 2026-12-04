# xvmmap

`ios-xtools` 中的跨平台纯 Rust `vmmap` 离线分析工具，解析 `.memgraph` 中的虚拟内存映射表、区域合并规则、物理页账本与 VM 分配调用栈。

## 用法

```bash
cargo build --release -p xvmmap
./target/release/xvmmap [options] <memgraph> [<address>]
```

### 常用参数

- 默认模式：输出完整虚拟内存区域映射表、图例以及按类别与 Malloc Zone 的汇总表。
- `-summary`：仅输出按区域类型与 Malloc Zone 的汇总统计表。
- `-pages`：以物理页数而非字节容量显示各列。
- `-v` / `-verbose`：展开未合并区域及未使用的共享缓存区段。
- `-w` / `-wide`：显示不截断的完整路径与详情描述。
- `-submap` / `-noCoalesce` / `-allSplitLibs` / `-interleaved` / `-a, -attributes`
- `-sortBySize`：按 `Dirty + Swapped` 降序排列区域与汇总行。
- `-stacks` / `-fullStacks`：附带各 VM 区域的分配回溯调用栈。
- `<address>`：查询包含指定虚拟地址的 VM 区域或堆块详情。

## 验证

```bash
cargo test -p xvmmap
bash crates/xvmmap/verify.sh
```
