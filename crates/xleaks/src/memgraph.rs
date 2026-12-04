//! memgraph container access (P0→P1).
#![allow(dead_code)]
//!
//! Fully mapped unwrapping chain (verified against the sample):
//!
//!   memgraph file                 Apple binary plist (`bplist00`)
//!     └ details.processGraphInfo.stackLogReader
//!         blob                    16-byte header (u32 16, u32 len LE, u16 1, u16 0x100)
//!           └ gzip stream
//!               └ NSKeyedArchiver plist (VMUGraphStackLogReader)
//!                   ├ nodeToStackIdTable          u32 per graph node (0xffffffff = no stack)
//!                   ├ backtraceUniquingTableContents  raw uniquing table (8 MiB)
//!                   ├ backtraceUniquingTableSize  = 8388608, flags = 4
//!                   ├ vmRegionTracker             nested bplist
//!                   └ functionNameRanges          nested bplist
//!
//! This module is the cross-platform replacement for
//! `+[VMUProcessObjectGraph directedGraphWithData:]` +
//! `-[VMUGraphStackLogReader ...]` data access.

use crate::msl::{
    MslEvent, EVENT_FREE, EVENT_MALLOC, EVENT_VM_ALLOC, EVENT_VM_DEALLOC,
};
use crate::nodes::{self, Node};
use crate::regions::{self, VmRegion};
use crate::signature::Signature;
use anyhow::{anyhow, Context, Result};
use flate2::read::GzDecoder;
use plist::Value;
use std::io::{Cursor, Read};
use std::collections::HashMap;
use std::path::Path;

pub struct HighWaterMark {
    pub high_bytes: u64,
    pub high_index: u64,
    pub current_bytes: u64,
    pub cumulative_bytes: u64,
    pub operations: u64,
    pub allocations: u64,
    pub deallocations: u64,
    pub sizes_at_high: std::collections::HashMap<u64, u64>,
}

pub struct MemGraph {
    plist: Value,
    /// Appended `DISKLOGS` record stream (after the plist payload).
    disk_logs: Vec<u8>,
    loaded_symbols: Option<xsym::LoadedSymbols>,
}

/// One `VMUClassInfoMap` class record: the content-label parts for the nodes
/// whose metadata bits point at it.
pub struct ClassInfo {
    pub record_id: u64,
    pub class_name: String,
    pub display_name: Option<String>,
    pub binary_path: String,
    pub type_code: u32,
}

impl ClassInfo {
    /// `-[VMUClassInfo typeName]`: the type code → the census label.
    pub fn type_name(&self) -> &'static str {
        match self.type_code {
            0 => "",
            1 => "ObjC",
            2 => "C++",
            4 => "CFType",
            8 | 0x40 => "Swift",
            0x10 => "C",
            0x80 => "OSObj",
            0x8000_0000 => "ObjC",
            _ => "<unknown>",
        }
    }

    /// `-[VMUClassInfo displayName]`: the display override, else the class
    /// name.
    pub fn display(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.class_name)
    }

    /// `-[VMUClassInfo binaryName]`: `lastPathComponent` of the binary path.
    pub fn binary_name(&self) -> &str {
        self.binary_path.rsplit('/').next().unwrap_or("")
    }
}

/// The unwrapped MSL stack-log reader: the four archived buffers.
pub struct StackLogReader {
    /// u32 per node: uniquing-table stack ID (0xffffffff = none).
    pub node_to_stack_id: Vec<u32>,
    /// Raw backtrace-uniquing table bytes (radix structure; P1 walk target).
    pub uniquing_table: Vec<u8>,
    pub uniquing_table_flags: u64,
    pub vm_region_tracker: Vec<u8>,
    pub function_name_ranges: Vec<u8>,
    /// Full-stack graphs can declare more MSL records than the live node
    /// payload table covers.  Non-zero means allEvents/bySize/byCount would
    /// silently omit historical FREE/DEALLOC records unless the caller
    /// explicitly allows a partial stream.
    pub missing_records: u64,
    /// `mslRecordsCount` present (lite-history graph with a record count).
    pub has_msl_records_count: bool,
}

impl MemGraph {
    pub fn open(path: &Path) -> Result<MemGraph> {
        let data = std::fs::read(path)
            .with_context(|| format!("unable to read input graph: {}", path.display()))?;
        MemGraph::from_bytes(&data)
    }

    pub fn from_bytes(data: &[u8]) -> Result<MemGraph> {
        // macOS 26 writes a `MEMGRAPH` container: 48-byte header followed by
        // the same binary-plist payload.  Header +0x10 = payload offset,
        // +0x18 = payload length.
        let plist_bytes: &[u8] = if data.len() >= 0x30 && &data[..8] == b"MEMGRAPH" {
            let offset = u64::from_le_bytes(data[0x10..0x18].try_into().unwrap()) as usize;
            let length = u64::from_le_bytes(data[0x18..0x20].try_into().unwrap()) as usize;
            data.get(offset..offset.saturating_add(length)).ok_or_else(|| {
                anyhow!("\u{1}The data couldn’t be read because it isn’t in the correct format.")
            })?
        } else {
            if !data.is_empty() && !data.starts_with(b"bplist00") {
                return Err(anyhow!(
                    "\u{1}File does not contain a memory graph in the correct format"
                ));
            }
            data
        };
        let plist = Value::from_reader(Cursor::new(plist_bytes)).map_err(|_| {
            anyhow!("\u{1}The data couldn’t be read because it isn’t in the correct format.")
        })?;
        let graph_dict = plist
            .as_dictionary()
            .ok_or_else(|| anyhow!("memgraph root is not a dictionary"))?;
        // The reference reads the version from graphCompatibilityVersion and
        // ignores graphEncodingVersion (0 and 3 are accepted).  A missing,
        // non-numeric, or non-positive compatibility version is a format
        // error; a value above 2 is "too new".
        let compat = graph_dict.get("graphCompatibilityVersion").and_then(|v| {
            v.as_signed_integer()
                .or_else(|| v.as_unsigned_integer().map(|n| n as i64))
                .or_else(|| v.as_real().map(|f| f as i64))
                .or_else(|| v.as_boolean().map(|b| b as i64))
                .or_else(|| {
                    v.as_string().and_then(|s| {
                        s.trim()
                            .parse::<i64>()
                            .ok()
                            .or_else(|| s.trim().parse::<f64>().ok().map(|f| f as i64))
                    })
                })
        });
        let compat = match compat {
            Some(v) if v != 0 => v,
            _ => return Err(anyhow!(
                "\u{1}File does not contain memory graph version information (not in correct format)"
            )),
        };
        if compat > 2 {
            return Err(anyhow!(
                "\u{1}The graph version ({compat}) is too new.  The latest graph version this tool supports is 2."
            ));
        }
        let has_object_graph = graph_dict
            .get("details")
            .and_then(|v| v.as_dictionary())
            .and_then(|d| d.get("objectGraphInfo"))
            .and_then(|v| v.as_dictionary())
            .filter(|d| d.get("objectDetails").and_then(|v| v.as_data()).is_some())
            .is_some();
        if !has_object_graph {
            eprintln!(
                "-[VMUProcessObjectGraph initWithArchived:version:options:diskLogs:error:] error: malformed serialized data"
            );
            return Err(anyhow!("\u{1}(null)"));
        }
        let has_class_infos = graph_dict
            .get("details")
            .and_then(|v| v.as_dictionary())
            .and_then(|d| d.get("objectGraphInfo"))
            .and_then(|v| v.as_dictionary())
            .and_then(|d| d.get("archivedClassInfos"))
            .and_then(|v| v.as_data())
            .is_some();
        if !has_class_infos {
            return Err(anyhow!("\u{1}Unable to unarchive `archivedClassInfos`."));
        }
        let disk_logs = if data.len() >= 0x30 && &data[..8] == b"MEMGRAPH" {
            let offset = u64::from_le_bytes(data[0x10..0x18].try_into().unwrap()) as usize;
            let length = u64::from_le_bytes(data[0x18..0x20].try_into().unwrap()) as usize;
            let start = offset.saturating_add(length);
            data.get(start..)
                .filter(|tail| tail.starts_with(b"DISKLOGS"))
                .map(|tail| tail.to_vec())
                .unwrap_or_default()
        } else if let Some(pos) = data
            .windows(8)
            .rposition(|w| w == b"DISKLOGS")
        {
            data.get(pos..).map(|tail| tail.to_vec()).unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(MemGraph {
            plist,
            disk_logs,
            loaded_symbols: None,
        })
    }

    /// Configure and load external symbol sources (`--symbols` / `--dsym` / `XTOOLS_SYMBOLS`).
    pub fn set_symbol_sources(&mut self, cli_sources: &[String]) -> Result<()> {
        let sources = xsym::collect_symbol_sources(cli_sources);
        if sources.is_empty() {
            self.loaded_symbols = None;
            return Ok(());
        }
        let mut needed: Vec<([u8; 16], String)> = Vec::new();
        if let Ok(sig) = self.raw_signature() {
            for owner in &sig.owners {
                needed.push((owner.uuid, owner.path.clone()));
            }
        }
        if let Ok(text) = self.binary_images_text() {
            let images = crate::images::ImageTable::parse(&text);
            for img in images.iter() {
                if let Some(uuid) = img.uuid {
                    if !needed.iter().any(|(u, _)| *u == uuid) {
                        needed.push((uuid, img.path.clone()));
                    }
                }
            }
        }
        let loaded = xsym::load_symbols_for_owners(&sources, &needed)?;
        self.loaded_symbols = Some(loaded);
        Ok(())
    }

    /// Appended `DISKLOGS` record stream from the memgraph container.
    pub fn disk_logs(&self) -> &[u8] {
        &self.disk_logs
    }

    /// Number of 32-byte disk-log records after the 38-byte DISKLOGS header.
    pub fn disk_record_count(&self) -> usize {
        self.disk_logs.len().saturating_sub(38) / 32
    }

    /// True when the graph records an `mslRecordsCount` (lite history).
    pub fn has_msl_records_count(&self) -> bool {
        self.stack_log_reader()
            .map(|r| r.has_msl_records_count)
            .unwrap_or(false)
    }

    /// `findHighWaterMark` from the reconstructed source.
    pub fn high_water_mark(&self) -> Result<HighWaterMark> {
        let events = self.disk_events()?;
        let page = self
            .process_graph_info()
            .ok()
            .and_then(|p| p.get("vmPageSize"))
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(16384);
        let mut current = 0u64;
        let mut cumulative = 0u64;
        let mut high = 0u64;
        let mut high_index = 0u64;
        let mut sizes: HashMap<u64, u64> = HashMap::new();
        let mut sizes_at_high: HashMap<u64, u64> = HashMap::new();
        let mut operations = 0u64;
        let mut allocations = 0u64;
        let mut deallocations = 0u64;
        for (i, event) in events.iter().enumerate() {
            let index = i as u64 + 1;
            if event.kind & EVENT_VM_ALLOC != 0 {
                if event.kind & crate::msl::EVENT_COMPOUND == 0 {
                    let flavor = event.kind >> 24;
                    let process = flavor == 0
                        || flavor - 1 > 0x3f
                        || ((1u64 << ((flavor - 1) & 0x3f)) & crate::msl::SKIPPED_FREE_FLAVORS) == 0;
                    if process {
                        let aligned = (event.size + page - 1) & !(page - 1);
                        operations += 1;
                        allocations += 1;
                        if let Some(prev) = sizes.insert(event.address, aligned) {
                            current = current.saturating_sub(prev);
                            cumulative = cumulative.saturating_sub(prev);
                        }
                        current = current.saturating_add(aligned);
                        cumulative = cumulative.saturating_add(aligned);
                        if high < current {
                            high = current;
                            high_index = index;
                            sizes_at_high = sizes.clone();
                        }
                        continue;
                    }
                }
                operations += 1;
                allocations += 1;
                continue;
            }
            if event.kind & EVENT_MALLOC != 0 {
                operations += 1;
                allocations += 1;
                if let Some(prev) = sizes.insert(event.address, event.size) {
                    current = current.saturating_sub(prev);
                    cumulative = cumulative.saturating_sub(prev);
                }
                current = current.saturating_add(event.size);
                cumulative = cumulative.saturating_add(event.size);
                if high < current {
                    high = current;
                    high_index = index;
                    sizes_at_high = sizes.clone();
                }
            } else if event.kind & (EVENT_FREE | EVENT_VM_DEALLOC) != 0 {
                operations += 1;
                deallocations += 1;
                if let Some(prev) = sizes.remove(&event.address) {
                    current = current.saturating_sub(prev);
                }
            }
        }
        if sizes_at_high.is_empty() {
            sizes_at_high = sizes;
        }
        Ok(HighWaterMark {
            high_bytes: high,
            high_index,
            current_bytes: current,
            cumulative_bytes: cumulative,
            operations,
            allocations,
            deallocations,
            sizes_at_high,
        })
    }

    /// Decode the appended `DISKLOGS` record stream.
    ///
    /// Each 32-byte record is `(size, encoded address, payload, type)`:
    /// `address = (encoded & 0xf0ffffffffffffff) ^ 0x5555`; `payload` stores
    /// the uniquing-table index in bits 42.. and timestamp bits below.
    pub fn disk_events(&self) -> Result<Vec<MslEvent>> {
        if self.disk_logs.len() < 38 {
            return Ok(Vec::new());
        }
        let mut events = Vec::new();
        let mut offset = 38;
        while offset + 32 <= self.disk_logs.len() {
            let q0 = u64::from_le_bytes(self.disk_logs[offset..offset + 8].try_into().unwrap());
            let q1 = u64::from_le_bytes(self.disk_logs[offset + 8..offset + 16].try_into().unwrap());
            let q2 = u64::from_le_bytes(self.disk_logs[offset + 16..offset + 24].try_into().unwrap());
            let q3 = u64::from_le_bytes(self.disk_logs[offset + 24..offset + 32].try_into().unwrap());
            let kind = q3 as u32;
            let address = (q1 & 0xf0ff_ffff_ffff_ffff) ^ 0x5555;
            let size = q0;
            let stack_id = (q2 >> 42) as u32;
            events.push(MslEvent {
                kind,
                address,
                size,
                stack_id,
            });
            offset += 32;
        }
        Ok(events)
    }

    fn process_graph_info(&self) -> Result<&plist::Dictionary> {
        self.plist
            .as_dictionary()
            .and_then(|d| d.get("details"))
            .and_then(|d| d.as_dictionary())
            .and_then(|d| d.get("processGraphInfo"))
            .and_then(|d| d.as_dictionary())
            .ok_or_else(|| anyhow!("memgraph missing details.processGraphInfo"))
    }

    fn object_graph_info(&self) -> Result<&plist::Dictionary> {
        self.plist
            .as_dictionary()
            .and_then(|d| d.get("details"))
            .and_then(|d| d.as_dictionary())
            .and_then(|d| d.get("objectGraphInfo"))
            .and_then(|d| d.as_dictionary())
            .ok_or_else(|| anyhow!("memgraph missing details.objectGraphInfo"))
    }

    /// Node namespace size (`nodeNamespaceSize`, falling back to `nodes`).
    pub fn has_process_graph_info(&self) -> bool {
        self.process_graph_info()
            .map(|p| p.get("stackLogReader").and_then(|v| v.as_data()).is_some())
            .unwrap_or(false)
    }

    pub fn node_count(&self) -> usize {
        self.plist
            .as_dictionary()
            .and_then(|d| d.get("nodeNamespaceSize"))
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0) as usize
    }

    /// Strip the 16-byte length-prefixed header from an embedded data blob.
    fn unwrap_blob(raw: &[u8]) -> Result<&[u8]> {
        if raw.len() < 16 {
            return Err(anyhow!("blob too short for 16-byte header"));
        }
        let len = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
        let end = 16 + len;
        if raw.len() < end {
            return Err(anyhow!(
                "blob truncated: header says {len}, have {}",
                raw.len() - 16
            ));
        }
        Ok(&raw[16..end])
    }

    /// Some reader buffers are themselves a 16-byte header + gzip stream
    /// (macOS 26 lite graphs); older graphs store raw bytes.
    fn unwrap_payload(raw: &[u8]) -> Result<Vec<u8>> {
        let payload = Self::unwrap_blob(raw)?;
        if payload.starts_with(&[0x1f, 0x8b]) {
            let mut out = Vec::new();
            GzDecoder::new(payload)
                .read_to_end(&mut out)
                .context("nested reader buffer is not gzip")?;
            Ok(out)
        } else {
            Ok(payload.to_vec())
        }
    }

    /// Unwrap the stackLogReader blob through gzip into the keyed archive and
    /// extract the archived buffers.
    pub fn stack_log_reader(&self) -> Result<StackLogReader> {
        let raw = self
            .process_graph_info()?
            .get("stackLogReader")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing stackLogReader blob"))?;
        let gz = Self::unwrap_blob(raw)?;
        let mut inner = Vec::new();
        GzDecoder::new(gz)
            .read_to_end(&mut inner)
            .context("stackLogReader is not a valid gzip stream")?;

        let ka = Value::from_reader(Cursor::new(&inner))
            .map_err(|e| anyhow!("stackLogReader inner plist: {e}"))?;
        let objects = ka
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("keyed archive missing $objects"))?;
        let root = objects
            .get(1)
            .and_then(|v| v.as_dictionary())
            .ok_or_else(|| anyhow!("keyed archive root missing"))?;

        let field = |name: &str| -> Option<Vec<u8>> {
            let uid = root.get(name)?.as_uid()?.get() as usize;
            objects
                .get(uid)?
                .as_dictionary()?
                .get("NS.data")?
                .as_data()
                .map(|d| d.to_vec())
        };
        let int = |name: &str| -> Option<u64> {
            Some(root.get(name)?.as_unsigned_integer()? as u64)
        };

        let node_to_stack_id: Vec<u32> = if let Some(node_raw) = field("nodeToStackIdTable") {
            let node_payload = Self::unwrap_payload(&node_raw)?;
            if node_payload.len() % 4 != 0 {
                return Err(anyhow!("nodeToStackIdTable not u32-aligned"));
            }
            node_payload
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        } else if let Some(payload_raw) = field("nodeToMSLPayloadTable") {
            // Full-stack reader: one u64 per node.  The high bits are the
            // uniquing-table index (index << 8), the low 42 bits are the MSL
            // payload/timestamp.  All-ones means "no stack".
            let payload = Self::unwrap_payload(&payload_raw)?;
            if payload.len() % 8 != 0 {
                return Err(anyhow!("nodeToMSLPayloadTable not u64-aligned"));
            }
            payload
                .chunks_exact(8)
                .map(|c| {
                    let value = u64::from_le_bytes([
                        c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7],
                    ]);
                    if value == u64::MAX {
                        u32::MAX
                    } else {
                        (value >> 42) as u32
                    }
                })
                .collect()
        } else {
            return Err(anyhow!(
                "archive has neither nodeToStackIdTable nor nodeToMSLPayloadTable"
            ));
        };

        let uniquing_table = if let Some(ut_raw) = field("originalUniquingTableContents") {
            let table = Self::unwrap_payload(&ut_raw)?;
            // "MslUniquingTable" header: node count at +0x18; the 16-byte node
            // array occupies the tail of the buffer.
            if table.len() >= 0x4000 && &table[..16] == b"MslUniquingTable" {
                let count = u64::from_le_bytes(table[0x18..0x20].try_into().unwrap()) as usize;
                let data_len = count
                    .checked_mul(16)
                    .ok_or_else(|| anyhow!("MslUniquingTable node count overflow"))?;
                if data_len > table.len() {
                    return Err(anyhow!("MslUniquingTable truncated"));
                }
                table[table.len() - data_len..].to_vec()
            } else {
                return Err(anyhow!("unrecognized MslUniquingTable header"));
            }
        } else if let Some(ut_raw) = field("backtraceUniquingTableContents") {
            Self::unwrap_payload(&ut_raw)?
        } else {
            return Err(anyhow!("archive missing uniquing table contents"));
        };

        let full_stack = field("nodeToMSLPayloadTable").is_some();
        let declared = int("mslRecordsCount").unwrap_or(0);
        let present = node_to_stack_id.iter().filter(|&&s| s != u32::MAX).count() as u64;
        let disk_records = self.disk_record_count() as u64;
        let missing_records = if full_stack && declared > present && disk_records < declared {
            declared - present
        } else {
            0
        };
        Ok(StackLogReader {
            node_to_stack_id,
            uniquing_table_flags: int("backtraceUniquingTableFlags").unwrap_or(0),
            vm_region_tracker: field("vmRegionTracker").unwrap_or_default(),
            function_name_ranges: field("functionNameRanges").unwrap_or_default(),
            missing_records,
            has_msl_records_count: root.get("mslRecordsCount").is_some(),
            uniquing_table,
        })
    }

    /// Binary-image table: the archived "Binary Images:" footer text
    /// (NSKeyedArchiver wrapping a single NSString).
    pub fn binary_images_text(&self) -> Result<String> {
        use flate2::read::GzDecoder;
        let raw = self
            .process_graph_info()?
            .get("binaryImagesDescription")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing binaryImagesDescription blob"))?;
        let mut inner = Self::unwrap_blob(raw)?.to_vec();
        if inner.starts_with(&[0x1f, 0x8b]) {
            let mut out = Vec::new();
            GzDecoder::new(inner.as_slice())
                .read_to_end(&mut out)
                .context("binaryImagesDescription gzip")?;
            inner = out;
        }
        let ka = Value::from_reader(Cursor::new(&inner))
            .map_err(|e| anyhow!("binaryImagesDescription plist: {e}"))?;
        ka.as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .and_then(|a| a.get(1))
            .and_then(|v| v.as_string())
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("binaryImagesDescription missing text"))
    }

    fn raw_signature(&self) -> Result<Signature> {
        let raw = self
            .process_graph_info()?
            .get("symbolStore")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing symbolStore blob"))?;
        let inner = Self::decompress_blob(raw, "symbolStore")?;
        let ka = Value::from_reader(Cursor::new(&inner))
            .map_err(|e| anyhow!("symbolStore inner plist: {e}"))?;
        let objects = ka
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("symbolStore keyed archive missing $objects"))?;
        let root = objects
            .get(1)
            .and_then(|v| v.as_dictionary())
            .ok_or_else(|| anyhow!("symbolStore root missing"))?;
        let uid = root
            .get("signature")
            .and_then(|v| v.as_uid())
            .map(|u| u.get() as usize)
            .ok_or_else(|| anyhow!("symbolStore root missing signature"))?;
        let data = objects
            .get(uid)
            .and_then(|v| v.as_dictionary())
            .and_then(|d| d.get("NS.data"))
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("symbolStore signature missing NS.data"))?;
        Signature::parse(data)
    }

    /// Decode the archived `VMUSymbolStore.signature` (CoreSymbolication
    /// signature) into an offline symbol table, applying any configured external symbols.
    pub fn signature(&self) -> Result<Signature> {
        let mut sig = match self.raw_signature() {
            Ok(s) => s,
            Err(_) if self.loaded_symbols.is_some() => Signature::default(),
            Err(e) => return Err(e),
        };
        if let Some(loaded) = &self.loaded_symbols {
            if let Ok(text) = self.binary_images_text() {
                let images = crate::images::ImageTable::parse(&text);
                sig.merge_missing_owners_from_images(&images);
            }
            sig.apply_external_symbols(loaded);
        }
        Ok(sig)
    }

    pub fn process_description_string(&self) -> Result<String> {
        if self
            .process_graph_info()
            .ok()
            .and_then(|p| p.get("processDescriptionString"))
            .is_none()
        {
            return Ok("< process and analysis tool header unavailable >\n".to_string());
        }
        self.process_graph_info()?
            .get("processDescriptionString")
            .and_then(|v| v.as_string())
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("memgraph missing processDescriptionString"))
    }

    /// Strip the 16-byte blob header and gzip-decompress the payload when it
    /// carries the gzip magic (`objectDetails` always does in v2 graphs).
    fn decompress_blob(raw: &[u8], what: &str) -> Result<Vec<u8>> {
        let payload = Self::unwrap_blob(raw)?;
        if payload.starts_with(&[0x1f, 0x8b]) {
            let mut out = Vec::new();
            GzDecoder::new(payload)
                .read_to_end(&mut out)
                .with_context(|| format!("{what} gzip"))?;
            Ok(out)
        } else {
            Ok(payload.to_vec())
        }
    }

    /// Decode the VM region table (`details.processGraphInfo.regionData`).
    pub fn regions(&self) -> Result<Vec<VmRegion>> {
        let info = self.process_graph_info()?;
        let raw = info
            .get("regionData")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing processGraphInfo.regionData"))?;
        let payload = Self::decompress_blob(raw, "regionData")?;
        let expected = info
            .get("regionCount")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0) as usize;
        regions::decode(&payload, expected)
    }

    /// String pool from `regionDataSerializerCompressed`: region records carry
    /// ids into this pool for their type label (`"Activity Tracing"`,
    /// `"mapped file"`, `"VM_ALLOCATE"`, …) and backing path.
    pub fn region_type_strings(&self) -> Result<Vec<u8>> {
        let info = self.process_graph_info()?;
        let raw = info
            .get("regionDataSerializerCompressed")
            .and_then(|v| v.as_data())
            .ok_or_else(|| {
                anyhow!("memgraph missing processGraphInfo.regionDataSerializerCompressed")
            })?;
        let stream = Self::decompress_blob(raw, "regionDataSerializerCompressed")?;
        // A keyed archive wrapping one NSMutableData: [u32 0][u32 fields@16]
        // [u32 strings@][u32 strings_end]; the pool = the strings range.
        let plist = plist::Value::from_reader(Cursor::new(&stream[..]))
            .map_err(|e| anyhow!("regionDataSerializerCompressed plist: {e}"))?;
        let data = plist
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("regionDataSerializerCompressed missing $objects"))?;
        for item in data.iter() {
            if let Some(buf) = item.as_dictionary().and_then(|d| d.get("NS.data")) {
                if let Some(bytes) = buf.as_data() {
                    if bytes.len() >= 16 {
                        let strings_at =
                            u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]])
                                as usize;
                        let strings_end =
                            u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]])
                                as usize;
                        if strings_end <= bytes.len() && strings_at <= strings_end {
                            return Ok(bytes[strings_at..strings_end].to_vec());
                        }
                    }
                }
            }
        }
        Err(anyhow!(
            "regionDataSerializerCompressed missing serializer data"
        ))
    }

    /// First thread name from `processGraphInfo.threadNameRanges` (the string
    /// pool begins at the third header word).
    pub fn first_thread_name(&self) -> Option<String> {
        let raw = self.process_graph_info().ok()?.get("threadNameRanges")?.as_data()?;
        let blob = Self::unwrap_blob(raw).ok()?;
        let mut out = Vec::new();
        if blob.starts_with(&[0x1f, 0x8b]) {
            GzDecoder::new(blob).read_to_end(&mut out).ok()?;
        } else {
            out.extend_from_slice(blob);
        }
        let ka = Value::from_reader(Cursor::new(&out)).ok()?;
        let objects = ka.as_dictionary()?.get("$objects")?.as_array()?;
        let data = objects.iter().filter_map(|item| item.as_dictionary().and_then(|d| d.get("NS.data")).and_then(|v| v.as_data())).find(|b| b.len() >= 16)?;
        let strings_at = u32::from_le_bytes(data[8..12].try_into().ok()?) as usize;
        if strings_at >= data.len() { return None; }
        let end = data[strings_at..].iter().position(|&b| b == 0).map(|n| strings_at + n).unwrap_or(data.len());
        Some(String::from_utf8_lossy(&data[strings_at..end]).into_owned())
    }

    /// Thread label (`Thread N  <name>`) for a thread-number address, decoded
    /// from the alternating `(number, string-index)` records in
    /// `threadNameRanges`.
    pub fn thread_trace_label(&self, addr: u64) -> Option<String> {
        let raw = self.process_graph_info().ok()?.get("threadNameRanges")?.as_data()?;
        let blob = Self::unwrap_blob(raw).ok()?;
        let mut out = Vec::new();
        if blob.starts_with(&[0x1f, 0x8b]) {
            GzDecoder::new(blob).read_to_end(&mut out).ok()?;
        } else {
            out.extend_from_slice(blob);
        }
        let ka = Value::from_reader(Cursor::new(&out)).ok()?;
        let objects = ka.as_dictionary()?.get("$objects")?.as_array()?;
        let data = objects.iter().filter_map(|item| item.as_dictionary().and_then(|d| d.get("NS.data")).and_then(|v| v.as_data())).find(|b| b.len() >= 20)?;
        let entries_at = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
        let strings_at = u32::from_le_bytes(data[8..12].try_into().ok()?) as usize;
        if entries_at + 4 > strings_at || strings_at >= data.len() { return None; }
        let count = u32::from_le_bytes(data[entries_at..entries_at + 4].try_into().ok()?) as usize;
        let strings: Vec<String> = data[strings_at..].split(|&b| b == 0).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
        for i in (1..count).step_by(2) {
            let p = entries_at + 4 + i * 20;
            if p + 20 > strings_at { break; }
            let number = u64::from_le_bytes(data[p + 4..p + 12].try_into().ok()?);
            let hi = u32::from_le_bytes(data[p + 16..p + 20].try_into().ok()?) as usize;
            if number == addr {
                return strings.get(hi).map(|name| format!("Thread {number}  {name}"));
            }
        }
        None
    }

    /// Decode `processGraphInfo.nodeLabels` (`VMUNodeToStringMap`).
    ///
    /// Serializer layout:
    /// `[reserved][entries_at][strings_at][end]`, then entry count,
    /// `(node, one-based label index)` pairs, string count, string offsets,
    /// and the NUL-terminated string pool.
    pub fn node_content_labels(&self) -> Result<Vec<Option<String>>> {
        let info = self.process_graph_info()?;
        let node_count = self.node_count();
        let Some(raw) = info.get("nodeLabels").and_then(|v| v.as_data()) else {
            return Ok(Vec::new());
        };
        let gz: &[u8] = if raw.len() >= 18 && &raw[16..18] == b"\x1f\x8b" {
            &raw[16..]
        } else if raw.len() >= 2 && &raw[..2] == b"\x1f\x8b" {
            raw
        } else {
            return Ok(Vec::new());
        };
        let mut inner = Vec::new();
        GzDecoder::new(gz)
            .read_to_end(&mut inner)
            .context("nodeLabels is not a valid gzip stream")?;
        let ka = Value::from_reader(Cursor::new(&inner))
            .map_err(|e| anyhow!("nodeLabels archive: {e}"))?;
        let objects = ka
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("nodeLabels missing $objects"))?;
        let data = objects
            .iter()
            .filter_map(|item| {
                item.as_dictionary()
                    .and_then(|d| d.get("NS.data"))
                    .and_then(|v| v.as_data())
            })
            .find(|bytes| bytes.len() >= 16)
            .ok_or_else(|| anyhow!("nodeLabels missing serializer data"))?;
        let entries_at = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        let strings_at = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
        let end = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
        if entries_at + 4 > strings_at || strings_at > end || end > data.len() {
            return Err(anyhow!("nodeLabels serializer bounds are invalid"));
        }
        let count = u32::from_le_bytes(data[entries_at..entries_at + 4].try_into().unwrap()) as usize;
        let mut pos = entries_at + 4;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if pos + 8 > strings_at {
                return Err(anyhow!("nodeLabels entries are truncated"));
            }
            let node = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            let label = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
            entries.push((node, label));
            pos += 8;
        }
        if pos + 4 > strings_at {
            return Err(anyhow!("nodeLabels string count is missing"));
        }
        let string_count =
            u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if pos + string_count * 4 > strings_at {
            return Err(anyhow!("nodeLabels string offsets are truncated"));
        }
        let mut labels = Vec::with_capacity(string_count);
        for _ in 0..string_count {
            let offset = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            let start = strings_at + offset;
            if start >= data.len() {
                return Err(anyhow!("nodeLabels string offset is out of bounds"));
            }
            let end = data[start..]
                .iter()
                .position(|&b| b == 0)
                .map(|n| start + n)
                .unwrap_or(data.len());
            labels.push(String::from_utf8_lossy(&data[start..end]).into_owned());
        }
        let mut out = vec![None; node_count];
        for (node, label) in entries {
            let index = label;
            if index >= labels.len() || node >= out.len() {
                continue;
            }
            out[node] = Some(labels[index].clone());
        }
        Ok(out)
    }

    /// Per-class content-label records from
    /// `details.objectGraphInfo.archivedClassInfos` (`VMUClassInfoMap`,
    /// classMapVersion 3): `(class name, display override, binary path, type
    /// code)` indexed by the 1-based class index stored in each node's
    /// metadata bits (`w1 >> 41`).
    /// Decode `directedGraphInfo.compactEdgeList`: each record is
    /// `(edgeID, source, destination)`, with source/dest delta-coded.
    pub fn compact_edges(&self) -> Result<Vec<(u32, u32)>> {
        let raw = self
            .value("details")
            .and_then(|v| v.as_dictionary())
            .and_then(|d| d.get("directedGraphInfo"))
            .and_then(|v| v.as_dictionary())
            .and_then(|d| d.get("compactEdgeList"))
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing directedGraphInfo.compactEdgeList"))?;
        let payload = Self::decompress_blob(raw, "compactEdgeList")?;
        let words: Vec<u32> = payload
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let count = self.reference_edge_count()?;
        let shift = self.compact_edge_shift();
        let mask = (1u32 << shift) - 1;
        let mut edges = Vec::with_capacity(count);
        let mut i = 0usize;
        let mut prev = 0u32;
        for _ in 0..count {
            let Some(&word) = words.get(i) else { break };
            i += 1;
            let (source, dest) = if word & 0x8000_0000 != 0 {
                let dest = word & 0x7fff_ffff;
                let Some(&next) = words.get(i) else { break };
                i += 1;
                (dest, next & 0x7fff_ffff)
            } else {
                let source = (word >> shift) + prev;
                let dest = word & mask;
                (source, dest)
            };
            prev = source;
            edges.push((source, dest));
        }
        Ok(edges)
    }

    /// Number of reference edges declared by `objectGraphInfo.referenceDetails`
    /// (decompressed length / 4); matches `-[VMUDirectedGraph edgeNamespaceSize]`.
    pub fn reference_edge_count(&self) -> Result<usize> {
        let raw = self
            .object_graph_info()?
            .get("referenceDetails")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing objectGraphInfo.referenceDetails"))?;
        Ok(Self::decompress_blob(raw, "referenceDetails")?.len() / 4)
    }

    /// True when the graph carries coalesced autorelease count records.
    pub fn has_autorelease_counts(&self) -> bool {
        self.process_graph_info()
            .ok()
            .and_then(|p| p.get("srcAddressToExtraAutoreleaseCountDict"))
            .is_some()
    }

    /// Most-specific `regionSymbolNameRanges` entry containing `addr`:
    /// `(full_start, name)`. Range starts are stored as truncated low 32 bits.
    pub fn region_symbol_range(&self, addr: u64) -> Option<(u64, String)> {
        self.range_map_lookup("regionSymbolNameRanges", addr)
    }

    /// Most-specific `binarySectionNameRanges` entry containing `addr`.
    pub fn binary_section_name(&self, addr: u64) -> Option<String> {
        self.range_map_lookup("binarySectionNameRanges", addr).map(|(_, name)| name)
    }

    /// Decode the common 20-byte `(start_low32, length, string_index)` range
    /// map archived in `processGraphInfo`.
    fn range_map_lookup(&self, field: &str, addr: u64) -> Option<(u64, String)> {
        let raw = self.process_graph_info().ok()?.get(field)?.as_data()?;
        let blob = Self::unwrap_blob(raw).ok()?;
        let mut out = Vec::new();
        if blob.starts_with(&[0x1f, 0x8b]) { GzDecoder::new(blob).read_to_end(&mut out).ok()?; } else { out.extend_from_slice(blob); }
        let ka = Value::from_reader(Cursor::new(&out)).ok()?;
        let objects = ka.as_dictionary()?.get("$objects")?.as_array()?;
        let data = objects.iter().filter_map(|item| item.as_dictionary().and_then(|d| d.get("NS.data")).and_then(|v| v.as_data())).find(|b| b.len() >= 20)?;
        let strings_at = u32::from_le_bytes(data[8..12].try_into().ok()?) as usize;
        let count = u32::from_le_bytes(data[16..20].try_into().ok()?) as usize;
        if strings_at >= data.len() { return None; }
        let strings: Vec<&[u8]> = data[strings_at..].split(|&b| b == 0).collect();
        let low = addr as u32;
        let high = addr & !0xffff_ffff;
        let mut best: Option<(u32, u32, usize)> = None;
        for i in 0..count {
            let p = 20 + i * 20;
            if p + 20 > data.len() { break; }
            let start = u32::from_le_bytes(data[p + 4..p + 8].try_into().ok()?);
            let len = u32::from_le_bytes(data[p + 12..p + 16].try_into().ok()?);
            let idx = u32::from_le_bytes(data[p + 16..p + 20].try_into().ok()?) as usize;
            if low >= start && low < start.saturating_add(len) {
                if best.map(|(s, _, _)| start >= s).unwrap_or(true) { best = Some((start, len, idx)); }
            }
        }
        let (start, _, idx) = best?;
        let name = strings.get(idx).map(|s| String::from_utf8_lossy(s).into_owned())?;
        Some((high | start as u64, name))
    }

    /// Symbol name from `regionSymbolNameRanges` for an address inside a    /// Symbol name from `regionSymbolNameRanges` for an address inside a
    /// region (stack/pthread ranges included). Entries are 20 bytes:
    /// `(flag, start_low32, high, length, string_index)`.
    pub fn region_symbol_name(&self, addr: u64) -> Option<String> {
        let raw = self.process_graph_info().ok()?.get("regionSymbolNameRanges")?.as_data()?;
        let blob = Self::unwrap_blob(raw).ok()?;
        let mut out = Vec::new();
        if blob.starts_with(&[0x1f, 0x8b]) { GzDecoder::new(blob).read_to_end(&mut out).ok()?; } else { out.extend_from_slice(blob); }
        let ka = Value::from_reader(Cursor::new(&out)).ok()?;
        let objects = ka.as_dictionary()?.get("$objects")?.as_array()?;
        let data = objects.iter().filter_map(|item| item.as_dictionary().and_then(|d| d.get("NS.data")).and_then(|v| v.as_data())).find(|b| b.len() >= 20)?;
        let strings_at = u32::from_le_bytes(data[8..12].try_into().ok()?) as usize;
        let count = u32::from_le_bytes(data[16..20].try_into().ok()?) as usize;
        if strings_at >= data.len() { return None; }
        let strings: Vec<&[u8]> = data[strings_at..].split(|&b| b == 0).collect();
        let low = addr as u32;
        let mut best: Option<(u32, usize)> = None;
        for i in 0..count {
            let p = 20 + i * 20;
            if p + 20 > data.len() { break; }
            let start = u32::from_le_bytes(data[p + 4..p + 8].try_into().ok()?);
            let len = u32::from_le_bytes(data[p + 12..p + 16].try_into().ok()?);
            let idx = u32::from_le_bytes(data[p + 16..p + 20].try_into().ok()?) as usize;
            if low >= start && low < start.saturating_add(len) {
                // Ranges can overlap (a broad stack range plus a precise
                // symbol range); prefer the most specific/latest start.
                if best.map(|(s, _)| start >= s).unwrap_or(true) { best = Some((start, idx)); }
            }
        }
        best.and_then(|(_, idx)| strings.get(idx).map(|s| String::from_utf8_lossy(s).into_owned()))
    }

    /// Per-edge reference detail words (`objectGraphInfo.referenceDetails`).
    pub fn reference_details(&self) -> Result<Vec<u32>> {
        let raw = self
            .object_graph_info()?
            .get("referenceDetails")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing objectGraphInfo.referenceDetails"))?;
        let payload = Self::decompress_blob(raw, "referenceDetails")?;
        Ok(payload.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }

    /// `nodeNamespaceSize` from the archive root.
    pub fn node_namespace_size(&self) -> usize {
        self.plist
            .as_dictionary()
            .and_then(|d| d.get("nodeNamespaceSize"))
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or_else(|| self.node_count() as u64) as usize
    }

    /// Bit width used by the compact edge delta decoder.
    pub fn compact_edge_shift(&self) -> u32 {
        32 - (self.node_namespace_size() as u32).leading_zeros()
    }

    fn value(&self, key: &str) -> Option<&plist::Value> {
        self.plist.as_dictionary()?.get(key)
    }

    pub fn process_pid(&self) -> u64 {
        self.process_graph_info()
            .ok()
            .and_then(|p| p.get("pid"))
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0)
    }

    pub fn zone_names(&self) -> Vec<String> {
        self.process_graph_info()
            .ok()
            .and_then(|p| p.get("zoneNames"))
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_string().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn class_infos(&self) -> Result<Vec<ClassInfo>> {
        let info = self.object_graph_info()?;
        let raw = info
            .get("archivedClassInfos")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing objectGraphInfo.archivedClassInfos"))?;
        let stream = Self::decompress_blob(raw, "archivedClassInfos")?;
        let plist = plist::Value::from_reader(Cursor::new(&stream[..]))
            .map_err(|e| anyhow!("archivedClassInfos plist: {e}"))?;
        let data = plist
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("archivedClassInfos missing $objects"))?;
        let buf = data
            .iter()
            .filter_map(|item| {
                item.as_dictionary()
                    .and_then(|d| d.get("NS.data"))
                    .and_then(|v| v.as_data())
            })
            .find(|bytes| bytes.len() >= 16)
            .ok_or_else(|| anyhow!("archivedClassInfos missing serializer data"))?;
        let strings_at = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
        let strings_end = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
        let strings_end = strings_end.min(buf.len());
        let strings = &buf[strings_at..strings_end];
        let string = |id: u32| -> Option<String> {
            if id == u32::MAX || id as usize >= strings.len() {
                return None;
            }
            let end = strings[id as usize..]
                .iter()
                .position(|&b| b == 0)
                .map(|p| id as usize + p)
                .unwrap_or(strings.len());
            Some(String::from_utf8_lossy(&strings[id as usize..end]).into_owned())
        };

        let class_count = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]) as usize;
        // The class records sit at the tail of the field section; their start
        // is not declared, so scan for an offset whose forward walk of
        // `class_count` records lands exactly on the string section.  Several
        // offsets can satisfy the size walk; pick the one whose type codes and
        // names are all valid (the earlier fits are unrelated fields).
        fn valid_type(t: u32) -> bool {
            matches!(t, 0 | 1 | 2 | 4 | 8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x8000_0000)
        }
        let mut best: Option<(usize, Vec<ClassInfo>)> = None;
        for first in (16..strings_at).step_by(4) {
            let mut pos = first;
            let mut ok = true;
            for _ in 0..class_count {
                if pos + 52 > strings_at {
                    ok = false;
                    break;
                }
                let field_count = u32::from_le_bytes([
                    buf[pos + 12],
                    buf[pos + 13],
                    buf[pos + 14],
                    buf[pos + 15],
                ]) as usize;
                pos += 52 + 4 * field_count;
            }
            if !ok || pos != strings_at {
                continue;
            }
            let mut recs = Vec::with_capacity(class_count);
            let mut pos = first;
            for _ in 0..class_count {
                let _id = u64::from_le_bytes([
                    buf[pos],
                    buf[pos + 1],
                    buf[pos + 2],
                    buf[pos + 3],
                    buf[pos + 4],
                    buf[pos + 5],
                    buf[pos + 6],
                    buf[pos + 7],
                ]);
                let v = &buf[pos + 8..pos + 36];
                let word = |i: usize| {
                    u32::from_le_bytes([v[i * 4], v[i * 4 + 1], v[i * 4 + 2], v[i * 4 + 3]])
                };
                let field_count = word(1) as usize;
                let type_code = word(6);
                let ids_at = pos + 36 + 4 * field_count;
                let name = string(u32::from_le_bytes([
                    buf[ids_at],
                    buf[ids_at + 1],
                    buf[ids_at + 2],
                    buf[ids_at + 3],
                ]));
                let display = string(u32::from_le_bytes([
                    buf[ids_at + 4],
                    buf[ids_at + 5],
                    buf[ids_at + 6],
                    buf[ids_at + 7],
                ]));
                let binary_path = string(u32::from_le_bytes([
                    buf[ids_at + 8],
                    buf[ids_at + 9],
                    buf[ids_at + 10],
                    buf[ids_at + 11],
                ]));
                recs.push(ClassInfo {
                    record_id: _id,
                    class_name: name.unwrap_or_default(),
                    display_name: display,
                    binary_path: binary_path.unwrap_or_default(),
                    type_code,
                });
                pos = ids_at + 12 + 4;
            }
            let valid = recs
                .iter()
                .filter(|r| valid_type(r.type_code) && !r.class_name.is_empty())
                .count();
            if best.as_ref().map_or(true, |(v, _)| valid >= *v) {
                best = Some((valid, recs));
            }
        }
        if let Some((_, recs)) = best {
            return Ok(recs);
        }
        Err(anyhow!(
            "archivedClassInfos: no class-record layout fits ({class_count} records)"
        ))
    }


    /// Decode the complete node table (`details.objectGraphInfo.objectDetails`),
    /// see [`crate::nodes`] for the reverse-engineered compact encoding.
    pub fn node_table(&self) -> Result<Vec<Node>> {
        let info = self.object_graph_info()?;
        let raw = info
            .get("objectDetails")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing objectGraphInfo.objectDetails"))?;
        let payload = Self::decompress_blob(raw, "objectDetails")?;
        let common_address_bits = info
            .get("commonAddressBits")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0);
        nodes::decode(&payload, self.node_count(), common_address_bits)
    }

    /// Synthesize the MSL event stream the framework enumerates: nodes in
    /// namespace order that carry a stack ID, typed by their node type
    /// (1 = MALLOC, 5 = VM_ALLOC) with `payload = stackID << 34`.
    ///
    /// This reproduces `-[VMUGraphStackLogReader enumerateMSLRecordsAndPayloads:]`
    /// exactly on a snapshot memgraph (117,512 MALLOC + 320 VM_ALLOC here).
    pub fn events(&self) -> Result<Vec<MslEvent>> {
        if !self.disk_logs.is_empty() {
            return self.disk_events();
        }
        let nodes = self.node_table()?;
        let reader = self.stack_log_reader()?;
        let mut events = Vec::new();
        for (index, node) in nodes.iter().enumerate() {
            let stack_id = reader
                .node_to_stack_id
                .get(index)
                .copied()
                .unwrap_or(u32::MAX);
            if stack_id == u32::MAX {
                continue;
            }
            let kind = match node.node_type {
                nodes::NODE_TYPE_MALLOC => EVENT_MALLOC,
                nodes::NODE_TYPE_VM_REGION => EVENT_VM_ALLOC,
                other => {
                    return Err(anyhow!(
                        "node {index} has stack ID {stack_id} but unsupported type {other}"
                    ))
                }
            };
            events.push(MslEvent {
                kind,
                address: node.address,
                size: node.size,
                stack_id,
            });
        }
        Ok(events)
    }

    /// P0 structure dump.
    pub fn dump_structure(&self) {
        let root = self.plist.as_dictionary().expect("checked at open");
        for (k, v) in root {
            match v {
                Value::Integer(n) => println!("{k:28} {n}"),
                Value::Boolean(b) => println!("{k:28} {b}"),
                Value::Data(d) => println!("{k:28} bytes[{}]", d.len()),
                Value::String(s) => println!("{k:28} \"{}\"", &s[..s.len().min(40)]),
                _ => println!("{k:28} value"),
            }
        }
        if !self.disk_logs.is_empty() {
            println!(
                "DISKLOGS: {} bytes, {} records",
                self.disk_logs.len(),
                self.disk_record_count()
            );
        }
        if let Ok(pgi) = self.process_graph_info() {
            println!("\nprocessGraphInfo:");
            let mut inner: Vec<(&String, usize)> = pgi
                .iter()
                .filter_map(|(k, v)| v.as_data().map(|d| (k, d.len())))
                .collect();
            inner.sort_by_key(|(_, len)| std::cmp::Reverse(*len));
            for (k, len) in inner {
                println!("  {k:28} bytes[{len}]");
            }
        }
        match self.stack_log_reader() {
            Ok(r) => {
                let stacks = r.node_to_stack_id.iter().filter(|&&s| s != u32::MAX).count();
                println!(
                    "\nstackLogReader: {} nodes, {stacks} with stack IDs ({:.1}%), \
                     uniquing table {} bytes (flags {})",
                    r.node_to_stack_id.len(),
                    100.0 * stacks as f64 / r.node_to_stack_id.len() as f64,
                    r.uniquing_table.len(),
                    r.uniquing_table_flags
                );
            }
            Err(e) => println!("\nstackLogReader: {e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end P2 check against the checked-in reference graph.  The
    /// detailed runtime comparisons live in the hidden `verify-nodes` /
    /// `verify-events` commands; this keeps the invariants in `cargo test`.
    #[test]
    fn reference_graph_node_and_event_counts() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/memgraph/first.memgraph");
        if !path.exists() {
            eprintln!("skipping: {} is not present", path.display());
            return;
        }
        let graph = MemGraph::open(&path).unwrap();
        let nodes = graph.node_table().unwrap();
        assert_eq!(nodes.len(), 119_399);

        let events = graph.events().unwrap();
        assert_eq!(events.len(), 117_832);
        assert_eq!(events[0].kind, crate::msl::EVENT_VM_ALLOC);
        assert_eq!(events[0].address, 0x1_0047_0000);
        assert_eq!(events[0].size, 0x1000);
        assert_eq!(events[0].stack_id, 524_105);
        let last = events.last().unwrap();
        assert_eq!(last.kind, crate::msl::EVENT_MALLOC);
        assert_eq!(last.address, 0x2_83ed_2300);
        assert_eq!(last.size, 0x70);
        assert_eq!(last.stack_id, 265_904);
    }

    #[test]
    fn invalid_memgraph_header_rejected() {
        let mut data = b"MEMGRAPH".to_vec();
        data.resize(0x30, 0);
        data[0x10..0x18].copy_from_slice(&0u64.to_le_bytes());
        data[0x18..0x20].copy_from_slice(&0u64.to_le_bytes());
        assert!(MemGraph::from_bytes(&data).is_err());
        data[0x10..0x18].copy_from_slice(&0x30u64.to_le_bytes());
        data[0x18..0x20].copy_from_slice(&0x100u64.to_le_bytes());
        assert!(MemGraph::from_bytes(&data).is_err());
    }

    #[test]
    fn reference_graph_symbol_signature() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/memgraph/first.memgraph");
        if !path.exists() {
            eprintln!("skipping: {} is not present", path.display());
            return;
        }
        let graph = MemGraph::open(&path).unwrap();
        let signature = graph.signature().unwrap();
        assert_eq!(signature.owners.len(), 91);
        assert_eq!(signature.archives, 90);
        assert_eq!(signature.symbol_count(), 15_184);
        assert_eq!(signature.orphan_archives, 0);
    }
}

// ============================================================================
// Rich VMUProcessObjectGraph / VMUDirectedGraph / VMUClassPatternMatcher model
// for --referenceTree, --dominatorTree, and --debug modes.
// ============================================================================

#[inline]
pub fn node_type_is_vm_region(t: u32) -> bool {
    t == 2 || t == 5
}

#[inline]
pub fn node_type_is_root(t: u32) -> bool {
    t.wrapping_sub(2) < 3
}

#[inline]
pub fn node_is_special_malloc(node: &Node) -> bool {
    node.node_type == 1 && node.size == 0
}

#[inline]
pub fn node_is_root(node: &Node) -> bool {
    node_type_is_root(node.node_type) || node_is_special_malloc(node)
}

#[inline]
pub fn is_owning_reference(scan_type: u32) -> bool {
    scan_type < 32 && ((1u32 << scan_type) & 0x26) != 0
}

pub fn scan_type_scan_description(scan_type: u32) -> &'static str {
    match scan_type {
        0 => "unscanned",
        1 => "conservative",
        2 => "strong",
        3 => "unowned",
        4 => "weak",
        8 => "unretained",
        _ => "",
    }
}

pub fn scan_type_keyword_description(scan_type: u32) -> &'static str {
    match scan_type {
        2 | 5 => "__strong",
        3 => "__unowned",
        4 => "__weak",
        8 => "__unsafe_unretained",
        _ => "",
    }
}

pub fn scan_type_as_string(scan_type: u32) -> &'static str {
    match scan_type {
        0 => "VMUScanTypeNone",
        1 => "VMUScanTypeConservative",
        2 => "VMUScanTypeExactStrong",
        3 => "VMUScanTypeExactUnowned",
        4 => "VMUScanTypeExactWeak",
        5 => "VMUScanTypeSwiftWeak",
        6 => "VMUScanTypeExistential",
        7 => "Unknown",
        8 => "VMUScanTypeExactUnsafeUnretained",
        _ => "<unknown>",
    }
}

pub fn graph_node_type_description(node_type: u32) -> &'static str {
    match node_type {
        0 => "<no-type>",
        1 => "malloc",
        2 => "root VM region",
        3 => "kernel",
        4 => "thread",
        5 => "non-root VM region",
        _ => "",
    }
}

pub fn register_name_for_index(idx: u64) -> String {
    const NAMES: &[&str] = &[
        "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13",
        "x14", "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26",
        "x27", "x28", "x29", "fp", "lr", "sp", "pc", "cpsr",
    ];
    if let Some(&s) = NAMES.get(idx as usize) {
        s.to_string()
    } else {
        format!("<unknown register index {idx}>")
    }
}

struct SimpleDeserializer<'a> {
    buf: &'a [u8],
    pos: usize,
    strings_at: usize,
    strings_end: usize,
}

impl<'a> SimpleDeserializer<'a> {
    fn new(buf: &'a [u8]) -> Result<Self> {
        if buf.len() < 16 {
            return Err(anyhow!("serializer buffer too short"));
        }
        let fields_at = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
        let strings_at = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        let strings_end = u32::from_le_bytes(buf[12..16].try_into().unwrap())
            .min(buf.len() as u32) as usize;
        if fields_at > strings_at || strings_at > strings_end {
            return Err(anyhow!("invalid serializer bounds"));
        }
        Ok(Self {
            buf,
            pos: fields_at,
            strings_at,
            strings_end,
        })
    }

    fn u32(&mut self) -> Result<u32> {
        if self.pos + 4 > self.strings_at {
            return Err(anyhow!("serializer u32 out of bounds"));
        }
        let v = u32::from_le_bytes(self.buf[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    fn u64(&mut self) -> Result<u64> {
        let hi = self.u32()? as u64;
        let lo = self.u32()? as u64;
        Ok((hi << 32) | lo)
    }

    fn str(&mut self) -> Result<Option<String>> {
        let id = self.u32()?;
        if id == u32::MAX {
            return Ok(None);
        }
        let strings = &self.buf[self.strings_at..self.strings_end];
        let start = id as usize;
        if start >= strings.len() {
            return Ok(None);
        }
        let end = strings[start..]
            .iter()
            .position(|&b| b == 0)
            .map(|p| start + p)
            .unwrap_or(strings.len());
        Ok(Some(String::from_utf8_lossy(&strings[start..end]).into_owned()))
    }
}

#[derive(Clone, Debug, Default)]
pub struct RangeStringMap {
    entries: Vec<(u64, u64, usize)>,
    strings: Vec<String>,
    string_to_idx: HashMap<String, usize>,
    sorted: bool,
}

impl RangeStringMap {
    pub fn from_serializer_bytes(buf: &[u8]) -> Result<Self> {
        let mut d = SimpleDeserializer::new(buf)?;
        let range_count = d.u32()? as usize;
        let mut entries = Vec::with_capacity(range_count);
        for _ in 0..range_count {
            let loc = d.u64()?;
            let len = d.u64()?;
            let sidx = d.u32()? as usize;
            entries.push((loc, len, sidx));
        }
        let string_count = d.u32()? as usize;
        let mut strings = Vec::with_capacity(string_count);
        let mut string_to_idx = HashMap::with_capacity(string_count);
        for i in 0..string_count {
            let s = d.str()?.unwrap_or_default();
            string_to_idx.entry(s.clone()).or_insert(i);
            strings.push(s);
        }
        let mut map = Self {
            entries,
            strings,
            string_to_idx,
            sorted: false,
        };
        map.ensure_sorted();
        Ok(map)
    }

    fn ensure_sorted(&mut self) {
        if !self.sorted {
            self.entries.sort_by_key(|e| e.0);
            self.sorted = true;
        }
    }

    pub fn set_string_for_range(&mut self, s: String, loc: u64, len: u64) {
        let idx = if let Some(&existing) = self.string_to_idx.get(&s) {
            existing
        } else {
            let next = self.strings.len();
            self.string_to_idx.insert(s.clone(), next);
            self.strings.push(s);
            next
        };
        if self.sorted {
            if let Some(&(last_loc, last_len, _)) = self.entries.last() {
                if loc < last_loc.saturating_add(last_len) {
                    self.sorted = false;
                }
            }
        }
        self.entries.push((loc, len, idx));
    }

    pub fn lookup(&self, addr: u64) -> Option<(u64, u64, &str)> {
        debug_assert!(self.sorted);
        let pos = self.entries.partition_point(|e| e.0 <= addr);
        if pos == 0 {
            return None;
        }
        let (loc, len, sidx) = self.entries[pos - 1];
        if addr.wrapping_sub(loc) < len {
            self.strings.get(sidx).map(|s| (loc, len, s.as_str()))
        } else {
            None
        }
    }

    pub fn string_for_address(&self, addr: u64) -> Option<&str> {
        self.lookup(addr).map(|(_, _, s)| s)
    }

    pub fn range_for_string_starting_at(&self, name: &str, start_addr: u64) -> Option<(u64, u64)> {
        let &target_idx = self.string_to_idx.get(name)?;
        let pos = self.entries.partition_point(|e| e.0 < start_addr);
        for &(loc, len, sidx) in &self.entries[pos..] {
            if sidx == target_idx {
                return Some((loc, len));
            }
        }
        None
    }
}

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub offset: u32,
    pub size: u32,
    pub scan_type: u32,
    pub flags: u32,
    pub scannable_size: u32,
    pub stride: u32,
    pub dest_layout_class_idx: u32,
    pub ivar_name: String,
    pub type_name: String,
    pub sub_field_indices: Vec<u32>,
}

impl FieldInfo {
    #[inline]
    pub fn is_capture(&self) -> bool {
        (self.flags & 1) != 0
    }

    #[inline]
    pub fn is_byref(&self) -> bool {
        ((self.flags >> 1) & 1) != 0
    }

    pub fn full_ivar_name_at_offset(&self, rel_offset: u32, all_fields: &[FieldInfo]) -> String {
        let mut leaf_off = 0u32;
        self.full_ivar_name_inner(rel_offset, &mut leaf_off, 0, all_fields)
            .unwrap_or_default()
    }

    fn full_ivar_name_inner(
        &self,
        rel_offset: u32,
        leaf_offset: &mut u32,
        depth: u32,
        all_fields: &[FieldInfo],
    ) -> Option<String> {
        fn is_internal_partial(s: &str) -> bool {
            matches!(
                s,
                "_guts"
                    | "_object"
                    | "_otherBits"
                    | "_rawValue"
                    | "rawValue"
                    | "_value"
                    | "_variantBuffer"
                    | "_storage"
                    | "_buffer"
                    | "object"
                    | "some"
                    | "native"
            )
        }
        for &sub_idx in &self.sub_field_indices {
            if let Some(sub) = sub_idx.checked_sub(1).and_then(|i| all_fields.get(i as usize)) {
                if sub.offset.saturating_add(sub.size) > rel_offset {
                    if sub.offset <= rel_offset {
                        let mut child_leaf = 0u32;
                        let child_name = sub.full_ivar_name_inner(
                            rel_offset - sub.offset,
                            &mut child_leaf,
                            depth + 1,
                            all_fields,
                        );
                        *leaf_offset = sub.offset.saturating_add(child_leaf);
                        if depth != 0 && self.ivar_name == "some" {
                            return child_name;
                        }
                        if let Some(cn) = child_name {
                            if !cn.is_empty() && !is_internal_partial(&cn) {
                                return Some(format!("{}.{cn}", self.ivar_name));
                            }
                        }
                        return if rel_offset == 0 {
                            Some(self.ivar_name.clone())
                        } else {
                            Some(format!("{} + {rel_offset}", self.ivar_name))
                        };
                    }
                    break;
                }
            }
        }
        *leaf_offset = 0;
        if depth != 0 && is_internal_partial(&self.ivar_name) {
            return None;
        }
        if rel_offset == 0 {
            Some(self.ivar_name.clone())
        } else {
            Some(format!("{} + {rel_offset}", self.ivar_name))
        }
    }

    pub fn get_leaf_field_at_offset<'a>(
        &'a self,
        rel_offset: u32,
        leaf_offset: &mut u32,
        all_fields: &'a [FieldInfo],
    ) -> &'a FieldInfo {
        for &sub_idx in &self.sub_field_indices {
            if let Some(sub) = sub_idx.checked_sub(1).and_then(|i| all_fields.get(i as usize)) {
                if sub.offset.saturating_add(sub.size) > rel_offset {
                    if sub.offset <= rel_offset {
                        let mut child_leaf = 0u32;
                        let leaf = sub.get_leaf_field_at_offset(
                            rel_offset - sub.offset,
                            &mut child_leaf,
                            all_fields,
                        );
                        *leaf_offset = sub.offset.saturating_add(child_leaf);
                        return leaf;
                    }
                    break;
                }
            }
        }
        *leaf_offset = 0;
        self
    }
}

#[derive(Clone, Debug)]
pub struct RichClassInfo {
    pub remote_isa: u64,
    pub pointer_size: u32,
    pub superclass_offset: u32,
    pub instance_size: u32,
    pub ro_flags: u32,
    pub rw_flags: u32,
    pub info_type: u32,
    pub field_indices: Vec<u32>,
    pub class_name: String,
    pub display_name: Option<String>,
    pub binary_path: String,
    pub superclass_idx: u32,
}

impl RichClassInfo {
    pub fn display_name(&self) -> &str {
        match self.display_name.as_deref() {
            Some(s) if !s.is_empty() => s,
            _ => &self.class_name,
        }
    }

    pub fn binary_name(&self) -> &str {
        self.binary_path.rsplit('/').next().unwrap_or("")
    }

    pub fn type_name(&self) -> &'static str {
        match self.info_type {
            0 => "",
            1 => "ObjC",
            2 => "C++",
            4 => "CFType",
            8 | 0x40 => "Swift",
            0x10 => "C",
            0x80 => "OSObj",
            0x8000_0000 => "ObjC",
            _ => "<unknown>",
        }
    }

    pub fn has_specific_layout(&self, classes: &[RichClassInfo]) -> bool {
        if (self.rw_flags & 0x8000_0000) != 0 || (self.info_type & 0x60) != 0 {
            return true;
        }
        if let Some(sup) = self.superclass_idx.checked_sub(1).and_then(|i| classes.get(i as usize)) {
            return sup.has_specific_layout(classes);
        }
        false
    }

    pub fn enumerate_class_hierarchy<'a>(
        &'a self,
        classes: &'a [RichClassInfo],
        out: &mut Vec<&'a RichClassInfo>,
    ) {
        if let Some(sup) = self.superclass_idx.checked_sub(1).and_then(|i| classes.get(i as usize)) {
            sup.enumerate_class_hierarchy(classes, out);
        }
        out.push(self);
    }

    pub fn field_at_or_before_offset<'a>(
        &self,
        offset: u32,
        classes: &'a [RichClassInfo],
        fields: &'a [FieldInfo],
    ) -> Option<&'a FieldInfo> {
        if offset > self.instance_size {
            return None;
        }
        let mut hierarchy = Vec::new();
        self.enumerate_class_hierarchy(classes, &mut hierarchy);
        let mut best: Option<&'a FieldInfo> = None;
        for cls in hierarchy {
            for &fidx in &cls.field_indices {
                let Some(f) = fidx.checked_sub(1).and_then(|i| fields.get(i as usize)) else {
                    continue;
                };
                if (f.offset | offset) == 0 {
                    best = Some(f);
                } else if f.offset <= offset {
                    // swiftTyperef is null in archived graphs; skip offset-0 isa when offset > 0
                    if f.offset != 0 {
                        best = Some(f);
                    }
                } else {
                    return best;
                }
            }
        }
        best
    }
}

/// Exact port of Symbolication `_descriptionForTypeEncoding` + `_formatIvar`
/// (`0x1cf86b6d0`, `0x1cf8aa2b0`).
pub fn description_for_type_encoding(type_enc: &str, ivar_name: &str) -> String {
    let bytes = type_enc.as_bytes();
    let mut type_str = String::new();
    let mut array_str = String::new();
    let mut ptr_count = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'#' => type_str.push_str("Class"),
            b':' => type_str.push_str("SEL"),
            b'@' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    let start = i;
                    while i < bytes.len() && bytes[i] != b'"' {
                        i += 1;
                    }
                    let inner = &type_enc[start..i];
                    if inner.starts_with('<') {
                        type_str.push_str("id ");
                        type_str.push_str(inner);
                    } else {
                        type_str.push_str(inner);
                        type_str.push('*');
                    }
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'?' {
                    i += 1;
                    type_str.push_str("id?");
                } else {
                    type_str.push_str("id");
                }
            }
            b'?' => type_str.push('?'),
            b'*' => type_str.push_str("char*"),
            b'c' => type_str.push_str("char"),
            b'C' => type_str.push_str("unsigned char"),
            b's' => type_str.push_str("short"),
            b'S' => type_str.push_str("ushort"),
            b'i' => type_str.push_str("int32_t"),
            b'I' => type_str.push_str("uint32_t"),
            b'l' => type_str.push_str("long"),
            b'L' => type_str.push_str("ulong"),
            b'q' => type_str.push_str("int64_t"),
            b'Q' => type_str.push_str("uint64_t"),
            b'f' => type_str.push_str("float"),
            b'd' => type_str.push_str("double"),
            b'b' => type_str.push_str("bitfield:"),
            b'B' => type_str.push_str("bool"),
            b'v' => type_str.push_str("void"),
            b'r' => type_str.push_str("const "),
            b'A' => type_str.push_str("_Atomic "),
            b'%' => type_str.push_str("atomic "),
            b'^' => ptr_count += 1,
            b'[' => {
                let start = i + 1;
                let mut j = start;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                array_str.push('[');
                array_str.push_str(&type_enc[start..j]);
                array_str.push(']');
                i = j.saturating_sub(1);
            }
            b']' => {}
            b'{' | b'(' => {
                let kind = if b == b'{' { "struct" } else { "union" };
                let start = i + 1;
                let mut depth = 1i32;
                let mut j = start;
                while j < bytes.len() {
                    match bytes[j] {
                        b'(' | b'{' => depth += 1,
                        b')' | b'}' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    j += 1;
                }
                if j >= bytes.len() {
                    return format!("error: 'malformed type encoding' for ivar: {ivar_name}");
                }
                let eq_pos = type_enc[start..j].find('=').unwrap_or(j - start);
                let tag = &type_enc[start..start + eq_pos];
                if tag.starts_with('?') {
                    type_str.push_str(&format!("<unnamed {kind}>"));
                } else {
                    type_str.push_str(&format!("{kind} {tag}"));
                }
                i = j;
            }
            other => type_str.push(other as char),
        }
        i += 1;
    }
    for _ in 0..ptr_count {
        type_str.push('*');
    }
    format!("{type_str} {ivar_name}{array_str}")
}

pub fn format_ivar(field: &FieldInfo, width: usize, classes: &[RichClassInfo]) -> String {
    let kw = scan_type_keyword_description(field.scan_type);
    let sp = if kw.is_empty() { "" } else { " " };
    if field.is_capture() {
        let blk = if field.is_byref() { "__block " } else { "" };
        return format!(
            "{:+width$}: {blk}{kw}{sp}[capture];",
            field.offset as i32,
            width = width
        );
    }
    let desc = description_for_type_encoding(&field.type_name, &field.ivar_name);
    let dest = field
        .dest_layout_class_idx
        .checked_sub(1)
        .and_then(|i| classes.get(i as usize))
        .map(|c| format!("  [->{}]", c.class_name))
        .unwrap_or_default();
    format!("{:width$}: {kw}{sp}{desc};{dest}", field.offset, width = width)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReferenceInfo {
    pub src_offset: u64,
    pub scan_type: u32,
    pub dst_offset: u64,
}

#[derive(Clone, Debug)]
pub struct ThreadBacktrace {
    pub thread: u32,
    pub dispatch_queue_serial_num: u64,
    pub frames: Vec<u64>,
}

pub struct ProcessObjectGraph {
    pub pid: u64,
    pub pointer_size: u32,
    pub vm_page_size: u64,
    pub kern_page_size: u64,
    pub dyld_shared_cache_base: u64,
    pub dyld_shared_cache_end: u64,
    pub show_raw_class_names: bool,
    pub object_content_level_for_labels: u32,
    pub has_phys_footprint: bool,
    pub nodes: Vec<Node>,
    pub dead_nodes: Vec<bool>,
    pub edges: Vec<(u32, u32, u32)>, // (edge_name, src, dst)
    pub adj_offsets: Vec<usize>,
    pub reference_details: Vec<u32>,
    pub reference_details_large: Vec<u8>,
    pub fields: Vec<FieldInfo>,
    pub classes: Vec<RichClassInfo>,
    pub regions: Vec<VmRegion>,
    pub region_strings: Vec<u8>,
    pub zone_names: Vec<String>,
    pub thread_name_ranges: RangeStringMap,
    pub thread_port_names: RangeStringMap,
    pub binary_section_ranges: RangeStringMap,
    pub region_symbol_ranges: RangeStringMap,
    pub derived_class_symbol_ranges: RangeStringMap,
    pub signature: Option<Signature>,
    pub node_labels: Vec<Option<String>>,
    pub pthread_first_tls: Option<u64>,
    pub pthread_last_tls: Option<u64>,
    pub pthread_start_arg: Option<u64>,
    pub autorelease_pool_offsets: (u32, u32, u32), // (parent, child, first_entry)
    pub extra_autorelease_counts: HashMap<u64, u32>,
    pub process_description_string: String,
    pub binary_images_description: String,
    pub backtraces: Vec<ThreadBacktrace>,
}

impl ProcessObjectGraph {
    pub fn from_memgraph(mg: &MemGraph) -> Result<Self> {
        let pgi = mg.process_graph_info()?;
        let ogi = mg.object_graph_info()?;
        let pid = mg.process_pid();
        let vm_page_size = pgi
            .get("vmPageSize")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(16384);
        let kern_page_size = pgi
            .get("kernPageSize")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(vm_page_size);
        let dyld_base = pgi
            .get("dyldSharedCacheBase")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0);
        let dyld_len = pgi
            .get("dyldSharedCacheLength")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0);
        let shows_fp = pgi
            .get("showsPhysFootprint")
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);
        let did_fp = pgi
            .get("didPhysFootprintDirtyAccounting")
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);
        let object_content_level = pgi
            .get("objectContentLevel")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(1) as u32;

        // Decode nodes & edges
        let nodes = mg.node_table()?;
        let compact_edges = mg.compact_edges()?;
        let edges: Vec<(u32, u32, u32)> = compact_edges
            .into_iter()
            .enumerate()
            .map(|(i, (s, d))| (i as u32, s, d))
            .collect();

        let reference_details = mg.reference_details()?;
        let reference_details_large = if let Some(raw) = ogi
            .get("referenceDetailsLarge")
            .and_then(|v| v.as_data())
        {
            MemGraph::decompress_blob(raw, "referenceDetailsLarge")?
        } else {
            Vec::new()
        };

        // Decode archivedClassInfos (exact v3/v4 deserializer)
        let (fields, classes) = Self::decode_archived_class_infos(ogi)?;

        // Decode VM regions + optional extra / attributes / exclave blobs
        let mut regions = mg.regions()?;
        if let Some(raw) = pgi.get("regionDataExtra").and_then(|v| v.as_data()) {
            let extra = MemGraph::decompress_blob(raw, "regionDataExtra")?;
            for (i, r) in regions.iter_mut().enumerate() {
                let base = i * 16;
                if base + 16 <= extra.len() {
                    r.object_id = u64::from_le_bytes(extra[base..base + 8].try_into().unwrap());
                }
            }
        }
        if let Some(raw) = pgi.get("regionAttributesData").and_then(|v| v.as_data()) {
            let attr = MemGraph::decompress_blob(raw, "regionAttributesData")?;
            for (i, r) in regions.iter_mut().enumerate() {
                let base = i * 2;
                if base + 2 <= attr.len() {
                    let b0 = attr[base];
                    let mut fl = r.flags;
                    fl = (fl & !0x80) | (((b0 >> 2) & 1) << 7);
                    fl = (fl & !0x20) | ((b0 & 1) << 5);
                    fl = (fl & !0x40) | ((b0 << 5) & 0x40);
                    r.flags = fl;
                }
            }
        }
        if let Some(raw) = pgi.get("exclaveFlagsData").and_then(|v| v.as_data()) {
            let exc = MemGraph::decompress_blob(raw, "exclaveFlagsData")?;
            for (i, r) in regions.iter_mut().enumerate() {
                let base = i * 4;
                if base + 4 <= exc.len() {
                    r.exclave_flags = u32::from_le_bytes(exc[base..base + 4].try_into().unwrap());
                    r.is_exclave = 1;
                }
            }
        }
        let region_strings = mg.region_type_strings().unwrap_or_default();

        // Decode range-to-string maps
        let load_range_map = |key: &str| -> RangeStringMap {
            let Some(raw) = pgi.get(key).and_then(|v| v.as_data()) else {
                return RangeStringMap::default();
            };
            let Ok(inner) = MemGraph::decompress_blob(raw, key) else {
                return RangeStringMap::default();
            };
            let Ok(ka) = Value::from_reader(Cursor::new(&inner)) else {
                return RangeStringMap::default();
            };
            let Some(objs) = ka
                .as_dictionary()
                .and_then(|d| d.get("$objects"))
                .and_then(|v| v.as_array())
            else {
                return RangeStringMap::default();
            };
            let Some(buf) = objs
                .iter()
                .filter_map(|item| {
                    item.as_dictionary()
                        .and_then(|d| d.get("NS.data"))
                        .and_then(|v| v.as_data())
                })
                .find(|b| b.len() >= 16)
            else {
                return RangeStringMap::default();
            };
            RangeStringMap::from_serializer_bytes(buf).unwrap_or_default()
        };

        let thread_port_names = load_range_map("threadNamesForThreadPorts");
        let thread_name_ranges = load_range_map("threadNameRanges");
        let binary_section_ranges = load_range_map("binarySectionNameRanges");
        let region_symbol_ranges = load_range_map("regionSymbolNameRanges");
        let signature = mg.signature().ok();

        // Derive ObjC/Swift class structure symbol ranges (`_deriveObjcClassStructureRanges`)
        // into a separate fallback map so archived `regionSymbolNameRanges` and `_symbolStore`
        // (`signature`) take precedence without range-overlap corruption.
        let mut derived_class_symbol_ranges = RangeStringMap::default();
        let mut derived_entries: Vec<(u64, u64, String)> = Vec::new();
        for cls in &classes {
            if cls.remote_isa != 0 && (cls.info_type & 9) != 0 {
                derived_entries.push((
                    cls.remote_isa,
                    40,
                    format!("OBJC_CLASS_$_{}", cls.class_name),
                ));
            }
        }
        derived_entries.sort_by_key(|r| r.0);
        derived_entries.dedup_by_key(|r| r.0);
        for i in 0..derived_entries.len() {
            if i + 1 < derived_entries.len() {
                let max_len = derived_entries[i + 1].0.saturating_sub(derived_entries[i].0);
                if derived_entries[i].1 > max_len {
                    derived_entries[i].1 = max_len;
                }
            }
            let (loc, len, ref name) = derived_entries[i];
            if len > 0 {
                derived_class_symbol_ranges.set_string_for_range(name.clone(), loc, len);
            }
        }
        derived_class_symbol_ranges.ensure_sorted();

        let node_labels = mg.node_content_labels().unwrap_or_default();

        let pthread_dict = pgi.get("pthreadOffsets").and_then(|v| v.as_dictionary());
        let pthread_u64 = |k: &str| -> Option<u64> {
            pthread_dict?
                .get(k)
                .and_then(|v| v.as_unsigned_integer().or_else(|| v.as_signed_integer().map(|i| i as u64)))
        };
        let pthread_first_tls = pthread_u64("FirstTLSslotKey").or(Some(32));
        let pthread_last_tls = pthread_u64("LastTLSslotKey").or(Some(56));
        let pthread_start_arg = pthread_u64("StartRoutineArgumentOffsetKey").or(Some(40));

        let pool_dict = pgi
            .get("autoreleasePoolOffsets")
            .and_then(|v| v.as_dictionary());
        let pool_u32 = |k: &str| -> Option<u32> {
            pool_dict?
                .get(k)
                .and_then(|v| {
                    v.as_unsigned_integer()
                        .or_else(|| v.as_signed_integer().map(|i| i as u64))
                })
                .map(|v| v as u32)
        };
        let autorelease_pool_offsets = (
            pool_u32("parentPageOffset").unwrap_or(32),
            pool_u32("childPageOffset").unwrap_or(40),
            pool_u32("firstEntryOffset").unwrap_or(56),
        );
        let extra_autorelease_counts = Self::decode_extra_autorelease_counts(pgi);
        let process_description_string = mg.process_description_string().unwrap_or_default();
        let binary_images_description = mg.binary_images_text().unwrap_or_default();

        let backtraces = Self::decode_backtraces(pgi);

        let mut graph = Self {
            pid,
            pointer_size: 8,
            vm_page_size,
            kern_page_size,
            dyld_shared_cache_base: dyld_base,
            dyld_shared_cache_end: dyld_base.saturating_add(dyld_len),
            show_raw_class_names: false,
            object_content_level_for_labels: object_content_level,
            has_phys_footprint: shows_fp || did_fp,
            dead_nodes: vec![false; nodes.len()],
            nodes,
            edges,
            adj_offsets: Vec::new(),
            reference_details,
            reference_details_large,
            fields,
            classes,
            regions,
            region_strings,
            zone_names: mg.zone_names(),
            thread_name_ranges,
            thread_port_names,
            binary_section_ranges,
            region_symbol_ranges,
            derived_class_symbol_ranges,
            signature,
            node_labels,
            pthread_first_tls,
            pthread_last_tls,
            pthread_start_arg,
            autorelease_pool_offsets,
            extra_autorelease_counts,
            process_description_string,
            binary_images_description,
            backtraces,
        };

        // Match `initWithArchived:` trailing unmapped VMRegion check (`0x1cf897590`)
        if !graph.nodes.is_empty() && !(shows_fp && !did_fp) {
            let last = graph.nodes.len() - 1;
            if node_type_is_vm_region(graph.nodes[last].node_type)
                && graph.vmu_vm_region_for_node(last).is_none()
            {
                graph.dead_nodes[last] = true;
                let last_u32 = last as u32;
                let mut i = 0;
                while i < graph.edges.len() {
                    let (_, s, d) = graph.edges[i];
                    if s == last_u32 || d == last_u32 {
                        graph.edges.swap_remove(i);
                    } else {
                        i += 1;
                    }
                }
            }
        }
        // Sort edges stably by source node (`_adjustAdjacencyMap`) and build CSR offsets
        graph.edges.sort_by_key(|e| e.1);
        let n = graph.nodes.len();
        let mut adj_offsets = vec![0usize; n + 1];
        for &(_, src, _) in &graph.edges {
            if (src as usize) < n {
                adj_offsets[src as usize + 1] += 1;
            }
        }
        for i in 0..n {
            adj_offsets[i + 1] += adj_offsets[i];
        }
        graph.adj_offsets = adj_offsets;

        Ok(graph)
    }

    #[inline]
    pub fn edges_of_node(&self, u: usize) -> &[(u32, u32, u32)] {
        if u >= self.nodes.len() {
            return &[];
        }
        &self.edges[self.adj_offsets[u]..self.adj_offsets[u + 1]]
    }

    fn decode_archived_class_infos(
        ogi: &plist::Dictionary,
    ) -> Result<(Vec<FieldInfo>, Vec<RichClassInfo>)> {
        let raw = ogi
            .get("archivedClassInfos")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("missing archivedClassInfos"))?;
        let stream = MemGraph::decompress_blob(raw, "archivedClassInfos")?;
        let ka = Value::from_reader(Cursor::new(&stream))
            .map_err(|e| anyhow!("archivedClassInfos plist: {e}"))?;
        let objs = ka
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("archivedClassInfos missing $objects"))?;
        let buf = objs
            .iter()
            .filter_map(|item| {
                item.as_dictionary()
                    .and_then(|d| d.get("NS.data"))
                    .and_then(|v| v.as_data())
            })
            .find(|b| b.len() >= 16)
            .ok_or_else(|| anyhow!("archivedClassInfos missing NS.data"))?;

        let mut d = SimpleDeserializer::new(buf)?;
        let field_count = d.u32()? as usize;
        let class_count = d.u32()? as usize;
        let ver = d.u32()?;

        let mut fields = Vec::with_capacity(field_count);
        for _ in 0..field_count {
            let offset = d.u32()?;
            let size = d.u32()?;
            let scan_type = d.u32()?;
            let flags = d.u32()?;
            let scannable_size = d.u32()?;
            let stride = if ver >= 4 { d.u32()? } else { size };
            let dest_layout_class_idx = d.u32()?;
            let ivar_name = d.str()?.unwrap_or_default();
            let type_name = d.str()?.unwrap_or_default();
            let mut sub_field_indices = Vec::new();
            if ver >= 4 {
                let sub_count = d.u32()? as usize;
                sub_field_indices.reserve(sub_count);
                for _ in 0..sub_count {
                    sub_field_indices.push(d.u32()?);
                }
            }
            fields.push(FieldInfo {
                offset,
                size,
                scan_type,
                flags,
                scannable_size,
                stride,
                dest_layout_class_idx,
                ivar_name,
                type_name,
                sub_field_indices,
            });
        }

        let mut classes = Vec::with_capacity(class_count);
        for _ in 0..class_count {
            let remote_isa = d.u64()?;
            let pointer_size = d.u32()?;
            let ivar_count = d.u32()? as usize;
            let superclass_offset = d.u32()?;
            let instance_size = d.u32()?;
            let ro_flags = d.u32()?;
            let rw_flags = d.u32()?;
            let info_type = d.u32()?;
            let mut field_indices = Vec::new();
            if ver >= 4 {
                field_indices.reserve(ivar_count);
                for _ in 0..ivar_count {
                    field_indices.push(d.u32()?);
                }
            }
            let class_name = d.str()?.unwrap_or_default();
            let display_name = if ver >= 3 { d.str()? } else { None };
            let binary_path = d.str()?.unwrap_or_default();
            let superclass_idx = d.u32()?;
            classes.push(RichClassInfo {
                remote_isa,
                pointer_size,
                superclass_offset,
                instance_size,
                ro_flags,
                rw_flags,
                info_type,
                field_indices,
                class_name,
                display_name,
                binary_path,
                superclass_idx,
            });
        }
        Ok((fields, classes))
    }

    fn decode_extra_autorelease_counts(pgi: &plist::Dictionary) -> HashMap<u64, u32> {
        let mut out = HashMap::new();
        let Some(raw) = pgi
            .get("srcAddressToExtraAutoreleaseCountDict")
            .and_then(|v| v.as_data())
        else {
            return out;
        };
        let Ok(inner) = MemGraph::decompress_blob(raw, "srcAddressToExtraAutoreleaseCountDict")
        else {
            return out;
        };
        let Ok(ka) = Value::from_reader(Cursor::new(&inner)) else {
            return out;
        };
        let Some(objs) = ka
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
        else {
            return out;
        };
        let Some(buf) = objs
            .iter()
            .filter_map(|item| {
                item.as_dictionary()
                    .and_then(|d| d.get("NS.data"))
                    .and_then(|v| v.as_data())
            })
            .find(|b| b.len() >= 16)
        else {
            return out;
        };
        let Ok(mut d) = SimpleDeserializer::new(buf) else {
            return out;
        };
        let Ok(count) = d.u32() else {
            return out;
        };
        for _ in 0..count {
            let (Ok(addr), Ok(val)) = (d.u64(), d.u32()) else {
                break;
            };
            out.insert(addr, val);
        }
        out
    }

    fn decode_backtraces(pgi: &plist::Dictionary) -> Vec<ThreadBacktrace> {
        let Some(raw) = pgi.get("backtraces").and_then(|v| v.as_data()) else {
            return Vec::new();
        };
        let Ok(inner) = MemGraph::decompress_blob(raw, "backtraces") else {
            return Vec::new();
        };
        let Ok(ka) = Value::from_reader(Cursor::new(&inner)) else {
            return Vec::new();
        };
        let Some(objs) = ka
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
        else {
            return Vec::new();
        };
        let Some(root_arr) = objs
            .get(1)
            .and_then(|v| v.as_dictionary())
            .and_then(|d| d.get("NS.objects"))
            .and_then(|v| v.as_array())
        else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(root_arr.len());
        for uid_val in root_arr {
            let Some(uid) = uid_val.as_uid().map(|u| u.get() as usize) else {
                continue;
            };
            let Some(dict) = objs.get(uid).and_then(|v| v.as_dictionary()) else {
                continue;
            };
            let thread = dict
                .get("thread")
                .and_then(|v| v.as_unsigned_integer())
                .unwrap_or(0) as u32;
            let len = dict
                .get("length")
                .and_then(|v| v.as_unsigned_integer())
                .unwrap_or(0) as usize;
            let dq = dict
                .get("dispatch_queue_serial_num")
                .and_then(|v| v.as_unsigned_integer())
                .unwrap_or(0);
            let mut frames = Vec::with_capacity(len);
            if let Some(fbytes) = dict.get("frames").and_then(|v| v.as_data()) {
                for chunk in fbytes.chunks_exact(8).take(len) {
                    frames.push(u64::from_le_bytes(chunk.try_into().unwrap()));
                }
            }
            out.push(ThreadBacktrace {
                thread,
                dispatch_queue_serial_num: dq,
                frames,
            });
        }
        out
    }

    #[inline]
    pub fn node_namespace_size(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn active_node_count(&self) -> usize {
        self.dead_nodes.iter().filter(|&&d| !d).count()
    }

    #[inline]
    pub fn is_node_dead(&self, idx: usize) -> bool {
        self.dead_nodes.get(idx).copied().unwrap_or(true)
    }

    pub fn class_info_for_node(&self, idx: usize) -> Option<&RichClassInfo> {
        let node = self.nodes.get(idx)?;
        if node.node_type != 1 {
            return None;
        }
        let cls_idx = (node.type_and_size >> 41) as usize;
        cls_idx.checked_sub(1).and_then(|i| self.classes.get(i))
    }

    pub fn class_display_or_raw<'a>(&self, cls: &'a RichClassInfo) -> &'a str {
        if self.show_raw_class_names {
            &cls.class_name
        } else {
            cls.display_name()
        }
    }

    pub fn region_str(&self, id: u32) -> &str {
        if id == u32::MAX || (id as usize) >= self.region_strings.len() {
            return "";
        }
        let start = id as usize;
        let end = self.region_strings[start..]
            .iter()
            .position(|&b| b == 0)
            .map(|p| start + p)
            .unwrap_or(self.region_strings.len());
        std::str::from_utf8(&self.region_strings[start..end]).unwrap_or("")
    }

    pub fn region_type(&self, r: &VmRegion) -> &str {
        self.region_str(r.type_string_id)
    }

    pub fn region_path(&self, r: &VmRegion) -> &str {
        self.region_str(r.path_string_id)
    }

    pub fn is_dyld_shared_cache_range(&self, start: u64, size: u64) -> bool {
        if self.dyld_shared_cache_end <= self.dyld_shared_cache_base {
            return false;
        }
        let lo = start.max(self.dyld_shared_cache_base);
        let hi = start.saturating_add(size).min(self.dyld_shared_cache_end);
        hi > lo
    }

    /// Exact port of `-[VMUProcessObjectGraph vmuVMRegionForAddress:]` (`0x1cf89b748`),
    /// skipping submap entries during binary search.
    pub fn vmu_vm_region_for_address(&self, addr: u64) -> Option<(usize, &VmRegion)> {
        let count = self.regions.len();
        if count == 0 {
            return None;
        }
        let mut base = 0usize;
        let mut len = count;
        let mut cur_scan = 0usize;
        while len > 0 {
            let mut mid = base + (len >> 1);
            if mid >= count {
                if cur_scan == count - 1 {
                    return None;
                }
                mid -= 1;
            }
            let half = len >> 1;
            cur_scan = mid;
            while cur_scan < count {
                let is_sub = self.regions[cur_scan].is_submap();
                cur_scan += 1;
                if !is_sub {
                    break;
                }
            }
            let real_idx = cur_scan - 1;
            if self.regions[real_idx].is_submap() {
                len = half;
                cur_scan = mid;
                continue;
            }
            let r = &self.regions[real_idx];
            if addr.wrapping_sub(r.start) < r.size {
                return Some((real_idx, r));
            }
            if addr < r.start {
                len = half;
            } else {
                base = cur_scan;
                len = len.saturating_sub(half + 1);
            }
            cur_scan = mid;
        }
        None
    }

    pub fn vmu_vm_region_for_node(&self, node: usize) -> Option<(usize, &VmRegion)> {
        let nd = self.nodes.get(node)?;
        self.vmu_vm_region_for_address(nd.address)
    }

    /// Exact port of `+[VMUVMRegionIdentifier descriptionForRange:inSortedRegions:options:]`
    /// (`0x1cf87bdf8`).
    pub fn description_for_range(&self, addr: u64, len: u64, options: u64) -> String {
        let mut out = String::new();
        let end = addr.saturating_add(len);
        for (i, r) in self.regions.iter().enumerate() {
            let r_end = r.start.saturating_add(r.size);
            let lo = addr.max(r.start);
            let hi = end.min(r_end);
            if hi > lo || (len == 0 && addr == r.start && (r.size == 0 || end == r.start)) {
                if r.is_submap() && i + 1 < self.regions.len() && self.regions[i + 1].start == r.start {
                    continue;
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&r.description_with_options(
                    self.region_type(r),
                    self.region_path(r),
                    options,
                ));
            }
            if r.start >= end {
                break;
            }
        }
        out
    }

    pub fn reference_info(&self, edge_name: u32) -> ReferenceInfo {
        const SHIFT_TABLE: [u32; 4] = [2, 7, 11, 14];
        let Some(&raw) = self.reference_details.get(edge_name as usize) else {
            return ReferenceInfo::default();
        };
        if (raw & 0x8000_0000) == 0 {
            let shift = SHIFT_TABLE[((raw >> 24) & 3) as usize];
            let low24 = raw & 0x00ff_ffff;
            let src_offset = ((low24 >> shift) << 2) as u64;
            let dst_offset = (low24 & ((1u32 << shift) - 1)) as u64;
            let scan_type = (raw >> 26) & 0x1f;
            ReferenceInfo {
                src_offset,
                scan_type,
                dst_offset,
            }
        } else {
            let idx = (raw & 0x7fff_ffff) as usize;
            let base = idx * 16;
            if base + 16 > self.reference_details_large.len() {
                return ReferenceInfo::default();
            }
            let q0 = u64::from_le_bytes(
                self.reference_details_large[base..base + 8].try_into().unwrap(),
            );
            let q1 = u64::from_le_bytes(
                self.reference_details_large[base + 8..base + 16].try_into().unwrap(),
            );
            ReferenceInfo {
                src_offset: q0 & 0x00ff_ffff_ffff_ffff,
                scan_type: (q0 >> 56) as u32,
                dst_offset: q1 & 0x00ff_ffff_ffff_ffff,
            }
        }
    }

    pub fn label_for_node(&self, node: usize) -> Option<&str> {
        if (self.object_content_level_for_labels & !1) != 2 {
            return None;
        }
        self.node_labels.get(node).and_then(|o| o.as_deref())
    }

    pub fn short_label_for_node(&self, node: usize) -> Option<String> {
        self.label_for_node(node)
            .map(crate::format::shorten_string)
    }

    /// Exact port of `regionSymbolNameForAddress:` + `regionSymbolRangeContainingAddress:`.
    pub fn region_symbol_lookup(&self, addr: u64) -> Option<(u64, u64, &str)> {
        self.region_symbol_ranges
            .lookup(addr)
            .or_else(|| self.signature.as_ref().and_then(|s| s.resolve_range(addr)))
            .or_else(|| self.derived_class_symbol_ranges.lookup(addr))
    }

    pub fn region_symbol_name_for_address(&self, addr: u64) -> Option<&str> {
        self.region_symbol_lookup(addr).map(|(_, _, s)| s)
    }

    pub fn range_for_symbol_name_in_region(&self, name: &str, r: &VmRegion) -> Option<(u64, u64)> {
        let end = r.start.saturating_add(r.size);
        if let Some(ref sig) = self.signature {
            if let Some(found) = sig.find_symbol_in_range(name, r.start, end) {
                return Some(found);
            }
        }
        if let Some((loc, len)) = self
            .region_symbol_ranges
            .range_for_string_starting_at(name, r.start)
        {
            if loc < end {
                return Some((loc, len));
            }
        }
        None
    }

    /// Exact port of `-[VMUProcessObjectGraph _descriptionForRegionAddress:withOffset:showSegment:]`
    /// (`0x1cf89b410`).
    pub fn description_for_region_address(
        &self,
        region_addr: u64,
        offset: u64,
        show_segment: bool,
    ) -> String {
        let target = region_addr.wrapping_add(offset);
        let sec = self.binary_section_ranges.lookup(target);
        let sym = self.region_symbol_lookup(target);
        let plus_off = match sym {
            Some((sym_start, _, _)) if target > sym_start => {
                format!(" + {}", target - sym_start)
            }
            _ => String::new(),
        };
        if let Some((sec_start, _, sec_name)) = sec {
            if let Some((_, _, sym_name)) = sym {
                if show_segment {
                    format!("{sec_name}: '{sym_name}'{plus_off}")
                } else {
                    format!("{sym_name}{plus_off}")
                }
            } else {
                let sec_disp = if !show_segment {
                    match sec_name.find(' ') {
                        Some(pos) if pos > 0 => &sec_name[pos + 1..],
                        _ => sec_name,
                    }
                } else {
                    sec_name
                };
                format!("{sec_disp} + {}", target.wrapping_sub(sec_start))
            }
        } else if let Some((sym_start, _, sym_name)) = sym {
            if sym_name == "<PTHREAD_T>" {
                if target <= sym_start {
                    return String::new();
                }
                let rel = target - sym_start;
                let first_tls = self.pthread_first_tls.unwrap_or(0);
                let last_tls = self.pthread_last_tls.unwrap_or(0);
                if target >= sym_start.saturating_add(first_tls)
                    && target <= sym_start.saturating_add(last_tls)
                {
                    let slot = (target - sym_start.saturating_add(first_tls))
                        / (self.pointer_size as u64);
                    format!("thread-specific-data key {slot}")
                } else if Some(rel) == self.pthread_start_arg {
                    "pthread start routine argument".to_string()
                } else {
                    format!("pthread_t structure {:+4}", rel as i64)
                }
            } else {
                format!("{sym_name}{plus_off}")
            }
        } else {
            let prefix = if show_segment { "region " } else { "" };
            format!("{prefix}+ {offset}")
        }
    }

    /// Exact port of `-[VMUProcessObjectGraph shortNodeDescription:]` (`0x1cf89b928`).
    pub fn short_node_description(&self, node: usize) -> Option<String> {
        let nd = self.nodes.get(node)?;
        if nd.node_type == 1 {
            if let Some(cls) = self.class_info_for_node(node) {
                return Some(self.class_display_or_raw(cls).to_string());
            }
            return Some(format!("malloc<{}>", nd.size));
        }
        if node_type_is_vm_region(nd.node_type) {
            let inner = if let Some((_, r)) = self.vmu_vm_region_for_node(node) {
                let path = self.region_path(r);
                let ty = self.region_type(r);
                if path.starts_with('/') {
                    let base = path.rsplit('/').next().unwrap_or(path);
                    format!("{base} {ty}")
                } else if r.is_stack() {
                    format!("Stack {path}")
                } else {
                    ty.to_string()
                }
            } else {
                "Unknown".to_string()
            };
            return Some(format!("VM: {inner}"));
        }
        if nd.node_type == 3 {
            return Some("Kernel".to_string());
        }
        if nd.node_type == 4 {
            let tname = self
                .thread_name_ranges
                .string_for_address(nd.address)
                .unwrap_or("");
            return Some(format!("Thread {}  {tname}", nd.address));
        }
        None
    }

    /// Exact port of `-[VMUProcessObjectGraph nodeDescription:withOffset:showLabel:]`
    /// (`0x1cf89bc78`).
    pub fn node_description_full(
        &self,
        node: usize,
        offset: u64,
        show_label: bool,
    ) -> Option<String> {
        let nd = self.nodes.get(node)?;
        if nd.node_type == 1 {
            let mut base = if let Some(cls) = self.class_info_for_node(node) {
                let cname = self.class_display_or_raw(cls);
                if nd.size == 0 {
                    format!("<{cname}>")
                } else {
                    format!("<{cname} {:#x}> [{}]", nd.address, nd.size)
                }
            } else {
                format!("{:#x} [{}]", nd.address, nd.size)
            };
            if show_label {
                if let Some(lbl) = self.short_label_for_node(node) {
                    base.push_str("  ");
                    base.push_str(&lbl);
                }
            }
            return Some(base);
        }
        if node_type_is_vm_region(nd.node_type) {
            let desc = self.description_for_range(nd.address.wrapping_add(offset), 1, 0x201);
            return Some(format!("VM: {desc}"));
        }
        if nd.node_type == 3 {
            return Some("Kernel Pointers Into User Space".to_string());
        }
        if nd.node_type == 4 {
            let tname = self
                .thread_name_ranges
                .string_for_address(nd.address)
                .unwrap_or("");
            return Some(format!("Thread {}  {tname}", nd.address));
        }
        None
    }

    pub fn node_description(&self, node: usize) -> Option<String> {
        self.node_description_full(node, 0, true)
    }

    /// Exact port of `-[VMUProcessObjectGraph nodeDescription:withDestinationNode:referenceInfo:]`
    /// (`0x1cf89bf58`).
    pub fn node_description_with_dest(
        &self,
        node: usize,
        dst_node: usize,
        ref_info: ReferenceInfo,
    ) -> Option<String> {
        let nd = self.nodes.get(node)?;
        let prefix = if node_type_is_vm_region(nd.node_type) {
            let desc = self.description_for_range(
                nd.address.wrapping_add(ref_info.src_offset),
                1,
                0x2001,
            );
            let trimmed = desc.strip_prefix("__DATA ").unwrap_or(&desc);
            format!("Region {trimmed}")
        } else {
            self.node_description(node)?
        };
        let detailed = self.detailed_node_offset_description(ref_info, node, dst_node, 0)?;
        let mut out = format!("{prefix} {detailed}");
        if ref_info.dst_offset != 0 {
            out.push_str(&format!(" --> offset {}", ref_info.dst_offset));
        }
        Some(out)
    }

    /// Exact port of `-[VMUProcessObjectGraph nodeOffsetDescription:withSourceNode:destinationNode:]`
    /// (`0x1cf89c138`).
    pub fn node_offset_description(
        &self,
        ref_info: ReferenceInfo,
        src_node: usize,
        dst_node: usize,
    ) -> Option<String> {
        let nd = self.nodes.get(src_node)?;
        if nd.node_type == 3 {
            return Some(String::new());
        }
        if nd.node_type == 4 {
            let idx = ref_info.src_offset / (self.pointer_size as u64);
            return Some(format!("${}", register_name_for_index(idx)));
        }
        if node_type_is_vm_region(nd.node_type) {
            return Some(self.description_for_region_address(
                nd.address,
                ref_info.src_offset,
                false,
            ));
        }
        if let Some(cls) = self.class_info_for_node(src_node) {
            if let Some(f) =
                cls.field_at_or_before_offset(ref_info.src_offset as u32, &self.classes, &self.fields)
            {
                if !f.ivar_name.is_empty() {
                    return Some(f.full_ivar_name_at_offset(
                        (ref_info.src_offset as u32).saturating_sub(f.offset),
                        &self.fields,
                    ));
                }
            }
            if ref_info.src_offset < cls.instance_size as u64 {
                let dst_has_block_var = self
                    .class_info_for_node(dst_node)
                    .map(|dc| dc.class_name.contains("BlockVariable"))
                    .unwrap_or(false);
                return Some(
                    if dst_has_block_var {
                        "__block [capture]"
                    } else {
                        "[capture]"
                    }
                    .to_string(),
                );
            }
        }
        Some(format!("+{} bytes", ref_info.src_offset))
    }

    /// Exact port of `-[VMUProcessObjectGraph _detailedNodeOffsetDescription:withSourceNode:destinationNode:alignmentSpacing:]`
    /// (`0x1cf89c3a4`).
    pub fn detailed_node_offset_description(
        &self,
        ref_info: ReferenceInfo,
        src_node: usize,
        dst_node: usize,
        alignment_spacing: u32,
    ) -> Option<String> {
        let nd = self.nodes.get(src_node)?;
        if nd.node_type == 3 {
            return Some(String::new());
        }
        if nd.node_type == 4 {
            let idx = ref_info.src_offset / (self.pointer_size as u64);
            return Some(format!("${}", register_name_for_index(idx)));
        }
        let mut s = String::with_capacity(128);
        let mut ivar_part = String::new();
        if node_type_is_vm_region(nd.node_type) {
            s.push_str(&self.description_for_region_address(
                nd.address,
                ref_info.src_offset,
                true,
            ));
        } else {
            let kw = scan_type_keyword_description(ref_info.scan_type);
            let sp = if kw.is_empty() { "" } else { " " };
            s.push_str(&format!("{:+6}: {kw}{sp}", ref_info.src_offset as i64));
            if let Some(cls) = self.class_info_for_node(src_node) {
                if let Some(f) = cls.field_at_or_before_offset(
                    ref_info.src_offset as u32,
                    &self.classes,
                    &self.fields,
                ) {
                    if !f.ivar_name.is_empty() {
                        ivar_part = f.full_ivar_name_at_offset(
                            (ref_info.src_offset as u32).saturating_sub(f.offset),
                            &self.fields,
                        );
                    }
                }
                if ivar_part.is_empty() && ref_info.src_offset < cls.instance_size as u64 {
                    let dst_has_block_var = self
                        .class_info_for_node(dst_node)
                        .map(|dc| dc.class_name.contains("BlockVariable"))
                        .unwrap_or(false);
                    ivar_part = if dst_has_block_var {
                        "__block [capture]".to_string()
                    } else {
                        "[capture]".to_string()
                    };
                }
            }
        }
        let addr_val = nd.address.wrapping_add(ref_info.src_offset);
        let addr_str = if addr_val == 0 {
            "0".to_string()
        } else {
            format!("0x{addr_val:x}")
        };
        let cur_len = s.encode_utf16().count() as u32
            + ivar_part.encode_utf16().count() as u32
            + addr_str.len() as u32;
        let pad = if alignment_spacing > cur_len {
            (alignment_spacing - cur_len) as usize
        } else {
            1usize
        };
        s.push_str(&ivar_part);
        for _ in 0..pad {
            s.push(' ');
        }
        s.push_str(&addr_str);
        Some(s)
    }

    /// Exact port of `-[VMUProcessObjectGraph referenceDescription:withSourceNode:destinationNode:alignmentSpacing:]`
    /// (`0x1cf89c73c`).
    pub fn reference_description(
        &self,
        ref_info: ReferenceInfo,
        src_node: usize,
        dst_node: usize,
        alignment_spacing: u32,
    ) -> Option<String> {
        if src_node >= self.nodes.len() || dst_node >= self.nodes.len() {
            return None;
        }
        let left =
            self.detailed_node_offset_description(ref_info, src_node, dst_node, alignment_spacing)?;
        let right_base = self.node_description(dst_node)?;
        let right = if ref_info.dst_offset != 0 {
            format!("{} bytes into {right_base}", ref_info.dst_offset)
        } else {
            right_base
        };
        Some(format!("{left} --> {right}"))
    }

    #[inline]
    pub fn node_is_autorelease_pool_content_page(&self, u: usize) -> bool {
        if self.is_node_dead(u) {
            return false;
        }
        let Some(nd) = self.nodes.get(u) else {
            return false;
        };
        nd.node_type == 1
            && self
                .class_info_for_node(u)
                .map(|c| c.class_name == "@autoreleasepool content")
                .unwrap_or(false)
    }

    /// Exact port of `-[VMUObjectGraph nodeForAddress:]` (`0x1cf8be258`).
    pub fn node_for_address(&self, addr: u64) -> Option<usize> {
        let mut len = self.nodes.len();
        while len > 0 {
            let idx = len - 1;
            let details_addr = if self.is_node_dead(idx) {
                0
            } else {
                self.nodes[idx].address
            };
            if details_addr != 0 {
                break;
            }
            len -= 1;
        }
        if len == 0 {
            return None;
        }
        let mut base = 0usize;
        let mut count = len;
        while count != 0 {
            let mid = base + (count >> 1);
            let details_addr = if self.is_node_dead(mid) {
                0
            } else {
                self.nodes[mid].address
            };
            if addr == details_addr {
                return Some(mid);
            }
            let half = count >> 1;
            if addr < details_addr {
                count = half;
            } else {
                base = mid + 1;
                count = count - half - 1;
            }
        }
        None
    }

    pub fn inverted_graph(&self) -> MutableGraph {
        let mut inv_edges = Vec::with_capacity(self.edges.len());
        for &(ename, src, dst) in &self.edges {
            if !self.is_node_dead(src as usize) && !self.is_node_dead(dst as usize) {
                inv_edges.push((ename, dst, src));
            }
        }
        let mut g = MutableGraph {
            node_namespace_size: self.nodes.len(),
            dead_nodes: self.dead_nodes.clone(),
            edges: inv_edges,
            adj_offsets: Vec::new(),
            adj_valid: false,
        };
        g.ensure_adjacency();
        g
    }

    /// Exact port of `-[VMUProcessObjectGraph markReachableNodesFromRoots:inMap:options:]`
    /// (`0x1cf89ce28`).
    pub fn mark_reachable_nodes(&self, roots: &[bool], options: u32) -> Vec<bool> {
        let n = self.nodes.len();
        let mut visited = vec![false; n];
        let mut stack = Vec::with_capacity(n);
        for (u, &is_r) in roots.iter().enumerate().take(n) {
            if is_r && !self.is_node_dead(u) && !visited[u] {
                visited[u] = true;
                stack.push(u as u32);
            }
        }
        let mut first_pass = true;
        loop {
            while let Some(u_u32) = stack.pop() {
                let u = u_u32 as usize;
                let is_pool_page =
                    (options & 2) != 0 && self.node_is_autorelease_pool_content_page(u);
                for &(ename, _, dst_u32) in self.edges_of_node(u) {
                    let dst = dst_u32 as usize;
                    if dst >= n || self.is_node_dead(dst) || visited[dst] {
                        continue;
                    }
                    let ri = self.reference_info(ename);
                    if !is_owning_reference(ri.scan_type) {
                        continue;
                    }
                    if is_pool_page && !self.node_is_autorelease_pool_content_page(dst) {
                        continue;
                    }
                    visited[dst] = true;
                    stack.push(dst_u32);
                }
            }
            if !first_pass {
                break;
            }
            first_pass = false;
            let include_vm = (options & 1) != 0;
            for v in 0..n {
                if visited[v] || self.is_node_dead(v) {
                    continue;
                }
                let nd = &self.nodes[v];
                let mark_extra = (!include_vm && node_type_is_vm_region(nd.node_type))
                    || nd.type_and_size == 0x1000_0000_0000_0000;
                if mark_extra {
                    visited[v] = true;
                    stack.push(v as u32);
                }
            }
            if stack.is_empty() {
                break;
            }
        }
        visited
    }
}

/// Mutable graph clone matching `VMUDirectedGraph` (`swap_remove` + `_adjustAdjacencyMap` +
/// `removeMarkedNodes:` + `removeMarkedEdges:` + `removeWeakEdges` + `buildReversePostOrderWithRoots:`).
#[derive(Clone)]
pub struct MutableGraph {
    pub node_namespace_size: usize,
    pub dead_nodes: Vec<bool>,
    pub edges: Vec<(u32, u32, u32)>, // (edge_name, src, dst)
    pub adj_offsets: Vec<usize>,
    pub adj_valid: bool,
}

impl MutableGraph {
    pub fn from_process_graph(pg: &ProcessObjectGraph) -> Self {
        let mut g = Self {
            node_namespace_size: pg.nodes.len(),
            dead_nodes: pg.dead_nodes.clone(),
            edges: pg.edges.clone(),
            adj_offsets: Vec::new(),
            adj_valid: false,
        };
        g.ensure_adjacency();
        g
    }

    pub fn ensure_adjacency(&mut self) {
        if self.adj_valid {
            return;
        }
        let n = self.node_namespace_size;
        let mut counts = vec![0usize; n];
        for &(_, src, _) in &self.edges {
            if (src as usize) < n {
                counts[src as usize] += 1;
            }
        }
        let mut end_offsets = vec![0usize; n];
        let mut sum = 0usize;
        for i in 0..n {
            sum += counts[i];
            end_offsets[i] = sum;
        }
        let mut sorted = vec![(0u32, 0u32, 0u32); sum];
        let mut cursor = end_offsets.clone();
        for &(ename, src, dst) in self.edges.iter().rev() {
            if (src as usize) < n {
                cursor[src as usize] -= 1;
                sorted[cursor[src as usize]] = (ename, src, dst);
            }
        }
        self.edges = sorted;
        let mut offsets = Vec::with_capacity(n + 1);
        offsets.push(0);
        offsets.extend_from_slice(&end_offsets);
        self.adj_offsets = offsets;
        self.adj_valid = true;
    }

    pub fn edges_of_node(&self, u: usize) -> &[(u32, u32, u32)] {
        debug_assert!(self.adj_valid);
        if u >= self.node_namespace_size {
            return &[];
        }
        let start = self.adj_offsets[u];
        let end = self.adj_offsets[u + 1];
        &self.edges[start..end]
    }

    pub fn inverted_graph(&self) -> Self {
        let mut inv_edges = Vec::with_capacity(self.edges.len());
        for &(ename, src, dst) in &self.edges {
            if !self.dead_nodes.get(src as usize).copied().unwrap_or(true)
                && !self.dead_nodes.get(dst as usize).copied().unwrap_or(true)
            {
                inv_edges.push((ename, dst, src));
            }
        }
        let mut g = Self {
            node_namespace_size: self.node_namespace_size,
            dead_nodes: self.dead_nodes.clone(),
            edges: inv_edges,
            adj_offsets: Vec::new(),
            adj_valid: false,
        };
        g.ensure_adjacency();
        g
    }

    fn remove_edges_where<F: FnMut(u32, u32, u32) -> bool>(&mut self, mut pred: F) {
        let mut i = 0usize;
        while i < self.edges.len() {
            let (ename, src, dst) = self.edges[i];
            if pred(ename, src, dst) {
                let last = self.edges.len() - 1;
                self.edges.swap(i, last);
                self.edges.pop();
            } else {
                i += 1;
            }
        }
        self.adj_valid = false;
    }

    pub fn remove_marked_nodes(&mut self, marked: &[bool]) {
        self.remove_edges_where(|_, src, dst| {
            marked.get(src as usize).copied().unwrap_or(false)
                || marked.get(dst as usize).copied().unwrap_or(false)
        });
        for (i, &m) in marked.iter().enumerate().take(self.dead_nodes.len()) {
            if m {
                self.dead_nodes[i] = true;
            }
        }
    }

    pub fn remove_marked_edges(&mut self, marked_edges: &[bool]) {
        self.remove_edges_where(|ename, _, _| {
            marked_edges.get(ename as usize).copied().unwrap_or(false)
        });
    }

    /// Exact port of `-[VMUProcessObjectGraph removeWeakEdges]` (`0x1cf89d6e4`):
    /// keeps ONLY edges where `(scan_type == 1 || scan_type == 2) && dst_offset == 0`.
    pub fn remove_weak_edges(&mut self, pg: &ProcessObjectGraph) {
        self.ensure_adjacency();
        let max_ename = self.edges.iter().map(|e| e.0 as usize).max().unwrap_or(0) + 1;
        let mut mark = vec![false; max_ename];
        for &(ename, _, _) in &self.edges {
            let ri = pg.reference_info(ename);
            let keep = (ri.scan_type == 1 || ri.scan_type == 2) && ri.dst_offset == 0;
            if !keep {
                mark[ename as usize] = true;
            }
        }
        self.remove_marked_edges(&mark);
    }

    /// Exact port of `-[VMUGraphEnumerator buildReversePostOrderWithRoots:]` (`0x1cf8501e0`).
    /// Note that `buildReversePostOrderWithRoots:` uses an explicit stack (`stack_a`),
    /// popping `u`, marking `u` visited, pushing `u` to `out`, and pushing all outgoing
    /// neighbors of `u` (in `enumerateEdgesOfNode:` order) onto `stack_a`!
    pub fn build_reverse_post_order_with_roots(&mut self, roots: &[bool]) -> Vec<u32> {
        self.ensure_adjacency();
        let n = self.node_namespace_size;
        let mut visited = vec![false; n];
        let mut stack = Vec::with_capacity(self.edges.len().max(1));
        let mut out = Vec::with_capacity(n);
        for (root, &is_r) in roots.iter().enumerate().take(n) {
            if !is_r {
                continue;
            }
            stack.push(root as u32);
            while let Some(u) = stack.pop() {
                let ui = u as usize;
                if ui < n {
                    if visited[ui] {
                        continue;
                    }
                    visited[ui] = true;
                }
                out.push(u);
                for &(_, _, dst) in self.edges_of_node(ui) {
                    stack.push(dst);
                }
            }
        }
        out
    }
}

/// Exact pure-Rust port of `VMUClassPatternMatcher` (`0x1cf83cc3c..0x1cf83d71c`).
pub struct ClassPatternMatcher {
    classes_regex: Option<regex::Regex>,
    vm_regions_regex: Option<regex::Regex>,
    matching_kind_of_class: bool,
    pattern_matches_non_objects: bool,
    alloc_size_lower: u64,
    alloc_size_upper: u64,
    memoized: HashMap<usize, bool>,
}

impl ClassPatternMatcher {
    pub fn new(pattern: &str, arg_name: &str, matching_kind_of_class: bool) -> Result<Self, String> {
        let first_ch = pattern.chars().next();
        let valid_start = first_ch
            .map(|c| c.is_alphabetic() || matches!(c, '_' | '.' | '(' | '[' | '@'))
            .unwrap_or(false);
        if !valid_start {
            return Err(format!(
                "error in {arg_name} <classes> pattern '{pattern}' - cannot match the start of a class name"
            ));
        }

        let mut cls_pat = pattern.to_string();
        let mut lower = 0u64;
        let mut upper = 0u64;
        if pattern.ends_with(']') {
            let Some(open_pos) = pattern.rfind('[') else {
                return Err(format!(
                    "error in {arg_name} <classes> pattern '{pattern}' - no starting bracket [: "
                ));
            };
            let size_part = &pattern[open_pos..];
            let prefix_part = &pattern[..open_pos];
            let (lo, hi) = Self::parse_malloc_size_pattern(size_part)?;
            lower = lo;
            upper = hi;
            cls_pat = if open_pos == 0 {
                ".*".to_string()
            } else {
                prefix_part.to_string()
            };
        }

        if cls_pat == "malloc" || cls_pat == "non-object" {
            return Ok(Self {
                classes_regex: None,
                vm_regions_regex: None,
                matching_kind_of_class,
                pattern_matches_non_objects: true,
                alloc_size_lower: lower,
                alloc_size_upper: upper,
                memoized: HashMap::new(),
            });
        }

        let compile_full = |p: &str| -> Result<regex::Regex, regex::Error> {
            let anchored = format!("\\A(?:{p})\\z");
            regex::RegexBuilder::new(&anchored)
                .dot_matches_new_line(true)
                .build()
        };

        let classes_regex = compile_full(&cls_pat)
            .map_err(|e| format!("error in {arg_name} <classes> pattern '{cls_pat}': {e}"))?;

        let mut vm_pat = if cls_pat.starts_with("VM:")
            || cls_pat.starts_with("Region")
            || cls_pat.starts_with("Thread")
            || cls_pat.starts_with(".*")
        {
            cls_pat.clone()
        } else {
            format!(".*{cls_pat}")
        };
        if !vm_pat.ends_with(".*") {
            vm_pat.push_str(".*");
        }
        let vm_regions_regex = compile_full(&vm_pat)
            .map_err(|e| format!("error in  <region-description> pattern '{vm_pat}': {e}"))?;

        Ok(Self {
            classes_regex: Some(classes_regex),
            vm_regions_regex: Some(vm_regions_regex),
            matching_kind_of_class,
            pattern_matches_non_objects: false,
            alloc_size_lower: lower,
            alloc_size_upper: upper,
            memoized: HashMap::new(),
        })
    }

    fn parse_size_bound(s: &str) -> Option<(u64, &str)> {
        let digits_end = s
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(s.len());
        if digits_end == 0 {
            return None;
        }
        let mut val: u64 = s[..digits_end].parse().ok()?;
        let mut rest = &s[digits_end..];
        if let Some(first) = rest.as_bytes().first().copied() {
            match first & 0xdf {
                b'K' => {
                    val <<= 10;
                    rest = &rest[1..];
                }
                b'M' => {
                    val <<= 20;
                    rest = &rest[1..];
                }
                _ => {}
            }
        }
        Some((val, rest))
    }

    fn parse_malloc_size_pattern(size_pat: &str) -> Result<(u64, u64), String> {
        let default_err = || {
            format!(
                "malloc size pattern '{size_pat}' was not of expected format '[size]' or '[lowerSizeBound-upperSizeBound]'"
            )
        };
        let Some(mut rest) = size_pat.strip_prefix('[') else {
            return Err(default_err());
        };
        let mut has_lower = false;
        let mut lower = 0u64;
        if rest.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
            let Some((lo, r)) = Self::parse_size_bound(rest) else {
                return Err(default_err());
            };
            lower = lo;
            rest = r;
            has_lower = true;
        }
        let mut is_range = false;
        let mut has_upper = false;
        let upper: u64;
        if let Some(after_dash) = rest.strip_prefix('-') {
            is_range = true;
            rest = after_dash;
            if rest.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
                let Some((hi, r)) = Self::parse_size_bound(rest) else {
                    return Err(default_err());
                };
                rest = r;
                has_upper = true;
                if hi < 16 {
                    if rest == "]" {
                        return Err(format!(
                            "error in malloc size pattern '{size_pat}':  if upper bound of size is given, it must be 16 or more"
                        ));
                    }
                    return Err(default_err());
                }
                if hi < lower {
                    if rest == "]" {
                        return Err(format!(
                            "error in malloc size pattern '{size_pat}': lower bound of size ({lower}) should be <= upper bound of size ({hi})"
                        ));
                    }
                    return Err(default_err());
                }
                upper = hi;
            } else {
                upper = u64::MAX;
            }
        } else if let Some(after_plus) = rest.strip_prefix('+') {
            is_range = true;
            rest = after_plus;
            upper = u64::MAX;
        } else {
            upper = lower;
        }
        if rest != "]" || !(has_lower || has_upper) {
            return Err(default_err());
        }
        if !is_range {
            if lower < 16 {
                return Err(format!(
                    "error in malloc size pattern '{size_pat}':  size must be 16 or more"
                ));
            }
            if (lower & 0xf) != 0 {
                return Err(format!(
                    "error in malloc size pattern '{size_pat}':  size must be a multiple of 16, or a range like '[lowerSizeBound-upperSizeBound]'"
                ));
            }
        }
        Ok((lower, upper))
    }

    fn matches_class_idx(&mut self, cls_idx: usize, classes: &[RichClassInfo]) -> bool {
        if let Some(&cached) = self.memoized.get(&cls_idx) {
            return cached;
        }
        let Some(cls) = classes.get(cls_idx) else {
            return false;
        };
        let Some(re) = &self.classes_regex else {
            self.memoized.insert(cls_idx, false);
            return false;
        };
        let mut matched = re.is_match(&cls.class_name);
        if !matched {
            let disp = cls.display_name();
            if disp != cls.class_name && re.is_match(disp) {
                matched = true;
            }
        }
        if !matched && self.matching_kind_of_class {
            if let Some(sup_idx) = cls.superclass_idx.checked_sub(1) {
                matched = self.matches_class_idx(sup_idx as usize, classes);
            }
        }
        self.memoized.insert(cls_idx, matched);
        matched
    }

    pub fn matches_node(
        &mut self,
        pg: &ProcessObjectGraph,
        node_idx: usize,
        node_desc: Option<&str>,
    ) -> bool {
        let Some(nd) = pg.nodes.get(node_idx) else {
            return false;
        };
        let type_ok = if nd.node_type == 1 {
            let cls_idx = (nd.type_and_size >> 41) as usize;
            if let Some(ci) = cls_idx.checked_sub(1) {
                self.matches_class_idx(ci, &pg.classes)
            } else if self.pattern_matches_non_objects {
                true
            } else if let Some(re) = &self.classes_regex {
                re.is_match("malloc")
            } else {
                false
            }
        } else if let (Some(desc), Some(re)) = (node_desc, &self.vm_regions_regex) {
            re.is_match(desc)
        } else {
            false
        };
        if !type_ok {
            return false;
        }
        if self.alloc_size_lower != 0 || self.alloc_size_upper != 0 {
            if nd.size < self.alloc_size_lower || nd.size > self.alloc_size_upper {
                return false;
            }
        }
        true
    }
}

