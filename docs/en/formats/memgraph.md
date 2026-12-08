[简体中文](../../zh-CN/formats/memgraph.md) | **English**

# `.memgraph` Container & Core Table Specification

This document specifies the binary layout of `.memgraph` (compatibility v2) containers and core tables decoded by `ios-xtools`. All multi-byte integers are little-endian.

---

## 1. Outer Container

### 1.1 Classic Binary Property List (`bplist00`)

Traditional `.memgraph` files exported by Xcode or `/usr/bin/leaks --outputGraph` start directly with `bplist00` as a standard Apple binary property list.

### 1.2 48-Byte `MEMGRAPH` Header Container (macOS 26+)

Newer toolchains wrap the `bplist00` payload in a 48-byte file header (optionally followed by a trailing `DISKLOGS` stream):

```text
Offset  Size  Description
0x00    8     Magic "MEMGRAPH"
0x08    8     Reserved (0)
0x10    8     u64 bplist payload start offset (typically 48)
0x18    8     u64 bplist payload byte length
0x20    16    Extended header metadata
0x30    ...   bplist00 payload ([payload_offset .. payload_offset + payload_length])
```

Version validation inspects `graphCompatibilityVersion` (versions `<= 2` are supported; values above `2` emit the native "graph version is too new" diagnostic and exit `255`).

---

## 2. Top-Level Plist & 16-Byte Compression Envelope

The root `plist` dictionary defines `graphCompatibilityVersion`, `graphEncodingVersion`, `graphIs64bit`, `nodeNamespaceSize`, `edgeNamespaceSize`, `nodes`, `edges`, and `details`:

- `details.processGraphInfo`: Process metadata, VM regions, loaded binary images, embedded symbols, and stack-log reader archives
- `details.objectGraphInfo`: Heap/VM node table, runtime class layouts, and reference metadata
- `details.directedGraphInfo`: Compact directed edge list (see [`compact-edges.md`](compact-edges.md))

### 16-Byte Embedded Data Envelope

Binary `data` blobs inside `details` and `NSKeyedArchiver` `NS.data` entries wrap gzip streams in a fixed 16-byte header:

```text
Offset  Size  Description
0x00    4     u32 fixed header size (16)
0x04    4     u32 compressed payload length
0x08    4     u32 uncompressed payload length
0x0c    4     u32 flags (commonly 0x00010001)
0x10    ...   Gzip stream (magic 1f 8b)
```

Certain buffers (such as `nodeToStackIdTable` and `backtraceUniquingTableContents`) can be **double-wrapped** (`16-byte envelope -> gzip -> 16-byte envelope -> gzip -> raw bytes`). Decoders unwrap layers iteratively whenever an envelope header followed by gzip magic `1f 8b` is detected.

---

## 3. `objectGraphInfo.objectDetails` (Node Table)

Decompresses to a `u32` word stream encoding `nodeNamespaceSize` nodes sequentially with delta-coded addresses:

- **Compact Entry (bit 31 of control word `v` is `0`; consumes 1 `u32`)**:
  ```text
  shift = v & 0xf
  delta = (v >> 4) & 0x3ff
  addr  = prev_addr + (delta << shift)
  size  = ((v >> 14) & 0x1f) << shift
  w1    = (size << 5) | 1 | ((v >> 19) << 41)
  ```
- **Large Entry (bit 31 of control word `v` is `1`; consumes 4 `u32` words)**:
  ```text
  addr  = ((v & 0x7fffffff) << 32) | w[1]
  w1    = (w[2] << 32) | w[3]
  ```
  where `w1` packs:
  - `bits 0..2`: Node type (`1` = Malloc block, `5` = VM region, others = thread stack / register / kernel root)
  - `bits 3..4`: Node flags
  - `bits 5..40`: 36-bit byte `size`
  - `bits 41..63`: 1-based runtime class index (`0` = untyped)

When `commonAddressBits` is present, its high-bit mask is OR-ed into addresses of all nodes whose type is outside `{0, 3, 4}`.

---

## 4. `processGraphInfo.regionData` (128-Byte VM Region Table)

Decompresses to `regionCount * 128` bytes. Key fields within each 128-byte record:

| Offset | Type | Meaning |
|---|---|---|
| `0x00` | `u64` | Virtual address start (`range_start`) |
| `0x08` | `u64` | Virtual byte length (`virtual_size`) |
| `0x10` | `u32` | Malloc zone index |
| `0x1c` | `u32` | Byte offset into `regionDataSerializerCompressed` type string pool |
| `0x48` | `u64` | Resident physical bytes (`resident_size`) |
| `0x58` | `u64` | Swapped-out bytes (`swapped_out_size`) |
| `0x60` | `u64` | Dirty bytes (`dirty_size`) |
| `0x68` | `u64` | Purgeable volatile bytes (`purgable_volatile_size`) |

Default `xmalloc_history -callTree` accounting charges VM allocations as `saturating_sub(dirty_size + swapped_out_size, purgable_volatile_size)`, switching to full `virtual_size` under `-virtual`.

---

## 5. `archivedClassInfos` (Runtime Class & Field Layouts)

Stored inside an `NSKeyedArchiver`-wrapped `NSMutableData` serializer buffer:
- `+0x08`: `u32 strings_offset` (start of NUL-terminated string pool)
- `+0x0c`: `u32 strings_end` (end of string pool)
- `+0x14`: `u32 class_count` (number of serialized classes)

Field descriptors (ivar name offset, type encoding, byte offset, and bitfield width) precede `class_count` variable-length class records ending exactly at `strings_offset`. Each class record stores its field-ID array, raw class name, display name, binary path, and runtime type code (`1`/`0x80000000` ObjC, `2` C++, `4` CFType, `8`/`0x40` Swift, `0x10` C, `0x80` OSObject).

---

## 6. `binaryImagesDescription` & Embedded `symbolStore`

### 6.1 `binaryImagesDescription`

An `NSKeyedArchiver`-wrapped `NSString` listing every loaded image:

```text
0x1003c0000 - 0x1003c43cf +com.example.app arm64 <a1b2c3d4e5f60718293a4b5c6d7e8f90> /path/to/ExampleApp
```

A leading `+` marks the main executable or non-system bundle binary, and angle brackets enclose the 16-byte `LC_UUID`.

### 6.2 `symbolStore` (CoreSymbolication Signature)

The archived `signature` blob begins with a 24-byte header (magic `0xff01ff02`, version `1`) followed by:
1. **SymbolOwner Records**: Each image's 16-byte `UUID`, file path, and runtime segment table `{ char name[16]; u64 vmaddr; u64 vmsize; }`.
2. **Mmap Symbol Archives** (outer magic `0xa1b22b1a`, version `7`): Segment/section headers, 24-byte symbol entries (`__TEXT`-relative offset, size, `strtab` offset), and string tables.

When `symbolStore` is stripped or absent, `xsym` pairs these `SymbolOwner` UUIDs and runtime segment tables directly with external `--symbols` stores or HTTP(S) symbol servers (see [`../architecture/symbolication.md`](../architecture/symbolication.md)).

---

## 7. `regionSymbolNameRanges` & `nodeLabels`

- **`regionSymbolNameRanges`**: 20-byte records mapping data-segment symbol spans (low 32-bit start address, byte length, and string index), combined with the enclosing VM node's upper 32 address bits to label global root pointers in `xleaks`.
- **`nodeLabels`**: Serialized `VMUNodeToStringMap` associating node indices with human-readable content summaries for `-showContent` and `--debug=contents`.
