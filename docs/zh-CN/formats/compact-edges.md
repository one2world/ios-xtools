**简体中文** | [English](../../en/formats/compact-edges.md)

# 紧凑有向边表（`compactEdgeList`）编码规范

`details.directedGraphInfo.compactEdgeList` 存储进程对象引用图的全部有向边（指针引用），是 `xleaks`（泄漏检测、循环引用分析、自动释放池链、引用树、支配树、引用追踪）与 `xheap --guessNonObjects` 的核心输入。

---

## 1. 数据流封装与边数确定

`compactEdgeList` 采用标准 16 字节头部 + Gzip 压缩封装，解压后为小端序 `u32` 字流。

边的精确条数由以下来源交叉校验确定：
1. 顶层 plist 的 `edgeNamespaceSize`（或 `edges`）。
2. `details.objectGraphInfo.referenceDetails` 解压后的字节长度除以 `4`（`referenceDetails` 为每条边存储 1 个 4 字节引用元数据描述字）。

`compactEdgeList` 尾部通常包含 1–3 个 `u32` 结束哨兵字（如 `0x80000000`），解码器在还原满 `edgeNamespaceSize` 条有效边后即停止消费。

---

## 2. 位宽参数 `shift` 与记录解码算法

### 2.1 位宽 `shift` 计算

紧凑边记录的位宽完全由节点命名空间大小 `nodeNamespaceSize` 决定：

```text
shift = 32 - clz(nodeNamespaceSize)
```

其中 `clz` 为 32 位无符号整数的前导零个数（Leading Zeros）。例如当 `nodeNamespaceSize = 95,000` 时，`clz = 15`，`shift = 17` 位，足以无损编码任意单个节点索引 `[0, nodeNamespaceSize)`。

### 2.2 双模式记录格式

解码器维护前一条记录的起始端点 `prev_endpoint_a`（初始为 `0`），顺序读取 `u32` 控制字 `word`：

```rust
let word = next_u32();
let (endpoint_a, endpoint_b) = if (word & 0x80000000) != 0 {
    // 扩展记录（占 2 个 u32）：最高位为 1
    let a = word & 0x7fffffff;
    let b = next_u32() & 0x7fffffff;
    (a, b)
} else {
    // 紧凑记录（占 1 个 u32）：endpoint_a 基于前值做非负增量编码
    let delta_a = word >> shift;
    let a = prev_endpoint_a + delta_a;
    let b = word & ((1u32 << shift) - 1);
    (a, b)
};
prev_endpoint_a = a;
```

- **扩展记录（2 个 `u32`）**：当 `endpoint_a` 相比前一条记录回退，或者 `delta_a` 超出 `31 - shift` 位可表达范围时使用，首字常以 `0x80000000` 起始。
- **紧凑记录（1 个 `u32`）**：利用源节点基本按单调递增排列的局部性，将 `(delta_a, endpoint_b)` 打包进单个 32 位字中，使百万级引用边通常仅占数 MB。

---

## 3. 图方向（`inverted`）与边元数据

- **`directedGraphInfo.inverted`**：布尔标志。当 `inverted == false` 时，解码出的 `(endpoint_a, endpoint_b)` 直接对应有向引用 `source_node -> target_node`；当 `inverted == true` 时，两个端点互换为 `endpoint_b -> endpoint_a`。
- **端点合法性不变量**：每条有效边的 `source` 与 `target` 均满足 `< nodeNamespaceSize`（忽略内部删除哨兵 `-2` / `-3`）。
- **`referenceDetails` 与 `referenceDetailsLarge`**：记录引用在源对象内部的偏移类型（如栈帧槽位、全局变量偏移、ObjC/Swift 强引用/弱引用/`unowned` 字段），供 `xleaks` 区分强引用边与弱引用边并在 `--trace` / `--referenceTree` 中展示字段名与偏移量。
