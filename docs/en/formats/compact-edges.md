[简体中文](../../zh-CN/formats/compact-edges.md) | **English**

# Compact Directed Edge List (`compactEdgeList`) Format

`details.directedGraphInfo.compactEdgeList` encodes every directed pointer reference in the captured object graph, driving `xleaks` (leak detection, retain-cycle SCCs, autorelease-pool chains, reference trees, dominator trees, reference traces) and `xheap --guessNonObjects`.

---

## 1. Stream Framing & Edge Count

`compactEdgeList` is wrapped in the standard 16-byte envelope + gzip stream and decompresses into a little-endian `u32` array.

The exact number of directed edges is determined and cross-checked from:
1. Top-level plist `edgeNamespaceSize` (or `edges`).
2. `details.objectGraphInfo.referenceDetails` uncompressed byte length divided by `4` (one 4-byte reference-detail descriptor per edge).

`compactEdgeList` typically carries 1–3 trailing `u32` sentinel words (such as `0x80000000`); decoders stop once `edgeNamespaceSize` valid edges have been emitted.

---

## 2. Bit-Width `shift` & Record Decoding

### 2.1 Shift Width Derivation

The bit-packing shift width depends solely on `nodeNamespaceSize`:

```text
shift = 32 - clz(nodeNamespaceSize)
```

where `clz` is the 32-bit leading-zero count. For example, `nodeNamespaceSize = 95,000` yields `clz = 15` and `shift = 17` bits—wide enough to represent any node index in `[0, nodeNamespaceSize)`.

### 2.2 Dual Record Encoding

Maintaining `prev_endpoint_a` (initialized to `0`), the decoder reads `u32` words sequentially:

```rust
let word = next_u32();
let (endpoint_a, endpoint_b) = if (word & 0x80000000) != 0 {
    // Large record (2 u32 words): bit 31 set
    let a = word & 0x7fffffff;
    let b = next_u32() & 0x7fffffff;
    (a, b)
} else {
    // Compact record (1 u32 word): non-negative delta for endpoint_a
    let delta_a = word >> shift;
    let a = prev_endpoint_a + delta_a;
    let b = word & ((1u32 << shift) - 1);
    (a, b)
};
prev_endpoint_a = a;
```

- **Large Record (2 `u32` words)**: Emitted whenever `endpoint_a` decreases or `delta_a` overflows `31 - shift` bits (including the initial `0x80000000` anchor).
- **Compact Record (1 `u32` word)**: Exploits monotonic source-node locality to pack `(delta_a, endpoint_b)` into 4 bytes.

---

## 3. Graph Direction (`inverted`) & Reference Details

- **`directedGraphInfo.inverted`**: Boolean flag. When `false`, `(endpoint_a, endpoint_b)` represents `source_node -> target_node`; when `true`, direction is reversed (`endpoint_b -> endpoint_a`).
- **Bounds Invariant**: Every decoded `source` and `target` satisfies `< nodeNamespaceSize` (excluding internal `-2` / `-3` tombstones).
- **`referenceDetails` & `referenceDetailsLarge`**: Carry per-edge scan alignment and ivar offset metadata (distinguishing strong pointers from `weak` / `unowned` references and annotating `--trace` / `--referenceTree` edges with field offsets and names).
