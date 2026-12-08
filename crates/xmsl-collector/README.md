**简体中文** | [English](README.en.md)

# xmsl-collector

`ios-xtools` 中唯一负责与实时目标进程或真机设备通信的采集组件，提供跨平台（Windows / Linux / macOS）原生 iOS 真机 DVT/DTX `.memgraph` 采集，以及 macOS 本机 `MallocStackLogging` 采集。

## 用法

### 1. iOS 真机采集（跨平台，基于原生 Rust `usbmuxd` + Lockdown + DTX）

```bash
# 通过 DVT 启动指定 Bundle ID 应用（自动注入 MallocStackLogging=1）并导出 .memgraph
xmsl-collector --dvt --udid <DEVICE_UDID> --bundle <BUNDLE_ID> --out <file.memgraph>

# 采集设备上已运行进程的 .memgraph
xmsl-collector --dvt --udid <DEVICE_UDID> --pid <PID> --out <file.memgraph>
```

通过 `com.apple.instruments.server.services.remoteleaks` 通道调用 `requestGraph:options:`，直接提取设备端生成的二进制 `SerializedGraph`（标准 `.memgraph`），随后可交由 `xleaks`、`xheap`、`xvmmap`、`xfootprint`、`xmalloc_history` 在任意平台上离线分析（详见 [`docs/zh-CN/tools/xmsl-collector.md`](../../docs/zh-CN/tools/xmsl-collector.md)）。

### 2. macOS 本机进程采集

```bash
# 导出完整 .memgraph（调用本机 /usr/bin/leaks --outputGraph）
xmsl-collector --pid <PID> --out <file.memgraph> --graph

# 导出原始 MslUniquingTable 序列化数据
xmsl-collector --pid <PID> --out <file.msl>
```

> 本机采集要求目标进程具备 `com.apple.security.get-task-allow` 签名权限或同等调试授权。

## 验证

```bash
cargo test -p xmsl-collector
bash crates/xmsl-collector/verify.sh
# macOS 端到端受控目标采集测试（仅签名并操作 /tmp 下的临时测试进程，自动清理）：
bash crates/xmsl-collector/integration.sh
# iOS 真机 DVT 采集集成测试（需显式设置环境变量）：
XMSL_UDID=<DEVICE_UDID> XMSL_BUNDLE=com.example.app bash crates/xmsl-collector/integration_dvt.sh
```
