**简体中文** | [English](../../en/architecture/overview.md)

# 架构总览与跨平台边界

`ios-xtools` 采用**采集与离线分析彻底解耦**的分层架构，使 iOS / macOS 内存诊断不再受限于 macOS 宿主机或 Xcode 私有框架。

---

## 1. 工作区分层架构

```mermaid
flowchart TD
    subgraph Target["目标设备 / 进程"]
        IOS["iOS 真机 (Developer Mode / DVT)"]
        MAC["macOS 本地受控进程"]
    end

    subgraph Acquisition["采集层 (crates/xmsl-collector)"]
        COLL["xmsl-collector\n(usbmuxd + Lockdown + DTX remoteleaks / macOS task)"]
    end

    subgraph Artifacts["离线工件与符号源"]
        MG[".memgraph 内存快照"]
        SYM["XSYM 1 符号服务器 / .dSYM / DeviceSupport / dyld_shared_cache"]
    end

    subgraph Engine["纯 Rust 跨平台符号与离线分析层 (macOS / Linux / Windows)"]
        XSYM["xsym (符号解析、按段重定位、HTTP/HTTPS 缓存客户端)"]
        XSYMBOLS["xsymbols (符号库构建与覆盖率核验 CLI)"]
        XMH["xmalloc_history"]
        XHEAP["xheap"]
        XLEAKS["xleaks"]
        XVMMAP["xvmmap"]
        XFP["xfootprint"]
    end

    IOS --> COLL
    MAC --> COLL
    COLL --> MG
    SYM --> XSYM
    XSYMBOLS --> SYM
    MG --> XMH & XHEAP & XLEAKS & XVMMAP & XFP & XSYMBOLS
    XSYM --> XMH & XHEAP & XLEAKS & XVMMAP & XFP & XSYMBOLS
```

### 核心职责划分

1. **采集层（`xmsl-collector`）**：
   - 唯一与运行中设备或目标进程交互的组件。
   - **iOS 真机模式（`--dvt --udid`）**：基于纯 Rust 实现的 `usbmuxd` 套接字协议、Lockdown 配对会话与 DTX `com.apple.instruments.server.services.remoteleaks` 服务通道，在 Windows、Linux 和 macOS 上均可直接拉起或附加 iOS 进程并导出标准 `.memgraph`。
   - **macOS 本地模式（`--pid`）**：通过 `#[cfg(target_os = "macos")]` 条件编译封装本机进程 `MslUniquingTable` 与 `.memgraph` 导出。
2. **符号服务层（`xsym` 库 + `xsymbols` CLI）**：
   - 零外部工具依赖地解析 `.dSYM`（DWARF v2–v5 + `.bcsymbolmap`）、Mach-O / Fat、`iOS DeviceSupport`、`dyld_shared_cache`、Breakpad `.sym`、TSV 覆盖表与 `XSYM 1` 分片符号库。
   - 提供基于 `ureq` + `rustls` 的纯 Rust HTTP/HTTPS 客户端，支持跨平台按 `LC_UUID` 按需拉取并缓存符号。
3. **离线分析层（`xmalloc_history`、`xheap`、`xleaks`、`xvmmap`、`xfootprint`）**：
   - 严格针对离线 `.memgraph` 与符号源工作，不调用 `task_for_pid`、不链接任何 Apple 私有框架。

---

## 2. 零 Apple 私有框架（Zero-Apple-FFI）约束

- `xsym`、`xsymbols`、`xmalloc_history`、`xheap`、`xleaks`、`xvmmap` 包含 **零** `extern "C"`、`#[link]`、Objective-C 运行时、`CoreFoundation`、`Symbolication.framework` 或 `CoreSymbolication.framework` 依赖，且没有任何 `target_os = "macos"` 条件分支，在所有平台上执行完全一致的确定性解析代码。
- `xfootprint` 核心解析与 JSON/表格渲染代码 100% 跨平台；仅在用户显式传入 `--sysFootprint` 查询宿主机内核物理内存计数器时，才在 `#[cfg(target_os = "macos")]` 下调用 `libSystem` `sysctl`，其余平台提供安全的可移植回退实现。
- `scripts/verify-no-macos.sh` 在 CI 与发布验证中对上述 6 个二进制执行静态符号与动态库链接审计（macOS `otool -L` / `nm -u`、Linux `ldd`），禁止任何 `PrivateFrameworks`、`Symbolication`、`CoreFoundation` 或 Objective-C 符号混入。

---

## 3. 跨平台能力矩阵

| 功能模块 | macOS | Linux | Windows |
|---|---|---|---|
| `xmalloc_history` 离线分析 | 完整支持 | 完整支持 | 完整支持 |
| `xheap` 离线分析 | 完整支持 | 完整支持 | 完整支持 |
| `xleaks` 离线分析 | 完整支持 | 完整支持 | 完整支持 |
| `xvmmap` 离线分析 | 完整支持 | 完整支持 | 完整支持 |
| `xfootprint` 离线分析（含 `-j` JSON） | 完整支持（含 `--sysFootprint`） | 完整支持 | 完整支持 |
| `xsymbols` 符号库构建与核验 | 完整支持 | 完整支持 | 完整支持 |
| HTTP/HTTPS 远程符号服务器与本地缓存 | 完整支持 | 完整支持 | 完整支持 |
| `xmsl-collector --dvt` iOS 真机 `.memgraph` 采集 | 完整支持 | 完整支持（需 `usbmuxd`） | 完整支持（需 Apple Mobile Device / `usbmuxd`） |
| `xmsl-collector --pid` macOS 本地进程采集 | 完整支持 | 不适用（仅限 macOS 进程） | 不适用（仅限 macOS 进程） |

---

## 4. 离线边界与错误兼容约定

为了与自动化流水线中调用 Apple 原生工具的脚本保持兼容，5 个离线分析器在遇到实时进程参数时遵循明确的退出码契约：

- 当传入纯数字 PID 或进程名（而非 `.memgraph` 文件路径）时，输出与原版一致的进程查找失败诊断并返回原版退出码（`xmalloc_history` / `xheap` / `xleaks` / `xvmmap` 为 `255`，`xfootprint` 为 `66`）。
- 当向 `xleaks` 传入实时采集或修改类参数（如 `--outputGraph=<path>`、`--atExit`、`--allProcesses`、`--symbolicate`、`--postprocessGraph`）时，明确返回退出码 `2` 并提示使用 `xmsl-collector` 执行采集。
