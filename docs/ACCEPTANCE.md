# Acceptance Standard

## Current milestone scope

The current milestone is verified on macOS.  Linux/Windows build and runtime
gates remain defined in `.github/workflows/ci.yml` but are deferred for this
milestone; they are not a completion blocker while explicitly descoped.


This project has two result levels: **logic** and **raw**.  A release must
state which level each mode meets; it must never silently emit a partial
stream as if it were complete.

## 1. Required build/test gates

```text
cargo test                                   # unit tests, no skipped failures
crates/xmalloc-history/verify.sh                          # first graph: 5/5
crates/xmalloc-history/verify.sh --logic                  # first graph: logic 12/12
Linux musl + Windows GNU release builds
```

Runtime execution of the Linux/Windows binaries is a separate gate; a build
alone is not runtime acceptance.

## 2. Result levels

### Exact (raw)

stdout, stderr, exit status and decompressed bytes match the reference.

### Logic

The tree is identical after canonicalizing **only** contiguous sibling runs
with identical `(count, bytes)`.  Every count, byte size, name, depth and
child is preserved.  The raw result is still reported separately.

### Partial

Used only for a graph whose archived data is incomplete (for example a
full-stack graph without historical FREE records).  Partial output is never
the default:

```text
-allEvents / -allBySize / -allByCount  -> error unless --allow-partial
```

`--allow-partial` prints a stderr warning stating how many records are
missing.

## 3. Graph matrix

| graph | callTree | allEvents | allBySize / allByCount | names/content |
|---|---|---|---|---|
| first lite | exact | exact | exact | built-in + small compatibility table |
| third lite | exact (built-in) | exact (built-in) | exact (built-in) | built-in names/content; one raw content tie |
| second full | exact | exact | exact | authoritative sidecar |

A mode that is not supported must fail explicitly; it must not fall back to a
silently smaller stream.

## 4. Sidecar contract

`--symbols <path>` carries `name`, `owner`, and `content` records.  It is an
optional override.  The built-in path now includes a bundled Swift demangler
(`swift-demangler`, C++ compiled from source); names it cannot resolve still
fail with:

```text
graph contains raw Swift symbols; the built-in demangler cannot render them
(pass --symbols with an authoritative name table)
```

The port does not silently emit raw `$s…` names.  A sidecar remains
authoritative input, not a dump of the port's own output.

## 5. Root ordering rule

Root children use `comparePuttingMainThreadFirst:`.  For ordinary
equal-weight nodes that comparator is `Equal`, and Foundation's sort reverses
an all-equal run.  The port reverses the root child array before a stable
weight-only sort, reproducing the original order.  The first graph now passes **raw 12/12**;
the third graph is raw 11/12 (one content/charge tie).  The normalizer remains
available as a fallback/diagnostic for other graphs.

## 6. CI gates

`.github/workflows/ci.yml` runs:

- `cargo test` and `cargo build --release` on Ubuntu, Windows and macOS;
- exact `verify.sh` on Linux, macOS and Windows Git Bash (the baselines
  are checked in); `verify.sh` uses `sha256sum`, `shasum`, or `openssl` as
  available;
- a Windows Bash smoke test for the usage banner.

The workflow is the executable-acceptance gate for Linux/Windows when a
runner is available.  Local execution on this host is limited to the macOS
binary: no `qemu`, `wine` or container runtime was available in the session.

## 7. Script portability

`verify.sh` and `logic_verify.sh` fall back to the `.exe` suffix when the
bare executable name is absent, so the Windows Git Bash gate invokes
`malloc_history.exe`.  `verify.sh` uses `sha256sum`, then
`shasum -a 256`, then `openssl dgst -sha256 -r`.  This is required for Ubuntu and Windows Git Bash
CI exact gates.
CI artifact paths are repo-relative (`target/...`) because
`actions/upload-artifact` does not honor job working-directory defaults.

## 8. Apple-runtime independence

The macOS release binary links only `/usr/lib/libSystem.B.dylib`; it has no
Foundation/AppKit/Objective-C framework dependency and no `objc_*`/`NS*`
symbol imports.  The Linux musl binary is static; the Windows GNU binary is a
PE32+ console executable.  All graph decoding and tree building are in Rust.

### Cross-compiled test binaries

`cargo test --no-run --target x86_64-unknown-linux-musl` and
`--target x86_64-pc-windows-gnu` both produce test executables; this verifies
the test suite compiles for the target ABIs even when the host cannot execute
them.  Execution remains a CI gate.

### Windows baseline decompression

If `gzip` is unavailable, `verify.sh` falls back to `python3 -` with the
`gzip` module (GitHub Windows runners provide Python 3), so the exact CI gate
does not depend on Git Bash shipping `gzip`.


## 9. No Apple-runtime dependency audit

`crates/xmalloc-history/verify_no_macos.sh` is a mechanical gate:

- rejects `#[link]`, `extern "C"`, `Command::new`, `dlsym`, `objc_*`,
  `target_os = "macos"` in Rust source;
- rejects a `build.rs`;
- rejects Apple/Objective-C/`-sys` crates in `cargo tree`;
- on macOS, rejects Foundation/AppKit/CoreFoundation linkage in `otool -L`;
- rejects undefined Apple runtime imports in `nm -u` (allowing the C runtime
  helpers `__NSGetArgc/__NSGetArgv` and `__Unwind_*`).

It passes with only `/usr/lib/libSystem.B.dylib` linked.

## 10. Logic equivalence definition

A callTree result is logic-equivalent when:

1. every node's `count`, `bytes`, `name`, `pc`, flags and depth are unchanged;
2. every parent/child edge is unchanged;
3. the only permitted difference is the order of a contiguous sibling run
   whose `(count, bytes)` are identical;
4. the comparison is applied to `allEvents`, `allBySize`, `allByCount`,
   `callTree`, and all exercised flags;
5. sidecar names/owners/content are authoritative input and are applied
   identically to both compared trees.

Raw byte equality is reported separately and is not silently replaced by the
logic result.

## 11. One-command macOS gate

```text
crates/xmalloc-history/verify_macos_acceptance.sh
```

runs `cargo test`, `verify_no_macos.sh`, `verify.sh --logic`, and (when
`THIRD_GRAPH` is set) `verify_multi.sh`.

## 12. Parameter/error matrix

`crates/xmalloc-history/verify_matrix.sh` runs 33 mode/flag/error cases against the macOS
oracle.  It compares stdout, exit status and stderr, with one documented
stderr-only normalization: the `(VMUBacktraceUniquing): Invalid parent node`
warning is emitted a different number of times by the two implementations.
All stdout bytes and exit codes are exact.

Current result:

```text
matrix: PASS=33 FAIL=0
```

## 13. Full-stack disk logs are appended

The second sample's plist payload ends at 606250, followed by a 1,305,926-byte
`DISKLOGS` region with 40,809 32-byte records.  The earlier "431 records are
absent" conclusion only inspected the plist payload.  See
[disk-logs.md](disk-logs.md).

## 14. `-callTree` classes-pattern

`-callTree '<classes-pattern>'` filters live objects by the archived class
display name and matches the reference byte-for-byte for `.*`, `Malloc.*`,
`NS.*`, `CF.*`, `Swift.*` and `.*Data.*`, including the pattern header and
no-stack suppression.

The third graph's `-chargeSystemLibraries -showContent` still differs in the
order of equal-weight 64-byte content runs.  The label intern rank follows
the unique-stack order and each stack's live-map member order, matching the
source's range arrays, but Foundation's string-pointer order is not yet
reproduced (27 lines).

## 15. Image owner metadata boundary

Seven image owner names are not derivable from the memgraph alone; they are
stored as an embedded metadata table keyed by `(Binary Images name,
basename)`.  See [image-owner-metadata.md](image-owner-metadata.md).  All
other images use the name column (allEvents) or basename (callTree).
