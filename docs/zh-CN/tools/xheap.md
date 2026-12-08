**简体中文** | [English](../../en/tools/xheap.md)

# `xheap` 使用与算法指南

`xheap` 是 Apple `heap` 工具的纯 Rust 跨平台离线实现，用于统计 `.memgraph` 中的存活堆块、Malloc Zone 容量直方图、非对象宿主归属与运行时类内存布局。

---

## 1. 命令行语法与参数

```bash
xheap [options] <memgraph>
```

| 参数 | 说明 |
|---|---|
| （默认） | 输出进程头部、各 Malloc Zone 汇总、尺寸分桶直方图，以及按**实例数量降序**排列的类型统计表（含 `COUNT`、`BYTES`、`AVG`） |
| `-s`, `--sortBySize` | 类型统计表改为按**总字节数降序**排列 |
| `-H`, `--humanReadable` | 使用自适应单位（`K` / `M` / `G`）格式化字节数值 |
| `-z`, `--zones` | 按每个 Malloc Zone 分别独立输出直方图与类型拆解表 |
| `-q`, `--quiet` | 省略顶部进程与快照描述头部 |
| `--showSizes` | 将同一类的不同分配尺寸拆分为独立行（如每个大小桶一行） |
| `--guessNonObjects` | 遍历有向引用边，将无类信息（`non-object`）的原始缓冲区归类为引用它的宿主类（如 `<HostClass> (non-object)`） |
| `--sumObjectFields` | 累加类对象直接引用的子缓冲区大小 |
| `--addresses=all\|<pattern>` | 输出所有匹配类名正则与可选大小范围（如 `NSArray`、`malloc[4k-16k]`）的堆块首地址、类名与字节大小 |
| `--layouts=all\|<pattern>` | 解析并格式化匹配类的完整字段布局（支持 ObjC Ivar、C++ 成员、Swift 属性、位域、强/弱引用修饰及匿名联合体） |
| `--diffFrom=<baseline.memgraph>` | 对比同一进程（相同 PID）的两份快照，仅统计在目标快照中新增的堆块（按节点地址+尺寸集合求差） |
| `--noContent` / `--readonlyContent` | 控制字符串/常量内容附加标签的提取策略 |
| `--symbols <path\|url>` / `--dsym <path>` | 加载外部符号源以增强 C++/全局虚表或函数指针类型识别 |

---

## 2. 核心实现细节

- **Darwin `malloc_good_size` 纯 Rust 复刻**：在计算结构体布局尾部填充（padding）与堆分桶对齐时，内置了与 Darwin `libmalloc`（Nano / Tiny / Small / Large 量子步长）完全一致的纯 Rust 尺寸对齐函数。
- **`--diffFrom` 安全校验**：
  - 若目标图与基线图指向同一文件或相同 inode，自动产出一份零增量的合法空报告。
  - 若两份快照记录的进程 `pid` 不同，严格输出与原版一致的跨进程对比错误并以退出码 `255` 退出。

---

## 3. 退出码约定

| 退出码 | 触发场景 |
|---|---|
| `0` | 统计或布局输出成功 |
| `1` | 未知命令行选项或正则语法非法 |
| `255` | 无法读取 `.memgraph`、跨 PID `--diffFrom` 冲突或传入了实时进程名/PID |
