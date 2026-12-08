[简体中文](README.md) | **English**

# `.memgraph` Test Fixture Guide

Because `.memgraph` snapshots embed live heap contents, virtual-memory layouts, binary paths, and system image metadata from the host or device where they were captured, **no `.memgraph` files are committed to this repository** (`*.memgraph` is ignored in `.gitignore` by default).

All workspace unit tests (`cargo test --workspace`) and default verification scripts (`scripts/verify-no-macos.sh`, `scripts/verify-portable.sh`) **pass out-of-the-box with zero `.memgraph` files present**.

When you want to run extended snapshot tests or byte-exact differential verification against native macOS `/usr/bin/{malloc_history,heap,leaks,vmmap,footprint}` tools, place your own `.memgraph` files into this directory (`tests/fixtures/memgraph/`) using the standardized names below.

---

## Standardized Fixture Filenames

Verification scripts and optional unit tests automatically detect the following filenames inside `tests/fixtures/memgraph/`:

| Filename | Recommended Capture Profile | Exercised Test Coverage |
|---|---|---|
| `first.memgraph` | Standard snapshot captured with `MallocStackLogging=lite` (or `MallocStackLoggingNoCompact=1`), ideally containing heap objects, autorelease pools, or known leaks | Baseline parsing across all offline tools (`xmalloc_history`, `xheap`, `xleaks`, `xvmmap`, `xfootprint`, `xsymbols`), stripped-symbol round-trip verification, and macOS differential checks |
| `second.memgraph` | Full stack-history snapshot (`leaks --outputGraph=... --fullStackHistory` or `MallocStackLogging=1`), optionally with an appended `DISKLOGS` stream | Full-schema stack logs (`MslUniquingTable` / `nodeToMSLPayloadTable` / `DISKLOGS`), `-highWaterMark`, and same-PID `--diffFrom` snapshot diffs in `xheap` / `xleaks` |
| `third.memgraph` | Independent second-process snapshot (e.g. macOS 26 `MEMGRAPH` 48-byte header container or another `MallocStackLogging=lite` process) | Container compatibility, `nodeLabels` content descriptions, cross-PID `--diffFrom` error diagnostics, and multi-graph `xfootprint` reports |
| `iphone.memgraph` | Physical iOS device `.memgraph` captured via `xmsl-collector --dvt` or Xcode (can also be pointed to via `IPHONE_MEMGRAPH=/path/to/app.memgraph`) | `scripts/verify-iphone-graph.sh` arm64/arm64e iOS device graph and thread autorelease-pool chain differential regression |

> Tip: You do not need to supply all four files at once. Placing even a single file (such as `first.memgraph`) automatically activates all checks for that fixture while cleanly skipping absent optional fixtures.

---

## Three Ways to Obtain or Generate Test Fixtures

### Option 1: Generate Disposable Synthetic Fixtures Locally on macOS (Fastest)

On a macOS development machine, run the built-in helper script. It compiles a disposable 35-line Objective-C program in `/tmp` and invokes `/usr/bin/leaks --outputGraph` to populate `first.memgraph`, `second.memgraph`, and `third.memgraph` locally:

```bash
bash scripts/generate-test-memgraphs.sh
```

### Option 2: Capture from a Physical iOS Device with `xmsl-collector` (Windows / Linux / macOS)

```bash
cargo build --release -p xmsl-collector
./target/release/xmsl-collector \
  --dvt \
  --udid <DEVICE_UDID> \
  --bundle com.example.demo \
  --out tests/fixtures/memgraph/iphone.memgraph
```

### Option 3: Export via macOS `leaks` or Xcode Memory Graph Debugger

- **CLI capture from a debuggable (`get-task-allow`) local process**:
  ```bash
  MallocStackLogging=lite ./your_debug_binary &
  TARGET_PID=$!
  /usr/bin/leaks --outputGraph=tests/fixtures/memgraph/first.memgraph "$TARGET_PID"
  /usr/bin/leaks --fullStackHistory --outputGraph=tests/fixtures/memgraph/second.memgraph "$TARGET_PID"
  kill "$TARGET_PID"
  ```
- **Xcode UI export**: Click **Debug Memory Graph** in Xcode -> **File -> Export Memory Graph...**, and save as `tests/fixtures/memgraph/first.memgraph`.

---

## Running Verification with Fixtures Placed

```bash
# 1. Run workspace unit tests (automatically discovers and validates present fixtures)
cargo test --workspace

# 2. Cross-platform structural invariants and stripped-symbol round-trip (Linux / Windows / macOS)
bash scripts/verify-portable.sh

# 3. macOS fast byte-level differential suite against /usr/bin native tools
bash scripts/verify-fast.sh

# 4. iOS device graph differential suite (defaults to tests/fixtures/memgraph/iphone.memgraph or custom path)
bash scripts/verify-iphone-graph.sh tests/fixtures/memgraph/iphone.memgraph

# 5. Full macOS verification matrix
bash scripts/verify-all.sh
```
