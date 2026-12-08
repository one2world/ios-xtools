**简体中文** | [English](README.en.md)

# xheap

`ios-xtools` 中的跨平台纯 Rust `heap` 离线分析工具，对 `.memgraph` 中的堆分配块、Zone 分布、ObjC / Swift / C++ 类实例与结构体字段布局进行精确统计。

## 用法

```bash
cargo build --release -p xheap
./target/release/xheap [options] <memgraph>
```

### 常用参数

- 默认模式：按实例数量降序汇总各类型与 Malloc Zone 占用。
- `-s` / `--sortBySize`：按总字节数降序排列。
- `-H` / `--humanReadable`：使用人类可读容量单位（`K` / `M` / `G`）。
- `-z` / `--zones`：按 Malloc Zone 拆分尺寸直方图与分类表。
- `--showSizes`：按（类型，分配尺寸）粒度展开统计。
- `--guessNonObjects`：对非对象块通过指针引用推断可能归属的宿主类。
- `--addresses=all|<pattern>`：列出匹配类名正则及大小范围（如 `CGContext`、`malloc[1k-4k]`）的所有存活块地址。
- `--layouts=all|<pattern>`：输出运行时类的字段偏移、位域、Swift / ObjC 强弱引用修饰及匿名联合体布局。
- `--diffFrom=<baseline.memgraph>`：仅统计目标快照相对同 PID 基线快照新增的堆分配。
- `--symbols <path|url>` / `--dsym <path>`：加载外部符号源辅助解析非对象关联符号（详见 [`docs/zh-CN/tools/xheap.md`](../../docs/zh-CN/tools/xheap.md)）。
- `-q` / `--quiet`：隐藏进程头部信息。

## 验证

```bash
cargo test -p xheap
bash crates/xheap/verify.sh
```
