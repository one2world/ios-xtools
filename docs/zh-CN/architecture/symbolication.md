**简体中文** | [English](../../en/architecture/symbolication.md)

# 跨平台外部符号与符号服务器规范

当在 Windows、Linux 或无符号缓存的 CI 节点上采集 `.memgraph`，或者目标应用为已剥离符号表（stripped）的 Release 包时，`.memgraph` 内置的 `symbolStore` 往往不包含业务符号或系统库符号。

`ios-xtools` 通过 `xsym` 引擎与 `xsymbols` 工具提供了完全脱离 macOS 与 `CoreSymbolication.framework` 的跨平台符号化方案。

---

## 1. 命令行与环境变量配置

所有离线分析工具（`xmalloc_history`、`xleaks`、`xvmmap`、`xheap`、`xfootprint`）及 `xsymbols check` 均统一支持以下符号参数：

```bash
# 传入一个或多个本地符号库目录、单文件或 HTTP(S) 符号服务器根 URL：
xmalloc_history app.memgraph -callTree \
  --symbols https://symbols.example.com \
  --dsym ./MyApp.app.dSYM

xleaks app.memgraph --symbols ./symbol-store --symbols ./MyFramework.framework.dSYM
xvmmap -stacks --symbols ./symbol-store app.memgraph

# 或通过环境变量全局配置（支持使用 ',' 或 ';' 分隔多个源）：
export XTOOLS_SYMBOLS="https://symbols.example.com,./local-dsyms"
export XTOOLS_CACHE_DIR="/tmp/ios-xtools-symcache"   # 可选：自定义 HTTP 符号缓存目录
xmalloc_history app.memgraph -callTree
```

优先级顺序：
1. 命令行 `--symbols <source>` / `--dsym <path>` 指定的所有外部源（按传入顺序合并；对同一地址，外部精确符号可补全或覆盖 `.memgraph` 内置缺失项）。
2. `XTOOLS_SYMBOLS` 环境变量中配置的符号源列表。
3. `.memgraph` 内置的 `details.processGraphInfo.symbolStore` 与 `regionSymbolNameRanges`。

---

## 2. 标准符号库规范（`XSYM 1`）

使用 `xsymbols index` 可将体积极大的 Xcode `iOS DeviceSupport`、`dyld_shared_cache` 与 `.dSYM` 调试包一次性提取并压缩为轻量的按 `LC_UUID` 分片静态目录：

```bash
xsymbols index \
  --out ./symbol-store \
  "~/Library/Developer/Xcode/iOS DeviceSupport/<Device_OS>/Symbols" \
  ./MyApp.app.dSYM \
  ./MyFramework.framework.dSYM
```

### 2.1 目录结构

生成的目录无需任何后端动态服务，可直接托管至 Nginx、Caddy、Amazon S3、阿里云 OSS、MinIO 或任意 CDN：

```text
<store>/
  manifest.tsv
  symbols/
    <uuid[0..2]>/
      <uuid[2..32]>.xsym.gz
```

其中 `<uuid>` 为二进制 Mach-O `LC_UUID` 的 32 位全小写无连字符十六进制字符串（例如 `a1b2c3d4e5f60718293a4b5c6d7e8f90` 对应 `symbols/a1/b2c3d4e5f60718293a4b5c6d7e8f90.xsym.gz`）。

### 2.2 `XSYM 1` 文件格式

解压后的 `.xsym` 为 UTF-8 行文本格式：

```text
XSYM 1
MODULE <uuid_32hex> <arch> <image_name>
SEG <seg_name> <hex_vmaddr> <hex_vmsize>
SYM <seg_index> <hex_offset_in_seg> <hex_size> <symbol_name>
```

- `SEG` 记录静态链接时各段（如 `__TEXT`、`__DATA`、`__DATA_CONST`、`__DATA_DIRTY`、`__AUTH`）的基准虚拟地址与长度。
- `SYM` 记录符号所属段索引、段内相对偏移、符号字节跨度与名称（保留原始名称或已反修饰名称，`xsym` 加载时支持按需对 `_Z...` C++ Itanium 符号与 `$s...` / `_$s...` Swift 符号执行反修饰）。

---

## 3. 多段独立 ASLR 与 `dyld_shared_cache` 重定位原理

在 iOS / macOS 上，进入 `dyld_shared_cache` 的系统库在运行时会将 `__TEXT` 与 `__DATA` / `__DATA_CONST` / `__AUTH` 拆分映射到相距甚远的不同虚拟地址区间，其运行时滑移（slide）**并非单一常数**。

`xsym` 在解析 `.memgraph` 时：
1. 从 `.memgraph` 的 `SymbolOwner` 表与 `Binary Images` 表提取每个镜像的 16 字节 `LC_UUID` 及各段运行时实际加载区间 `[runtime_vmaddr, runtime_vmaddr + vmsize)`。
2. 将外部符号文件中的每个段与运行时同名段独立匹配，建立分段映射：`runtime_addr = runtime_seg_vmaddr + offset_in_seg`。
3. 因此，无论是 `__TEXT` 中的函数调用栈帧 PC，还是 `xleaks` 根引用路径中位于 `__DATA` / `__DATA_DIRTY` 的全局单例指针，都能跨 ASLR 与共享缓存滑移精确定位。

---

## 4. HTTP/HTTPS 符号服务器探测协议与缓存

当 `--symbols` 或 `XTOOLS_SYMBOLS` 包含 `http://` 或 `https://` 基础 URL（`<base>`）时，`xsym` 内置的纯 Rust 客户端（`ureq` + `rustls`）会对 `.memgraph` 中缺失符号的镜像 UUID 按以下顺序探测：

1. `<base>/symbols/<u[0..2]>/<u[2..32]>.xsym.gz`（标准 `XSYM 1` 分片库）
2. `<base>/<u[0..2]>/<u[2..32]>.xsym.gz`
3. `<base>/symbols/<u[0..2]>/<u[2..32]>.sym.gz` / `.xsym` / `.sym`
4. `<base>/buildid/<uuid_32hex>/debuginfo`（兼容 `debuginfod` 协议）
5. `<base>/<image_name>/<BREAKPAD_ID>/<image_name>.sym`（兼容 Mozilla / Breakpad 符号服务器）

命中的响应会自动写入本地缓存目录 `$XTOOLS_CACHE_DIR/<u[0..2]>/<u[2..32]>.symcache`（未设置 `XTOOLS_CACHE_DIR` 时默认使用系统临时缓存目录下的 `ios-xtools-symcache`），后续分析同一系统版本或同一构建包时无需重复发起网络请求。

---

## 5. 支持的全部符号输入格式

`xsym` 与 `xsymbols` 通过魔数与目录结构自动识别以下 6 类输入：

1. **`XSYM 1` 分片目录及单个 `.xsym` / `.xsym.gz` 文件**。
2. **`.dSYM` 调试包**：自动扫描 `Contents/Resources/DWARF/*`，合并 `LC_SYMTAB` 与 DWARF v2–v5（`.debug_info`、`.debug_abbrev`、`.debug_str`、`.debug_line_str` 子程序地址区间），并支持通过 `BCSymbolMaps/<uuid>.bcsymbolmap` 还原 Bitcode 混淆符号 `__hidden#N_`。
3. **32/64 位 Mach-O 与 Universal Fat 二进制目录**：包括 Xcode `iOS DeviceSupport/<Device_OS>/Symbols` 目录；当符号表未记录函数尺寸时，结合 `LC_FUNCTION_STARTS` 自动推断精确函数边界。
4. **`dyld_shared_cache_*` 镜像**：支持主缓存、`.01`..`.99` 子缓存分片及配套 `.symbols` 本地符号表文件。
5. **Breakpad `.sym` / `.sym.gz` 文件**：解析 `MODULE`、`FUNC` 与 `PUBLIC` 记录。
6. **TSV 覆盖表（Sidecar）**：UTF-8 制表符分隔文本文件，适合人工修补少量符号或通过 `scripts/tools/sidecar-from-report.py` 从历史报告迁移符号：

```text
# 1) 与 ASLR 无关的 UUID + 镜像相对偏移符号记录：
sym	<uuid_hex>	<hex_offset>	[hex_size]	<symbol_name>

# 2) 针对单份快照运行时 PC 的名称、归属库与内容描述覆盖：
name	<hex_pc>	<full_name>	<display_name>
owner	<image_tail>	<owner_label>
content	<hex_addr>	[dec_size]	<content_description>
```
