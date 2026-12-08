**简体中文** | [English](../../en/tools/xmsl-collector.md)

# `xmsl-collector` 采集指南

`xmsl-collector` 是 `ios-xtools` 的内存快照采集器，支持在 **Windows、Linux、macOS** 上通过 USB 直连 iOS 真机抓取标准 `.memgraph`，同时也支持在 macOS 上采集本地受控进程。

---

## 1. iOS 真机 DVT 采集模式（跨平台）

### 1.1 前置条件

1. **宿主机通信服务**：
   - **macOS**：系统自带 `usbmuxd`，即插即用。
   - **Linux**：安装并启动 `usbmuxd`（连接设备后完成信任配对，可通过 `idevice_id -l` 验证）。
   - **Windows**：安装 Apple Devices / iTunes（确保 `Apple Mobile Device Service` 运行并已在设备上点击“信任此电脑”）。
2. **设备与目标应用条件**：
   - iOS 设备已开启**开发者模式（Developer Mode）**并完成开发者镜像挂载。
   - 目标应用为带有调试权限（Development / Ad-Hoc 带 `get-task-allow`）的安装包，与 Xcode Instruments 附加要求一致。

### 1.2 命令行用法

```bash
# 模式 A：按 Bundle ID 重新拉起目标应用（自动注入 MallocStackLogging 环境变量）并采集 .memgraph
xmsl-collector \
  --dvt \
  --udid <DEVICE_UDID> \
  --bundle com.example.app \
  --out app.memgraph

# 模式 B：直接附加到设备上已运行的进程 PID 并导出 .memgraph
xmsl-collector \
  --dvt \
  --udid <DEVICE_UDID> \
  --pid <PID> \
  --out app.memgraph
```

### 1.3 DVT / DTX 工作原理

`xmsl-collector` 使用纯 Rust 实现完整协议栈：
1. 连接本地 `usbmuxd`（Unix Domain Socket `/var/run/usbmuxd` 或 Windows TCP `127.0.0.1:27015`）建立设备隧道并完成 Lockdown TLS 会话握手。
2. 启动设备端 `com.apple.instruments.remoteserver`（或开发者服务端口）。
3. 若指定 `--bundle`，通过 `com.apple.instruments.server.services.processcontrol` 注入 `MallocStackLogging=lite`（或全量日志选项）启动进程并获取 `pid`。
4. 打开 `com.apple.instruments.server.services.remoteleaks` 通道调用 `requestGraph:options:`，接收设备端 `Symbolication.framework` 序列化生成的 `SerializedGraph` 字节流并原样落盘为标准 `.memgraph`。

---

## 2. macOS 本机进程采集模式

在 macOS 上可直接针对具备 `com.apple.security.get-task-allow` 签名权限的本地进程导出快照或唯一化栈表：

```bash
# 导出完整 .memgraph 快照
xmsl-collector --pid <PID> --out local.memgraph --graph

# 仅导出进程内存中的原始 MslUniquingTable
xmsl-collector --pid <PID> --out local.msl
```

---

## 3. 参数校验与退出码

| 退出码 | 触发场景 |
|---|---|
| `0` | `.memgraph` 或 `.msl` 文件采集并校验落盘成功 |
| `1` | 设备连接失败、应用未授权附加、进程不存在或 I/O 写入错误 |
| `2` | 命令行参数缺失或非法（如缺少 `--out`、`--dvt` 未提供 `--udid`、PID 非正整数或包含未知标志） |
