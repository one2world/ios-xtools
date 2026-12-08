[简体中文](README.md) | **English**

# xmsl-collector

The sole live-target acquisition component in `ios-xtools`, providing cross-platform (Windows / Linux / macOS) native iOS device `.memgraph` capture over DVT/DTX as well as local macOS `MallocStackLogging` capture.

## Usage

### 1. Physical iOS Device Capture (Cross-Platform via Pure-Rust `usbmuxd` + Lockdown + DTX)

```bash
# Launch an app by Bundle ID over DVT (automatically injecting MallocStackLogging=1) and export .memgraph
xmsl-collector --dvt --udid <DEVICE_UDID> --bundle <BUNDLE_ID> --out <file.memgraph>

# Capture .memgraph from an already-running PID on the device
xmsl-collector --dvt --udid <DEVICE_UDID> --pid <PID> --out <file.memgraph>
```

Invokes `requestGraph:options:` over the `com.apple.instruments.server.services.remoteleaks` DTX channel to stream the device-generated `SerializedGraph` (a standard `.memgraph`), ready for offline analysis with `xleaks`, `xheap`, `xvmmap`, `xfootprint`, and `xmalloc_history` on any host OS (see [`docs/en/tools/xmsl-collector.md`](../../docs/en/tools/xmsl-collector.md)).

### 2. Local macOS Process Capture

```bash
# Export a complete .memgraph (delegates to local /usr/bin/leaks --outputGraph)
xmsl-collector --pid <PID> --out <file.memgraph> --graph

# Export raw serialized MslUniquingTable data
xmsl-collector --pid <PID> --out <file.msl>
```

> Local process inspection requires the target binary to carry the `com.apple.security.get-task-allow` entitlement or equivalent debug authorization.

## Verification

```bash
cargo test -p xmsl-collector
bash crates/xmsl-collector/verify.sh
# macOS end-to-end local capture test (operates strictly on a disposable /tmp target and cleans up):
bash crates/xmsl-collector/integration.sh
# Physical iOS DVT integration test (requires explicit environment variables):
XMSL_UDID=<DEVICE_UDID> XMSL_BUNDLE=com.example.app bash crates/xmsl-collector/integration_dvt.sh
```
