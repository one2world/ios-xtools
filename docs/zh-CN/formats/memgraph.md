**简体中文** | [English](../../en/formats/memgraph.md)

# `.memgraph` 容器与核心表结构规范

本文档定义 `ios-xtools` 离线解析引擎支持的 `.memgraph`（v2 兼容版本）容器格式与核心数据表二进制布局。所有多字节整数均采用小端序（Little-Endian）。

---

## 1. 外层容器（Container）

### 1.1 经典二进制属性列表（`bplist00`）

传统 Xcode 与 `/usr/bin/leaks --outputGraph` 输出的 `.memgraph` 直接以 `bplist00` 开头，整体为标准 Apple Binary Property List。

### 1.2 48 字节 `MEMGRAPH` 头部容器（macOS 26+）

较新系统导出的 `.memgraph` 包含 48 字节文件头，其后紧跟 `bplist00` 载荷（以及可选的尾部 `DISKLOGS` 流）：

```text
偏移    大小  含义
0x00    8     魔数 "MEMGRAPH"
0x08    8     保留字段（通常为 0）
0x10    8     u64 bplist 载荷起始偏移（通常为 48）
0x18    8     u64 bplist 载荷字节长度
0x20    16    扩展元数据字段
0x30    ...   bplist00 载荷（[payload_offset .. payload_offset + payload_length]）
```

兼容性校验以顶层键 `graphCompatibilityVersion` 为准（支持版本 `<= 2`；高于 `2` 时按原版契约报错并以退出码 `255` 终止）。

---

## 2. 顶层字典与 16 字节压缩信封

顶层 `plist` 字典包含 `graphCompatibilityVersion`、`graphEncodingVersion`、`graphIs64bit`、`nodeNamespaceSize`、`edgeNamespaceSize`、`nodes`、`edges` 及核心字典 `details`：

- `details.processGraphInfo`：进程元数据、VM 区域表、镜像列表、内置符号表与栈日志读取器
- `details.objectGraphInfo`：堆/VM 节点表、运行时类布局与引用详情
- `details.directedGraphInfo`：紧凑有向引用边表（详见 [`compact-edges.md`](compact-edges.md)）

### 16 字节内嵌数据信封（Envelope）

各子表中的二进制 `data` 字段（以及 `NSKeyedArchiver` 中的 `NS.data`）普遍采用固定 16 字节头部封装 Gzip 数据流：

```text
偏移    大小  含义
0x00    4     u32 头部固定长度（16）
0x04    4     u32 压缩载荷字节数（compressed_len）
0x08    4     u32 解压后字节数（uncompressed_len）
0x0c    4     u32 标志位（常见值 0x00010001）
0x10    ...   Gzip 数据流（魔数 1f 8b）
```

部分缓冲区（如 `nodeToStackIdTable`、`backtraceUniquingTableContents`）存在**双层信封嵌套**（解压第一层 Gzip 后仍是 16 字节信封 + 第二层 Gzip）。解码器必须在每次拆封后检查内层头部与 `1f 8b` 魔数，直至还原为原始字节流。

---

## 3. `objectGraphInfo.objectDetails`（节点表）

解压后为 `u32` 字流，按顺序编码 `nodeNamespaceSize` 个节点，节点地址基于前一个已解码地址做增量编码：

- **紧凑记录（控制字 `v` 的第 31 位为 `0`，占 1 个 `u32`）**：
  ```text
  shift = v & 0xf
  delta = (v >> 4) & 0x3ff
  addr  = prev_addr + (delta << shift)
  size  = ((v >> 14) & 0x1f) << shift
  w1    = (size << 5) | 1 | ((v >> 19) << 41)
  ```
- **扩展记录（控制字 `v` 的第 31 位为 `1`，占 4 个 `u32`）**：
  ```text
  addr  = ((v & 0x7fffffff) << 32) | w[1]
  w1    = (w[2] << 32) | w[3]
  ```
  其中 `w1` 位域定义为：
  - `bits 0..2`：节点类型（`1` = Malloc 堆块，`5` = VM 虚拟内存区域，其余为线程栈/寄存器/内核根等）
  - `bits 3..4`：节点标志位
  - `bits 5..40`：36 位字节大小（`size`）
  - `bits 41..63`：1-based 运行时类索引（`0` 表示无关联类）

若存在 `commonAddressBits`，对类型非 `{0, 3, 4}` 的节点地址按位或上该高位掩码。

---

## 4. `processGraphInfo.regionData`（128 字节 VM 区域表）

解压后长度严格等于 `regionCount * 128` 字节。每条 128 字节记录的关键字段如下：

| 偏移 | 类型 | 含义 |
|---|---|---|
| `0x00` | `u64` | 虚拟地址起始（`range_start`） |
| `0x08` | `u64` | 虚拟区域长度（`virtual_size`） |
| `0x10` | `u32` | Malloc Zone 索引 |
| `0x1c` | `u32` | 区域类型字符串池字节偏移（指向 `regionDataSerializerCompressed`） |
| `0x48` | `u64` | 常驻物理内存字节数（`resident_size`） |
| `0x58` | `u64` | 交换出内存字节数（`swapped_out_size`） |
| `0x60` | `u64` | 脏页字节数（`dirty_size`） |
| `0x68` | `u64` | 可回收易失页字节数（`purgable_volatile_size`） |

在 `xmalloc_history -callTree` 默认计费模式下，VM 区域计费值为饱和算术 `dirty_size + swapped_out_size - purgable_volatile_size`；传入 `-virtual` 时则计入完整 `virtual_size`。

---

## 5. `archivedClassInfos`（运行时类与字段布局表）

位于 `NSKeyedArchiver` 封装的 `NSMutableData` 序列化缓冲区中：
- `+0x08`：`u32 strings_offset`（NUL 结尾字符串池起始偏移）
- `+0x0c`：`u32 strings_end`（字符串池结束偏移）
- `+0x14`：`u32 class_count`（类记录总数）

缓冲区前部存放字段描述符（Ivar 名称偏移、类型编码、字节偏移与位域宽度），紧接着在 `strings_offset` 之前顺序排列 `class_count` 条变长类记录（包含字段 ID 数组、类名、展示名、所属镜像路径及语言类型码：`1`/`0x80000000` ObjC、`2` C++、`4` CFType、`8`/`0x40` Swift、`0x10` C、`0x80` OSObject）。

---

## 6. `binaryImagesDescription` 与内置 `symbolStore`

### 6.1 `binaryImagesDescription`

`NSKeyedArchiver` 封装的 `NSString`，每行描述一个加载镜像：

```text
0x1003c0000 - 0x1003c43cf +com.example.app arm64 <a1b2c3d4e5f60718293a4b5c6d7e8f90> /path/to/ExampleApp
```

`+` 前缀标记主可执行文件或业务动态库，尖括号内为 16 字节 `LC_UUID`。

### 6.2 `symbolStore`（CoreSymbolication Signature）

根对象 `signature` 缓冲区以 24 字节头部起始（魔数 `0xff01ff02`，版本 `1`），依次包含：
1. **SymbolOwner 表**：记录每个镜像的 16 字节 `UUID`、路径及全部段列表 `{ char name[16]; u64 vmaddr; u64 vmsize; }`。
2. **mmap 符号归档块**（外层魔数 `0xa1b22b1a`，版本 `7`）：包含段表、节表、24 字节符号项（相对 `__TEXT` 偏移、长度、字符串表偏移）与字符串池。

当内置 `symbolStore` 被剥离或为空时，`xsym` 直接使用上述 `SymbolOwner` 的 UUID 与运行时段表对接外部 `--symbols` / HTTP(S) 符号服务器（见 [`../architecture/symbolication.md`](../architecture/symbolication.md)）。

---

## 7. `regionSymbolNameRanges` 与 `nodeLabels`

- **`regionSymbolNameRanges`**：采用 20 字节条目记录数据段区域内的符号区间（低 32 位起始偏移 + 长度 + 字符串偏移），结合外层 VM 节点高 32 位地址还原完整 64 位全局符号地址，供 `xleaks --trace` 与全局变量根标注使用。
- **`nodeLabels`**：`VMUNodeToStringMap` 序列化缓冲区，记录特定节点的附加内容描述字符串，供 `-showContent` 与 `--debug=contents` 读取。
