[简体中文](README.md) | **English**

# xleaks

Pure-Rust cross-platform offline `leaks` analyzer in `ios-xtools`. Detects unreachable allocations and retain cycles (strongly connected components), reconstructs per-thread autorelease-pool chains, and renders reference trees, dominator trees, and root-to-node reference traces.

## Usage

```bash
cargo build --release -p xleaks
./target/release/xleaks [options] <memgraph>
```

### Common Options

- Default mode: Prints root leaks and retain-cycle trees with allocation backtraces (exits `1` when leaks are found, `0` when clean).
- `--list`: Prints leaked nodes in classic flat-list format.
- `--groupByType`: Groups child nodes by class across leak trees, `--referenceTree`, `--dominatorTree`, and `--autoreleasePools`.
- `--nostacks` / `--fullStacks` / `-e, --exclude <symbol>` / `-q, --quiet`
- `--autoreleasePools`: Reconstructs cold-to-hot `@autoreleasepool` stack pages and queued object counts per thread.
- `--referenceTree`: Builds a process-wide reference tree starting from Root nodes (thread stacks, registers, globals, kernel references).
- `--dominatorTree[=<pattern|address>]`: Computes the memory dominator tree, optionally filtered by class pattern or node address.
- `--trace=<address>` / `--traceTree=<address>`: Traces shortest reference paths or full reference subtrees from Roots to a target node.
- `--diffFrom=<baseline.memgraph>`: Reports only leaks introduced since a same-PID baseline snapshot.
- `--debug=[histogram|layout|references|contents|stacks|<address>|<pattern>|help]`: Low-level node, layout, and edge inspection modes.
- `--symbols <path|url>` / `--dsym <path>` / `XTOOLS_SYMBOLS`: External symbolication for both code frames and `__DATA` global root symbols (see [`docs/en/tools/xleaks.md`](../../docs/en/tools/xleaks.md)).
- `--outputFile <path>`: Writes output to a file instead of stdout.

> Note: `xleaks` is strictly an offline analyzer and does not attach to live processes or write new graphs; use [`xmsl-collector`](../xmsl-collector/README.en.md) to capture `.memgraph` files.

## Verification

```bash
cargo test -p xleaks
bash crates/xleaks/verify.sh
```
