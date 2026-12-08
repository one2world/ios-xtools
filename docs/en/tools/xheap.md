[简体中文](../../zh-CN/tools/xheap.md) | **English**

# `xheap` Guide

`xheap` is a pure-Rust cross-platform offline implementation of Apple's `heap` utility, providing exact heap allocation censuses, Malloc zone histograms, non-object owner inference, and runtime class field layouts from `.memgraph` snapshots.

---

## 1. CLI Syntax & Options

```bash
xheap [options] <memgraph>
```

| Option | Description |
|---|---|
| *(default)* | Prints process header, Malloc zone totals, size-bucket histograms, and per-class tables sorted by **descending instance count** (`COUNT`, `BYTES`, `AVG`) |
| `-s`, `--sortBySize` | Sorts per-class tables by **descending total byte size** |
| `-H`, `--humanReadable` | Formats byte counts using human-readable suffixes (`K` / `M` / `G`) |
| `-z`, `--zones` | Emits separate histograms and class breakdowns for each individual Malloc zone |
| `-q`, `--quiet` | Suppresses the top process metadata header |
| `--showSizes` | Breaks each class down into distinct `(class_name, allocation_size)` rows |
| `--guessNonObjects` | Walks incoming pointer edges to attribute untyped (`non-object`) buffers to their referencing host class (e.g. `<HostClass> (non-object)`) |
| `--sumObjectFields` | Accumulates sizes of child buffers directly owned by object fields |
| `--addresses=all\|<pattern>` | Lists start addresses, class names, and byte sizes of all live blocks matching a class regex and optional bracketed size range (e.g. `NSArray`, `malloc[4k-16k]`) |
| `--layouts=all\|<pattern>` | Formats full runtime field layouts for matching classes (ObjC ivars, C++ members, Swift stored properties, bitfields, ownership qualifiers, and anonymous unions) |
| `--diffFrom=<baseline.memgraph>` | Subtracts live allocations present in a same-PID baseline snapshot, reporting only newly added heap blocks |
| `--noContent` / `--readonlyContent` | Controls extraction of inline string/readonly content annotations |
| `--symbols <path\|url>` / `--dsym <path>` | Loads external symbol stores or servers to enrich vtable and function-pointer attribution |

---

## 2. Core Implementation Details

- **Pure-Rust Darwin `malloc_good_size`**: Replicates Darwin `libmalloc` Nano / Tiny / Small / Large quantum rounding purely in Rust to compute exact trailing struct padding and bucket boundaries in `--layouts`.
- **`--diffFrom` Validation**:
  - Comparing a file against itself (by path or inode) deterministically yields an empty zero-delta report.
  - Comparing snapshots from different `pid`s fails cleanly with exit status `255` and the canonical cross-PID diagnostic.

---

## 3. Exit Codes

| Exit Code | Condition |
|---|---|
| `0` | Analysis completed successfully |
| `1` | Unknown option or invalid regex pattern |
| `255` | Unreadable `.memgraph`, cross-PID `--diffFrom` mismatch, or live PID/process name supplied |
