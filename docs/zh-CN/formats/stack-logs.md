**简体中文** | [English](../../en/formats/stack-logs.md)

# Malloc 栈日志与 `DISKLOGS` 格式规范

`details.processGraphInfo.stackLogReader`（以及 `MEMGRAPH` 容器尾部可选追加的 `DISKLOGS` 区域）保存了进程堆块与 VM 区域的分配/释放调用栈历史，供 `xmalloc_history`、`xleaks` 与 `xvmmap -stacks` 使用。

---

## 1. `VMUGraphStackLogReader` 归档模式

`stackLogReader` 是一个经 16 字节信封 + Gzip 压缩的 `NSKeyedArchiver` 二进制 plist（根类 `VMUGraphStackLogReader`）。根据采集时开启的 `MallocStackLogging` 模式，分为**轻量模式（Lite Schema）**与**全量模式（Full Schema）**两种字段组合。

### 1.1 轻量模式（`MallocStackLogging=lite`）

仅记录采集时刻仍存活的堆块与 VM 区域分配栈：
- **`nodeToStackIdTable`**：长度为 `nodeNamespaceSize` 的 `u32` 数组；`0xffffffff` 表示该节点无调用栈，其余值为唯一化回溯表中的叶子帧索引 `stack_id`。
- **`backtraceUniquingTableContents`**：唯一化调用栈帧表字节流（可能经过双层 16 字节 Gzip 信封封装）。
- **`coldestFrameIsNotThreadId`**：布尔值，指示回溯链最冷端（根部）最后一帧是普通代码帧还是编码后的线程 ID。

### 1.2 全量模式（`MallocStackLogging=1` / `--fullStackHistory`）

保留进程启动以来的完整唯一化栈表及时间戳载荷：
- **`nodeToMSLPayloadTable`**：长度为 `nodeNamespaceSize` 的 `u64` 数组；`0xffffffffffffffff` 表示无栈日志，有效值的高 22 位（`payload >> 42`）对应唯一化表索引，低 42 位编码 MSL 时间戳/标志载荷。
- **`originalUniquingTableContents`**：以 16 字节魔数 `"MslUniquingTable"` 开头的原始唯一化表：
  ```text
  偏移    大小  含义
  0x00    16    魔数 "MslUniquingTable"
  0x18    8     u64 节点总数（node_count）
  ...     ...   头部扩展元数据
  tail    ...   位于 buffer[len - node_count * 16 ..] 的帧节点数组
  ```
- **`mslRecordsCount`** 与 **`maxTimestampDelta`**：总分配操作事件计数与最大时间戳跨度。

---

## 2. 16 字节父链唯一化帧表遍历

无论是轻量模式的 `backtraceUniquingTableContents` 还是全量模式的 `MslUniquingTable` 尾部数据区，每个帧节点均为固定 16 字节：

```text
偏移    大小  含义
0x00    8     u64 指令虚拟地址（pc）
0x08    4     u32 父帧节点索引（parent_index）
0x0c    4     u32 引用计数/标志位（遍历时无需使用）
```

给定起始 `stack_id`，回溯链还原规则如下：
1. 读取节点 `table[idx]`，输出其 `pc`。
2. 令 `idx = parent_index`。
3. 当遇到以下任一终止条件时停止：
   - `parent_index == 0` 或 `0xffffffff`
   - `parent_index == table_node_count - 1`（表尾保留哨兵槽位）
   - 越界、检测到环或帧深度达到 `4096` 上限。

遍历直接得到的序列顺序为 **叶子帧 -> 根帧（Hottest -> Coldest）**；生成正向调用树或 `-allEvents` 时将其反转为 **根帧 -> 叶子帧**（并剔除末尾 `pc == 0` 哨兵）。

---

## 3. 尾部追加 `DISKLOGS` 事件流与峰值内存（High-Water Mark）

### 3.1 `DISKLOGS` 二进制流

当使用 `leaks --fullStackHistory --outputGraph` 导出 48 字节 `MEMGRAPH` 容器时，在 `bplist00` 载荷结束偏移（`payload_offset + payload_length`）之后，文件尾部可紧跟完整的磁盘栈日志流：

```text
偏移    大小  含义
0x00    8     魔数 "DISKLOGS"
0x08    8     头部元数据
0x10    ...   定长 32 字节事件记录序列（record_count = (disklogs_len - 16) / 32）
```

该流按时间顺序完整记录进程生命周期内的全部 `ALLOC`、`FREE`、`VM_ALLOC` 与 `VM_DEALLOC` 操作。

### 3.2 `-highWaterMark` 峰值内存统计

在 `xmalloc_history -highWaterMark` 模式下，分析器通过重放记录流或读取快照峰值索引统计四个核心指标：
1. **High water mark of allocated heap + VM memory**：历史最高已分配内存峰值及其对应的记录序号（`malloc stack log record index`）。
2. **Current total allocated heap + VM memory**：日志末尾当前存活总内存及记录序号。
3. **Cumulative total allocated heap + VM memory**：历史累计分配总字节数。
4. **Total heap + VM memory operations**：总操作次数及 `allocations` / `deallocations` 拆分计数，随后在 `-callTree` 中按峰值时刻存活对象集渲染调用树。
