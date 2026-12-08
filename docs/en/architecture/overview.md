[简体中文](../../zh-CN/architecture/overview.md) | **English**

# Architecture Overview & Platform Boundaries

`ios-xtools` decouples **live target acquisition** from **offline memory-graph analysis and symbolication**, removing any requirement on macOS hosts or Apple private frameworks during analysis.

---

## 1. Layered Workspace Architecture

```mermaid
flowchart TD
    subgraph Target["Target Device / Process"]
        IOS["Physical iOS Device (Developer Mode / DVT)"]
        MAC["Local Debuggable macOS Process"]
    end

    subgraph Acquisition["Acquisition Layer (crates/xmsl-collector)"]
        COLL["xmsl-collector\n(usbmuxd + Lockdown + DTX remoteleaks / macOS task)"]
    end

    subgraph Artifacts["Offline Artifacts & Symbol Sources"]
        MG[".memgraph Snapshot"]
        SYM["XSYM 1 Symbol Server / .dSYM / DeviceSupport / dyld_shared_cache"]
    end

    subgraph Engine["Pure-Rust Cross-Platform Symbol & Analysis Layer (macOS / Linux / Windows)"]
        XSYM["xsym (Multi-format parser, per-segment ASLR rebaser, HTTP/HTTPS caching client)"]
        XSYMBOLS["xsymbols (Symbol store builder & coverage auditor CLI)"]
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

### Layer Responsibilities

1. **Acquisition Layer (`xmsl-collector`)**:
   - The only binary that communicates with live processes or devices.
   - **iOS Device Mode (`--dvt --udid`)**: Implements pure-Rust `usbmuxd` socket transport, Lockdown pairing sessions, and the DTX `com.apple.instruments.server.services.remoteleaks` channel to launch or attach to iOS processes and export standard `.memgraph` files on Windows, Linux, and macOS.
   - **Local macOS Mode (`--pid`)**: Encapsulates local Mach task `MslUniquingTable` and `.memgraph` capture behind `#[cfg(target_os = "macos")]`.
2. **Symbol Service Layer (`xsym` crate + `xsymbols` CLI)**:
   - Parses `.dSYM` bundles (DWARF v2–v5 + `.bcsymbolmap`), Mach-O / Fat binaries, `iOS DeviceSupport`, `dyld_shared_cache`, Breakpad `.sym`, TSV overrides, and `XSYM 1` sharded stores without external system binaries.
   - Includes a pure-Rust (`ureq` + `rustls`) HTTP/HTTPS client that fetches and caches symbols on demand by `LC_UUID`.
3. **Offline Analysis Layer (`xmalloc_history`, `xheap`, `xleaks`, `xvmmap`, `xfootprint`)**:
   - Operates strictly on offline `.memgraph` files and external symbol sources with zero live-process attachment or Apple framework linkage.

---

## 2. Zero-Apple-FFI Guarantee

- `xsym`, `xsymbols`, `xmalloc_history`, `xheap`, `xleaks`, and `xvmmap` contain **zero** `extern "C"` blocks, `#[link]` attributes, Objective-C runtime calls, `CoreFoundation`, `Symbolication.framework`, or `CoreSymbolication.framework` imports, and zero `target_os = "macos"` branches—executing identical deterministic Rust code across all platforms.
- `xfootprint`'s graph parser, accounting engine, and table/JSON renderers are 100% cross-platform; only optional live host kernel counters requested via `--sysFootprint` call `libSystem` `sysctl` under `#[cfg(target_os = "macos")]`, with clean portable fallbacks elsewhere.
- `scripts/verify-no-macos.sh` audits all six release binaries in CI (`otool -L` / `nm -u` on macOS, `ldd` on Linux) to enforce zero `PrivateFrameworks`, `Symbolication`, `CoreFoundation`, or Objective-C linkage.

---

## 3. Platform Capability Matrix

| Capability | macOS | Linux | Windows |
|---|---|---|---|
| `xmalloc_history` offline analysis | Supported | Supported | Supported |
| `xheap` offline analysis | Supported | Supported | Supported |
| `xleaks` offline analysis | Supported | Supported | Supported |
| `xvmmap` offline analysis | Supported | Supported | Supported |
| `xfootprint` offline analysis (incl. `-j` JSON) | Supported (incl. `--sysFootprint`) | Supported | Supported |
| `xsymbols` symbol store indexing & coverage audit | Supported | Supported | Supported |
| HTTP/HTTPS symbol server & disk cache | Supported | Supported | Supported |
| `xmsl-collector --dvt` iOS device `.memgraph` capture | Supported | Supported (requires `usbmuxd`) | Supported (requires Apple Mobile Device / `usbmuxd`) |
| `xmsl-collector --pid` local macOS process capture | Supported | N/A (macOS targets only) | N/A (macOS targets only) |

---

## 4. Offline Scope & CLI Compatibility Contract

To remain drop-in compatible with automation pipelines built around Apple's CLI tools, the five offline analyzers follow deterministic exit-code contracts when invoked with live-process flags:

- Passing a bare numeric PID or process name (rather than a `.memgraph` path) emits the native process-lookup failure diagnostic and exit code (`255` for `xmalloc_history`, `xheap`, `xleaks`, and `xvmmap`; `66` for `xfootprint`).
- Passing live-capture or graph-mutation flags to `xleaks` (`--outputGraph=<path>`, `--atExit`, `--allProcesses`, `--symbolicate`, `--postprocessGraph`) exits with status `2` and an explicit `[unsupported]` message directing the user to `xmsl-collector`.
