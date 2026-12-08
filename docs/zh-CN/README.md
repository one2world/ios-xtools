**简体中文** | [English](../en/README.md)

# `ios-xtools` 技术文档索引

欢迎查阅 `ios-xtools` 技术文档。所有文档均提供简体中文（`docs/zh-CN/`）与英文（`docs/en/`）1:1 对照版本，点击每篇文档顶部的语言切换链接即可跳转到对应语种页面。

---

## 1. 架构与符号化体系

- **[架构总览与跨平台边界](architecture/overview.md)**：工作区分层设计、实时采集器与零 Apple FFI 离线分析引擎的职责划分，以及 macOS / Linux / Windows 平台能力矩阵。
- **[跨平台外部符号与符号服务器规范](architecture/symbolication.md)**：`xsym` 符号引擎、`XSYM 1` UUID 分片符号库目录协议、多段独立 ASLR 重定位、HTTP/HTTPS 符号服务器探测顺序与本地缓存，以及支持的所有符号输入格式（含 TSV sidecar）。

## 2. 二进制与序列化格式规范

- **[`.memgraph` 容器与核心表结构规范](formats/memgraph.md)**：`bplist00` v2 与 48 字节 `MEMGRAPH` 容器、16 字节双层 Gzip 信封、`processGraphInfo`、`objectDetails` 节点差值编码、`regionData` 128 字节记录、`archivedClassInfos` 类布局与内置 `symbolStore` 二进制结构。
- **[紧凑有向边表（`compactEdgeList`）编码规范](formats/compact-edges.md)**：`directedGraphInfo.compactEdgeList` 的位宽推导（`32 - clz(nodeNamespaceSize)`）、紧凑/扩展记录解码以及 `referenceDetails` 边计数对齐规则。
- **[Malloc 栈日志与 `DISKLOGS` 格式规范](formats/stack-logs.md)**：`VMUGraphStackLogReader` 轻量模式（`backtraceUniquingTableContents` + `nodeToStackIdTable`）与全量模式（`MslUniquingTable` + `nodeToMSLPayloadTable`）、16 字节父链回溯表、尾部追加 `DISKLOGS` 事件流及峰值内存（High-Water Mark）计算。

## 3. 命令行工具参考指南

- **[`xmalloc_history` 使用与算法指南](tools/xmalloc-history.md)**：分配事件、聚合模式、调用树排序比较器、地址/类名/尺寸过滤与折叠修饰符。
- **[`xheap` 使用与算法指南](tools/xheap.md)**：类与 Zone 统计、Darwin `malloc_good_size` 分桶、`--guessNonObjects` 宿主推断、`--layouts` 字段位域还原与 `--diffFrom` 增量对比。
- **[`xleaks` 使用与算法指南](tools/xleaks.md)**：Root 节点判定、强连通分量循环引用泄漏树、iOS / macOS 线程 `@autoreleasepool` 栈页链、支配树、正向/反向引用追踪与退出码约定。
- **[`xvmmap` 使用与算法指南](tools/xvmmap.md)**：虚拟内存区域合并规则、共享缓存拆分、物理页账本、`-stacks` VM 分配回溯与单地址查询。
- **[`xfootprint` 使用与算法指南](tools/xfootprint.md)**：物理内存（Dirty / Clean / Reclaimable / Swapped / Wired）分类口径、多图对比、`-j` JSON 结构与段内 `offset` 计算、`--vmObjectDirty` 与 `--sysFootprint`。
- **[`xsymbols` 使用与部署指南](tools/xsymbols.md)**：`index` / `inspect` / `check` 子命令、CI 符号归档流水线与静态 HTTP/HTTPS 符号服务器部署。
- **[`xmsl-collector` 采集指南](tools/xmsl-collector.md)**：跨平台 `usbmuxd` + Lockdown + DTX `remoteleaks` 真机 `.memgraph` 采集、macOS 本机进程采集与权限要求。

## 4. 测试与验证规范

- **[测试体系、样本放置规范与差分验证指南](testing/verification.md)**：零外部样本单元测试、零 Apple FFI 依赖门禁、用户自备 `.memgraph` 命名与放置约定、`generate-test-memgraphs.sh` 合成样本生成，以及 macOS 原生工具差分对比与非确定性归一化策略。
