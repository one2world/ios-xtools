**简体中文** | [English](README.en.md)

# xmalloc_history

`ios-xtools` 中的跨平台纯 Rust `malloc_history` 离线分析工具，无需 Apple 私有框架即可在 macOS、Linux 与 Windows 上解析 `.memgraph` 中的 Malloc 与 VM 分配调用栈日志。

## 用法

```bash
cargo build --release -p xmalloc-history
./target/release/xmalloc_history <memgraph> -callTree [options] [<address> ... | <classes-pattern>]
```

### 支持模式与常用参数

- `-allEvents`：按记录顺序列出分配事件及完整调用栈（支持 `-showContent` / `-noContent` / `-readonlyContent`）。
- `-allBySize` / `-allByCount`：按总字节数或分配次数聚合相同调用栈。
- `-callTree`：生成树状调用栈聚合视图，支持：
  - `-invert`、`-virtual`、`-ignoreThreads`、`-collapseRecursion`
  - `-chargeSystemLibraries`、`-consolidateAllBySymbol`、`-consolidateSystemFramesBySymbol`
  - 单地址或多地址过滤（如 `0x1003c4000 0x100470000`）
  - 类名正则与分配大小范围过滤（如 `CFData[16k-]`、`malloc[1024]`）
- `-highWaterMark` / `-uniquingTableStats` / `-fullStacks` / `-machineReadableOutput` / `-q`
- `--symbols <path|url>` / `--dsym <path>` / `XTOOLS_SYMBOLS`：支持本地符号库、`.dSYM`、TSV sidecar 与 HTTP(S) 符号服务器（详见 [`docs/zh-CN/tools/xmalloc-history.md`](../../docs/zh-CN/tools/xmalloc-history.md)）。

## 验证

```bash
cargo test -p xmalloc-history
bash crates/xmalloc-history/verify.sh
bash scripts/verify-no-macos.sh
```
