//! xmsl-collector — MallocStackLogging uniquing-table collector.
//!
//! Protocol surface: `msl_uniquing_table_copy_from_task` and
//! `msl_uniquing_table_serialize` from MallocStackLogging.framework.

#[cfg(target_os = "macos")]
use std::ffi::c_void;
#[cfg(target_os = "macos")]
use std::fs::File;
#[cfg(target_os = "macos")]
use std::io::Write;
#[cfg(target_os = "macos")]
use std::process::Command;

#[cfg(target_os = "macos")]
#[link(name = "System")]
extern "C" {
    fn mach_task_self() -> u32;
    fn task_for_pid(target: u32, pid: i32, task: *mut u32) -> i32;
    fn mach_vm_deallocate(target: u32, address: u64, size: u64) -> i32;
}

#[cfg(target_os = "macos")]
extern "C" {
    fn msl_uniquing_table_copy_from_task(task: u32) -> *mut c_void;
    fn msl_uniquing_table_serialize(table: *mut c_void, size: *mut u64) -> *mut u8;
    fn msl_uniquing_table_release(table: *mut c_void);
}

#[cfg(target_os = "macos")]
pub fn collect(pid: i32, output: &str) -> Result<u64, String> {
    unsafe {
        let mut task = 0u32;
        let kr = task_for_pid(mach_task_self(), pid, &mut task);
        if kr != 0 {
            return Err(format!("task_for_pid failed: {kr}"));
        }
        let table = msl_uniquing_table_copy_from_task(task);
        if table.is_null() {
            return Err("msl_uniquing_table_copy_from_task returned null".into());
        }
        let mut size = 0u64;
        let data = msl_uniquing_table_serialize(table, &mut size);
        msl_uniquing_table_release(table);
        if data.is_null() || size == 0 {
            return Err("msl_uniquing_table_serialize returned no data".into());
        }
        let bytes = std::slice::from_raw_parts(data, size as usize);
        let mut file = File::create(output).map_err(|e| format!("{output}: {e}"))?;
        file.write_all(bytes).map_err(|e| format!("{output}: {e}"))?;
        mach_vm_deallocate(mach_task_self(), data as u64, size);
        Ok(size)
    }
}

#[cfg(not(target_os = "macos"))]
pub fn collect(_pid: i32, _output: &str) -> Result<u64, String> {
    Err("local task MallocStackLogging collection is only supported on macOS; use --dvt for remote iOS device capture".into())
}

/// Xcode-compatible full memory-graph capture.
///
/// Xcode's "Capture Memory Graph" launches the `leaks` engine with
/// `-outputGraph=<path> <pid>`.  This mode deliberately uses that same
/// engine; the default `collect` path remains the raw MSL table collector.
#[cfg(target_os = "macos")]
pub fn capture_graph(pid: i32, output: &str) -> Result<u64, String> {
    let status = Command::new("/usr/bin/leaks")
        .arg(format!("--outputGraph={output}"))
        .arg(pid.to_string())
        .status()
        .map_err(|e| format!("launch leaks: {e}"))?;
    if !status.success() {
        return Err(format!("leaks exited with {status}"));
    }
    let bytes = std::fs::read(output).map_err(|e| format!("{output}: {e}"))?;
    if bytes.len() < 8 || !(bytes.starts_with(b"bplist00") || bytes.starts_with(b"MEMGRAPH")) {
        return Err(format!("{output}: not a memgraph"));
    }
    Ok(bytes.len() as u64)
}

#[cfg(not(target_os = "macos"))]
pub fn capture_graph(_pid: i32, _output: &str) -> Result<u64, String> {
    Err("local /usr/bin/leaks graph capture is only supported on macOS; use --dvt for remote iOS device capture".into())
}

/// Capture a device memgraph through the native Instruments DVT/DTX protocol.
///
/// This uses the Rust `idevice` transport (usbmuxd + lockdown) and speaks the
/// DTX wire protocol directly; it does not invoke pymobiledevice3 or Apple's
/// private DTXConnectionServices framework.
pub fn capture_dvt(udid: &str, output: &str, pid: i32, bundle: Option<&str>) -> Result<u64, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio: {e}"))?;
    rt.block_on(capture_dvt_async(udid, output, pid, bundle))
}

async fn capture_dvt_async(udid: &str, output: &str, mut pid: i32, bundle: Option<&str>) -> Result<u64, String> {
    use idevice::IdeviceService;
    use idevice::provider::UsbmuxdProvider;
    use idevice::services::dvt::message::AuxValue;
    use idevice::services::dvt::remote_server::RemoteServerClient;
    use idevice::usbmuxd::{UsbmuxdAddr, UsbmuxdConnection};

    let mut mux = UsbmuxdConnection::default()
        .await
        .map_err(|e| format!("usbmuxd: {e}"))?;
    let devices = mux.get_devices().await.map_err(|e| format!("usbmuxd devices: {e}"))?;
    let device = devices
        .into_iter()
        .find(|d| d.udid == udid)
        .ok_or_else(|| format!("device not found: {udid}"))?;
    let provider = UsbmuxdProvider {
        addr: UsbmuxdAddr::default(),
        tag: 0,
        udid: device.udid,
        device_id: device.device_id,
        label: "xmsl-collector".into(),
    };
    let mut client = RemoteServerClient::<Box<dyn idevice::ReadWrite>>::connect(&provider)
        .await
        .map_err(|e| format!("DVT connect: {e}"))?;

    if pid <= 0 {
        let bundle = bundle.ok_or_else(|| "--pid or --bundle is required".to_string())?;
        use idevice::services::dvt::process_control::ProcessControlClient;
        let mut pc = ProcessControlClient::new(&mut client)
            .await
            .map_err(|e| format!("process control channel: {e}"))?;
        let mut env = plist::Dictionary::new();
        env.insert("MallocStackLogging".into(), "1".into());
        env.insert("MallocStackLoggingNoCompact".into(), "1".into());
        let launched = pc
            .launch_app(bundle, Some(env), None, false, true)
            .await
            .map_err(|e| format!("launch {bundle}: {e}"))?;
        pid = i32::try_from(launched).map_err(|_| format!("pid out of range: {launched}"))?;
    }

    let mut caps = plist::Dictionary::new();
    caps.insert("com.apple.private.DTXBlockCompression".into(), 0.into());
    caps.insert("com.apple.private.DTXConnection".into(), 1.into());
    client
        .call_method(
            0,
            Some("_notifyOfPublishedCapabilities:"),
            Some(vec![AuxValue::archived_value(plist::Value::Dictionary(caps))]),
            false,
        )
        .await
        .map_err(|e| format!("DTX capabilities: {e}"))?;
    // The peer publishes its own capabilities notification; consume it before
    // opening a service channel, as Xcode's DTX handshake does.
    let _peer_caps = client
        .read_message(0)
        .await
        .map_err(|e| format!("DTX peer capabilities: {e}"))?;

    let mut channel = client
        .make_channel("com.apple.instruments.server.services.remoteleaks")
        .await
        .map_err(|e| format!("remoteleaks channel: {e}"))?;
    channel
        .call_method(
            Some("requestGraph:options:"),
            Some(vec![
                AuxValue::I64(pid as i64),
                AuxValue::archived_value(plist::Value::Dictionary(plist::Dictionary::new())),
            ]),
            true,
        )
        .await
        .map_err(|e| format!("requestGraph: {e}"))?;
    let reply = channel
        .read_message()
        .await
        .map_err(|e| format!("requestGraph reply: {e}"))?;
    let raw = reply.raw_data.ok_or_else(|| "requestGraph reply has no data".to_string())?;
    if !raw.starts_with(b"bplist00") {
        return Err("requestGraph reply is not a binary plist".into());
    }
    let root: plist::Value = plist::from_bytes(&raw).map_err(|e| format!("reply plist: {e}"))?;
    let graph = find_serialized_graph(&root).ok_or_else(|| "no SerializedGraph in reply".to_string())?;
    if !graph.starts_with(b"bplist00") {
        return Err("SerializedGraph is not a binary plist".into());
    }
    std::fs::write(output, &graph).map_err(|e| format!("{output}: {e}"))?;
    Ok(graph.len() as u64)
}

fn find_serialized_graph(value: &plist::Value) -> Option<Vec<u8>> {
    match value {
        plist::Value::Data(data) if data.starts_with(b"bplist00") && data.len() > 64 => {
            Some(data.clone())
        }
        plist::Value::Array(items) => items.iter().find_map(find_serialized_graph),
        plist::Value::Dictionary(dict) => dict.values().find_map(find_serialized_graph),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_nested_serialized_bplist_graph() {
        let mut payload = b"bplist00".to_vec();
        payload.resize(80, 0xaa);
        let mut dict = plist::Dictionary::new();
        dict.insert("SerializedGraph".into(), plist::Value::Data(payload.clone()));
        let outer = plist::Value::Array(vec![plist::Value::Integer(1.into()), plist::Value::Dictionary(dict)]);
        assert_eq!(find_serialized_graph(&outer), Some(payload));
    }
}
