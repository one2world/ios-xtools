# xleaks

`ios-xtools` 中的跨平台纯 Rust `leaks` 离线分析工具，支持泄漏检测、循环引用识别、自动释放池链分析、正向引用树、支配树与反向引用追踪。

## 用法

```bash
cargo build --release -p xleaks
./target/release/xleaks [options] <memgraph>
```

### 常用参数

- 默认模式：输出按根泄漏与循环引用聚合的泄漏树及分配调用栈（存在泄漏时退出码为 `1`，无泄漏为 `0`）。
- `--list`：经典逐块列表格式输出泄漏节点。
- `--groupByType`：在泄漏树、`--referenceTree`、`--dominatorTree` 与 `--autoreleasePools` 中按类型聚合子节点。
- `--nostacks` / `--fullStacks` / `-e, --exclude <symbol>` / `-q, --quiet`
- `--autoreleasePools`：按线程解析并还原从冷到热的 `@autoreleasepool` 栈页与池内对象计数。
- `--referenceTree`：从进程 Root（栈、寄存器、全局变量、内核引用）出发构建全图引用树。
- `--dominatorTree[=<pattern|address>]`：构建内存支配树，支持按类名模式或节点地址过滤子树。
- `--trace=<address>` / `--traceTree=<address>`：追踪从 Root 到指定堆块或 VM 节点的引用链 / 反向引用树。
- `--diffFrom=<baseline.memgraph>`：仅报告相对同 PID 基线快照新增的泄漏。
- `--debug=[histogram|layout|references|contents|stacks|<address>|<pattern>|help]`：底层节点、布局与边调试视图。
- `--outputFile <path>`：将报告写入指定文件。

> 注：`xleaks` 为离线分析器，不向目标进程附加或写出新内存图；采集 `.memgraph` 请使用 `xmsl-collector`。

## 验证

```bash
cargo test -p xleaks
bash crates/xleaks/verify.sh
```
