# Suite reconstruction status

## Exact, regression-locked

| tool | coverage |
|---|---|
| `xmalloc_history` | `verify.sh` / `logic_verify.sh` / `verify_matrix.sh` / `verify_extra_graphs.sh` / `verify_modifiers.sh`; `first`/`second`/`third` all modes (`-allBySize`, `-allByCount`, `-allEvents`, `-callTree`); single & multi-address `-callTree` (branch markers `+`/`!`/`:`, leaf vs internal count propagation); class/size pattern filters; `-highWaterMark`, `-uniquingTableStats`, `--forkCorpse`, and exact diagnostic/abort behavior |
| `xheap` | `first`/`second`/`third` + iPhone `ChentangGuard-492.memgraph` default, `-q`, `-s`, `-H`, `-z`, `--addresses=<regex/size>`, `--noContent`, `--readonlyContent`, `--guessNonObjects`, `--sumObjectFields`, `--showSizes`, `--forkCorpse`, `--layouts=<pattern>`, `--layouts=all` (exact CF hash-table bucket order + pure-Rust Darwin `malloc_good_size` + Swift/C++/ObjC ivar layout formatting), `--diffFrom` (same-file, symlink/relative same-inode, cross-PID error, overlapping/disjoint same-PID node subtraction), single/double-hyphen CLI options, and `-help` |
| `xleaks` | `first`/`second`/`third` + iPhone `ChentangGuard-492.memgraph` default leak trees, `--list`, `--nostacks`, `-q`, `--groupByType` (+`--nostacks`), `-nosources`, `-fullStacks`, `-e/--exclude`, `--autoreleasePools` (iOS non-empty hot-to-cold pool chains via `thread-specific-data key 43` and dyld `_main_thread + 0x238`, plus macOS empty pools), `--referenceTree`, `--dominatorTree` (unfiltered, `=<pattern>`, `=<addr>`), `--debug` (`histogram`, `layout`, `references`, `contents`, `stacks`, `=<addr>`, `=<pattern>`, `help`), `--trace` & `--traceTree` (exact `nodeForAddress:` binary search, 0-root & non-zero-root paths, hex prefix & class-pattern rules), `--outputFile`, `--diffFrom` (same-file, same-inode, cross-PID, same-PID diff), `--conservative`, content flags, and exact post-parse error priority |
| `xvmmap` | `first`/`second`/`third` + iPhone `ChentangGuard-492.memgraph` default map and `-summary`, `-pages`, `-v/-verbose`, `-w/-wide`, `-submap`, `-noCoalesce`, `-allSplitLibs`, `-interleaved`, `-a/-attributes`, `-sortBySize`, `-stacks`/`-fullStacks` (VM allocation backtraces via `VMUGraphStackLogReader`), `<address>` region/malloc node queries, `-forkCorpse`/`-physFootprint` no-op flags, and `-help` |
| `xfootprint` | `first`/`second`/`third` + iPhone `ChentangGuard-492.memgraph` single-graph and multi-graph reports: summary, `--noCategories`, `-f pages`, `-f bytes`, `--sort` (case-insensitive + `category` byte-exact), `--swapped`, `--wired`, `-w/--wide`, `-v`, `-w -v`, `-j/--json` (exact `processes[0].regions` including all `offset` fields across MALLOC, `dyld private memory`, shared-cache, and per-image `__LINKEDIT`), `--vmObjectDirty` and multi-memgraph analysis-mode conflict checks, `--minFootprint`, `-p/--proc/--pid`, `--unmapped`, `-a/--all`, `--sysFootprint`, `getopt_long_only` `=`/attached short flags, and `-help` |
| `xmsl-collector` | Strict CLI validation (unknown flags, missing option values, invalid/non-positive PIDs, missing `--dvt` required parameters all exit `2` with diagnostic); local `--pid/--out` raw `MslUniquingTable` and `--graph` `.memgraph` end-to-end capture on owned `/tmp` target (`integration.sh`); `--dvt --udid` iOS device `SerializedGraph` capture over usbmuxd/lockdown + DTX |
| real iPhone graph | `work/ChentangGuard-492.memgraph` (iPhone X, ChentangGuard pid 492): all 5 offline tools (`xleaks`, `xheap`, `xvmmap`, `xmalloc_history`, `xfootprint`) verified exact via `scripts/verify-iphone-graph.sh` and per-crate `verify.sh` |

## Portability & Zero-FFI Architecture

- `xmalloc_history`, `xheap`, `xleaks`, and `xvmmap` contain **zero** `extern "C"`, `#[link]`, Objective-C, CoreFoundation, or Apple PrivateFramework imports, and zero `target_os = "macos"` branches.
- `xfootprint` contains zero Apple framework dependencies; only live host-counter queries for `--sysFootprint` and Mach uptime timestamps link `libSystem` under `#[cfg(target_os = "macos")]`, with clean portable implementations under `#[cfg(not(target_os = "macos"))]`.
- `xmsl-collector` gates macOS Mach-port task inspection under `#[cfg(target_os = "macos")]` while keeping CLI validation and DVT `SerializedGraph` plist extraction cross-platform.
- Verified by `crates/xmalloc-history/verify_no_macos.sh` across all 5 release analysis binaries (`otool -L` and `nm -u`).

## Explicit Offline Scope Boundaries (`AGENTS.md` §1a)

- The 5 analysis binaries (`xmalloc_history`, `xheap`, `xleaks`, `xvmmap`, `xfootprint`) operate strictly on offline `.memgraph` / sidecar inputs in Phase 1:
  - Passing a bare numeric PID or process name emits the exact original process-lookup failure diagnostic and exit status (`255` for `heap`/`leaks`/`vmmap`/`malloc_history`, `66` for `footprint`).
  - Live-capture / mutation flags in `xleaks` (`--outputGraph=<path>`, `--atExit`, `--allProcesses`, `--symbolicate`, `--postprocessGraph`) explicitly exit `2` with `[unsupported]` directing users to `xmsl-collector`, while `--outputGraph` / `--outputGraph=` / `--fullStackHistory` without a valid output path preserve `/usr/bin/leaks`'s exact `[invalid usage]` error priority (exit `255`).

## Proven Original Nondeterminism Policy

1. **`/usr/bin/footprint` equal-value category tie order & JSON key order**:
   - `/usr/bin/footprint` stores per-category aggregates in `NSDictionary` / `NSMutableSet` keyed by object pointers, so categories with identical sort keys (e.g. equal dirty bytes in default summary, `--sort swapped`, or multi-memgraph conflict sets) and JSON object keys vary across invocations due to ASLR pointer hashing.
   - `xfootprint` uses a deterministic tie-breaker; `crates/xfootprint/verify.sh` and `scripts/verify-iphone-graph.sh` verify byte-exactness on deterministic modes (`--sort category`, `-v` region table, `-help`, error diagnostics) and compare parsed JSON structures / sorted equal-tie summary lines where `/usr/bin/footprint` varies.
2. **`/usr/bin/vmmap -sortBySize` summary equal-size category rows**:
   - Verified with tie-normalized comparison on equal `dirty + swapped` summary lines while keeping region tables and all non-`sortBySize` modes strictly byte-identical (`cmp -s`).
3. **Diagnostic PIDs & timestamps**:
   - Messages embedding the analyzer's own PID (`leaks[<pid>]:`, `heap[<pid>]:`, `vmmap[<pid>]:`, `malloc_history[<pid>]:`) normalize `[<pid>] -> [PID]`, and `footprint -j` `start_time`/`end_time` wall-clock timestamps validate schema and monotonicity while comparing all other JSON fields for exact equality.
