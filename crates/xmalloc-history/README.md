# xmalloc_history

`ios-xtools` 中的跨平台纯 Rust `malloc_history` 离线分析工具，无需 Apple 私有框架即可在 macOS、Linux 与 Windows 上解析 `.memgraph` 中的 Malloc / VM 分配栈日志。

## 用法

```bash
cargo build --release -p xmalloc-history
./target/release/xmalloc_history <memgraph> -callTree [options] [<address> ... | <classes-pattern>]
```

### 支持模式与常用参数

- `-allEvents`：按分配顺序列出记录及调用栈（支持 `-showContent` / `-noContent` / `-readonlyContent`）。
- `-allBySize` / `-allByCount`：按总字节数或分配次数聚合相同调用栈。
- `-callTree`：生成树状调用栈聚合视图，支持：
  - `-invert`、`-virtual`、`-ignoreThreads`、`-collapseRecursion`
  - `-chargeSystemLibraries`、`-consolidateAllBySymbol`、`-consolidateSystemFramesBySymbol`
  - 单地址或多地址过滤（如 `0x1003c4000 0x100470000`）
  - 类名正则与分配大小范围过滤（如 `CFData[16k-]`、`malloc[1024]`）
- `-highWaterMark` / `-uniquingTableStats` / `-fullStacks` / `-machineReadableOutput` / `-q`
- `--symbols <tsv>`：可选外部符号与镜像归属 sidecar 表（见 [`../../docs/symbol-sidecar.md`](../../docs/symbol-sidecar.md)）。

## 验证

```bash
cargo test -p xmalloc-history
bash crates/xmalloc-history/verify.sh
bash crates/xmalloc-history/verify_extra_graphs.sh
bash crates/xmalloc-history/verify_no_macos.sh
```
