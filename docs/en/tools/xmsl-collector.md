[简体中文](../../zh-CN/tools/xmsl-collector.md) | **English**

# `xmsl-collector` Guide

`xmsl-collector` is the live acquisition component of `ios-xtools`, capturing Xcode-compatible `.memgraph` snapshots directly from physical iOS devices over USB on **Windows, Linux, and macOS**, as well as from local debuggable processes on macOS.

---

## 1. Physical iOS Device DVT Capture (Cross-Platform)

### 1.1 Prerequisites

1. **Host USB Multiplexer**:
   - **macOS**: Built-in `usbmuxd` works out of the box.
   - **Linux**: `usbmuxd` daemon running and device paired/trusted.
   - **Windows**: Apple Devices / iTunes installed (`Apple Mobile Device Service` running and host trusted on the device).
2. **Device & Target App**:
   - **Developer Mode** enabled on the iOS device with developer disk services active.
   - Target app signed with development entitlements (`get-task-allow`), matching standard Xcode Instruments requirements.

### 1.2 CLI Usage

```bash
# Option A: Launch an app by Bundle ID (injecting MallocStackLogging automatically) and save .memgraph
xmsl-collector \
  --dvt \
  --udid <DEVICE_UDID> \
  --bundle com.example.app \
  --out app.memgraph

# Option B: Attach to an already-running PID on the iOS device and save .memgraph
xmsl-collector \
  --dvt \
  --udid <DEVICE_UDID> \
  --pid <PID> \
  --out app.memgraph
```

### 1.3 DVT / DTX Protocol Flow

`xmsl-collector` implements the acquisition stack natively in Rust:
1. Connects to `usbmuxd` (`/var/run/usbmuxd` on Unix or `127.0.0.1:27015` on Windows) and establishes a paired Lockdown TLS session.
2. Connects to the device's `com.apple.instruments.remoteserver` DVT service.
3. When `--bundle` is specified, launches the process via `com.apple.instruments.server.services.processcontrol` with `MallocStackLogging` enabled to obtain its `pid`.
4. Opens the `com.apple.instruments.server.services.remoteleaks` channel, invokes `requestGraph:options:`, extracts the binary `SerializedGraph` payload, and writes a standard `.memgraph` file.

---

## 2. Local macOS Process Capture

On macOS hosts, `xmsl-collector` can also capture local processes carrying the `com.apple.security.get-task-allow` entitlement:

```bash
# Capture a complete .memgraph snapshot
xmsl-collector --pid <PID> --out local.memgraph --graph

# Capture raw serialized MslUniquingTable bytes
xmsl-collector --pid <PID> --out local.msl
```

---

## 3. CLI Validation & Exit Codes

| Exit Code | Condition |
|---|---|
| `0` | `.memgraph` or `.msl` captured and written successfully |
| `1` | Device transport error, missing target debug entitlement, non-existent PID, or file I/O failure |
| `2` | Invalid CLI arguments (missing `--out`, `--dvt` without `--udid`, non-positive PID, or unknown option) |
