[简体中文](../../zh-CN/testing/verification.md) | **English**

# Testing, Fixture Placement Convention & Differential Verification

`ios-xtools` organizes verification into two tiers: a **Fresh-Clone Zero-Fixture Gate** that passes 100% out-of-the-box on Windows, Linux, and macOS CI without any proprietary binary snapshots, and an **Optional User-Fixture & macOS Differential Gate** activated automatically whenever `.memgraph` files are placed locally.

---

## 1. Fresh-Clone Zero-Fixture Gate (Default)

No `.memgraph` files are tracked in git. Any clean checkout on macOS, Linux, or Windows can immediately run:

```bash
# 1. Build all workspace release binaries
cargo build --release --workspace

# 2. Execute synthetic in-memory unit tests across all crates (DWARF/Mach-O/XSYM parsing, heap layout/diff, call-tree sorting, compact edges, etc.)
cargo test --workspace

# 3. Audit all 6 offline/symbol binaries for zero Apple PrivateFramework or Objective-C linkage
bash scripts/verify-no-macos.sh

# 4. Run portable cross-platform checks (CLI exit-code contracts, golden usage baselines, synthetic xsymbols store round-trip)
bash scripts/verify-portable.sh
```

---

## 2. User-Supplied `.memgraph` Fixture Convention

All test suites and verification scripts probe `tests/fixtures/memgraph/` (gitignored) for four standardized filenames:

| Standardized Path | Purpose |
|---|---|
| `tests/fixtures/memgraph/first.memgraph` | Primary snapshot (recommended: `MallocStackLogging=lite`); activates full parsing checks across all 6 offline tools, stripped-memgraph + `xsymbols` round-trip verification, and macOS differential tests |
| `tests/fixtures/memgraph/second.memgraph` | Full stack-history snapshot (`--fullStackHistory`); activates `MslUniquingTable` / `DISKLOGS` / `-highWaterMark` checks and same-PID `--diffFrom` snapshot diffs |
| `tests/fixtures/memgraph/third.memgraph` | Independent second-process snapshot; activates 48-byte `MEMGRAPH` container tests, cross-PID `--diffFrom` error diagnostics, and multi-graph `xfootprint` checks |
| `tests/fixtures/memgraph/iphone.memgraph` | Physical iOS device snapshot (or set `IPHONE_MEMGRAPH=/path/to/file.memgraph`); activates `scripts/verify-iphone-graph.sh` arm64/arm64e differential checks |

### Generating Local Synthetic Fixtures on macOS

If you do not have snapshots handy on a macOS workstation, run:

```bash
bash scripts/generate-test-memgraphs.sh
```

This script compiles a disposable 35-line Objective-C target in `/tmp` and populates `first.memgraph`, `second.memgraph`, and `third.memgraph` locally (complete with stack logs, retain-cycle leaks, and multi-bucket allocations). Remove them anytime via `rm -f tests/fixtures/memgraph/*.memgraph`. See [`../../../tests/fixtures/memgraph/README.en.md`](../../../tests/fixtures/memgraph/README.en.md) for capture options.

---

## 3. macOS Native `/usr/bin` Differential Suite

Once one or more `.memgraph` fixtures are placed on a macOS host, run differential comparisons against `/usr/bin/{malloc_history,heap,leaks,vmmap,footprint}`:

```bash
# Fast differential suite (all per-crate verify.sh scripts + portable checks)
bash scripts/verify-fast.sh

# Full suite (adds xmsl-collector /tmp live capture integration test + iPhone fixture checks)
bash scripts/verify-all.sh

# Run differential verification against any specific iOS or custom .memgraph
bash scripts/verify-iphone-graph.sh /path/to/your_app.memgraph
```

---

## 4. Proven Upstream Nondeterminism Normalization Policy

Several native `/usr/bin` tools iterate ASLR-hashed pointer collections, causing two consecutive runs of Apple's own binary on the same `.memgraph` to permute tied rows. Differential scripts enforce strict byte-for-byte comparison (`cmp -s`) everywhere except these proven upstream nondeterministic ties:

1. **`/usr/bin/footprint` Equal-Value Category Ties & JSON Key Order**:
   - Native `footprint` aggregates categories in pointer-hashed `NSDictionary` buckets, permuting tied category rows (e.g. `0 B` Swapped) across runs. `xfootprint` tie-breaks deterministically by category name; verification scripts sort equal-value tie groups and compare parsed `-j` JSON trees structurally (validating monotonicity on `start_time`/`end_time` wall-clock fields).
2. **`/usr/bin/vmmap -sortBySize` Tied Summary Rows**:
   - Equal `Dirty + Swapped` summary rows are tie-normalized while region tables and all non-`-sortBySize` modes remain strictly byte-identical.
3. **`/usr/bin/malloc_history -callTree -showContent` Equal-Weight Siblings**:
   - `scripts/tools/normalize-calltree.py` canonicalizes sibling ordering strictly within contiguous runs sharing identical `(count, size)`, preserving exact counts, byte totals, labels, and parent-child structure.
4. **Analyzer Self-PID Prefixes**:
   - Error prefixes embedding the analyzer's own runtime PID (e.g. `leaks[<pid>]:`) normalize `[<pid>]` to `[PID]`.
