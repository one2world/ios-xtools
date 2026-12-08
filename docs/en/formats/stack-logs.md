[简体中文](../../zh-CN/formats/stack-logs.md) | **English**

# Malloc Stack Logs & `DISKLOGS` Stream Format

`details.processGraphInfo.stackLogReader` (together with the optional trailing `DISKLOGS` region in `MEMGRAPH` containers) stores Malloc and VM allocation stack histories consumed by `xmalloc_history`, `xleaks`, and `xvmmap -stacks`.

---

## 1. `VMUGraphStackLogReader` Archive Schemas

`stackLogReader` is a 16-byte-envelope + gzip-compressed `NSKeyedArchiver` binary plist whose root object is `VMUGraphStackLogReader`. Depending on how `MallocStackLogging` was configured during capture, it uses either the **Lite Schema** or the **Full Schema**.

### 1.1 Lite Schema (`MallocStackLogging=lite`)

Tracks allocation backtraces for nodes still live at snapshot time:
- **`nodeToStackIdTable`**: Array of `nodeNamespaceSize` `u32` entries; `0xffffffff` denotes no stack, while any other value indexes the leaf frame in the uniquing table.
- **`backtraceUniquingTableContents`**: Raw uniquing-table frame array (potentially double-wrapped in 16-byte gzip envelopes).
- **`coldestFrameIsNotThreadId`**: Boolean flag indicating whether the root-most frame is a normal instruction PC rather than an encoded thread identifier.

### 1.2 Full Schema (`MallocStackLogging=1` / `--fullStackHistory`)

Preserves the full-process uniquing table and MSL payload metadata:
- **`nodeToMSLPayloadTable`**: Array of `nodeNamespaceSize` `u64` payloads; `0xffffffffffffffff` indicates no stack, while valid payloads store the uniquing-table leaf index in bits `42..63` (`payload >> 42`) and timestamp/flag metadata in the low 42 bits.
- **`originalUniquingTableContents`**: Raw `MslUniquingTable` buffer:
  ```text
  Offset  Size  Description
  0x00    16    Magic "MslUniquingTable"
  0x18    8     u64 total frame slots (node_count)
  ...     ...   Header metadata
  tail    ...   Frame slot array located at buffer[len - node_count * 16 ..]
  ```
- **`mslRecordsCount`** & **`maxTimestampDelta`**: Total logged operations and timestamp span.

---

## 2. 16-Byte Parent-Linked Uniquing Table Walk

Both `backtraceUniquingTableContents` and the tail array of `MslUniquingTable` consist of 16-byte frame slots:

```text
Offset  Size  Description
0x00    8     u64 instruction virtual address (pc)
0x08    4     u32 parent slot index (parent_index)
0x0c    4     u32 reference count / flags (unused during walk)
```

Walking a backtrace from `stack_id`:
1. Emit `table[idx].pc`.
2. Advance `idx = table[idx].parent_index`.
3. Stop when any termination condition holds:
   - `parent_index == 0` or `0xffffffff`
   - `parent_index == table_node_count - 1` (reserved sentinel slot at end of table)
   - Out-of-bounds index, cycle detected, or depth reaches `4096` frames.

The raw walk yields **leaf-to-root (hottest-to-coldest)** order; forward call trees and `-allEvents` reverse the chain to **root-to-leaf** (dropping trailing `pc == 0` sentinels).

---

## 3. Appended `DISKLOGS` Stream & High-Water Mark Accounting

### 3.1 Trailing `DISKLOGS` Region

When a 48-byte `MEMGRAPH` container is exported with `--fullStackHistory`, a raw disk stack-log stream may immediately follow the `bplist00` payload at `payload_offset + payload_length`:

```text
Offset  Size  Description
0x00    8     Magic "DISKLOGS"
0x08    8     Stream header metadata
0x10    ...   Fixed 32-byte event records (record_count = (disklogs_len - 16) / 32)
```

This stream captures the chronological sequence of `ALLOC`, `FREE`, `VM_ALLOC`, and `VM_DEALLOC` events across the process lifetime.

### 3.2 `-highWaterMark` Accounting

Under `xmalloc_history -highWaterMark`, the analyzer computes and emits the four canonical summary lines before rendering the peak live-set call tree:
1. **High water mark of allocated heap + VM memory**: Peak live byte total and its 1-based `malloc stack log record index`.
2. **Current total allocated heap + VM memory**: Live byte total at the end of the log.
3. **Cumulative total allocated heap + VM memory**: Total bytes allocated cumulatively across all events.
4. **Total heap + VM memory operations**: Total operation count split into `allocations` and `deallocations`.
