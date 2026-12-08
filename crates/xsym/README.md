**简体中文** | [English](README.en.md)

# xsym

`ios-xtools` 的核心纯 Rust 跨平台符号解析、按段 ASLR 重定位与远程符号服务器客户端库。无需 macOS 或 `CoreSymbolication.framework`，即可在 Windows、Linux 与 macOS 上对 `.memgraph` 中的虚拟地址完成精确符号化与语言反修饰（C++ Itanium ABI / Swift）。

## 核心特性

- **多格式自动识别**：
  - `XSYM 1` 标准 UUID 分片符号库（`<store>/symbols/<u[0..2]>/<u[2..]>.xsym.gz`）
  - `.dSYM` 调试包（`LC_SYMTAB`、DWARF v2–v5 `.debug_info`/`.debug_abbrev`/`.debug_str`/`.debug_line_str` 及 `BCSymbolMaps/*.bcsymbolmap` Bitcode 还原）
  - 32/64 位 Mach-O 与 Universal Fat 二进制（含 Xcode `iOS DeviceSupport/.../Symbols`、`LC_FUNCTION_STARTS` 函数边界推断）
  - `dyld_shared_cache_*`（含 `.01`..`.99` 子缓存分片与 `.symbols` 独立符号文件）
  - Breakpad `.sym` / `.sym.gz` 文本符号文件
  - UTF-8 TSV 覆盖表（`sym`、`name`、`owner`、`content`）
- **多段独立 ASLR / Shared Cache 重定位**：按 `__TEXT`、`__DATA`、`__DATA_CONST`、`__DATA_DIRTY`、`__AUTH` 等段分别计算运行时滑移（slide），同时支持代码帧 PC 与全局变量地址解析。
- **纯 Rust HTTP/HTTPS 符号服务器客户端**：基于 `ureq` + `rustls`（零系统 OpenSSL 依赖），兼容 `XSYM 1`、`debuginfod` 与 Breakpad 路径规范，并支持 `XTOOLS_CACHE_DIR` 本地磁盘缓存。

## 相关文档

- [跨平台外部符号与符号服务器规范](../../docs/zh-CN/architecture/symbolication.md)

## 测试

```bash
cargo test -p xsym
```
