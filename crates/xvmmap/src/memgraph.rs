#![cfg_attr(test, allow(dead_code))]

//! memgraph container access (P0→P1).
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

#[cfg(test)]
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
#[cfg(test)]
use std::collections::HashMap;
use std::path::Path;

#[cfg(test)]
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
    #[cfg_attr(not(test), allow(dead_code))]
    disk_logs: Vec<u8>,
    loaded_symbols: Option<xsym::LoadedSymbols>,
}

/// One `VMUClassInfoMap` class record: the content-label parts for the nodes
/// whose metadata bits point at it.
#[cfg(test)]
pub struct ClassInfo {
    pub record_id: u64,
    pub class_name: String,
    pub display_name: Option<String>,
    pub binary_path: String,
    pub type_code: u32,
}

#[cfg(test)]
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

/// Deserializer for `VMUSimpleSerializer` binary blobs (`[0, fields_off, strings_off, end_off]`).
struct SimpleDeserializer<'a> {
    fields: &'a [u8],
    strings: &'a [u8],
    pos: usize,
}

impl<'a> SimpleDeserializer<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        if data.len() < 16 {
            return Err(anyhow!("VMUSimpleDeserializer buffer too short"));
        }
        let fields_at = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        let strings_at = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
        let end_at = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
        if fields_at > strings_at || strings_at > end_at || end_at > data.len() {
            return Err(anyhow!("VMUSimpleDeserializer header bounds invalid"));
        }
        Ok(Self {
            fields: &data[fields_at..strings_at],
            strings: &data[strings_at..end_at],
            pos: 0,
        })
    }

    fn next_u32(&mut self) -> Result<u32> {
        if self.pos + 4 > self.fields.len() {
            return Err(anyhow!("VMUSimpleDeserializer field underflow"));
        }
        let v = u32::from_le_bytes(self.fields[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    /// `-[VMUSimpleDeserializer deserialize64WithError:]` reads high u32 first, then low u32.
    fn next_u64(&mut self) -> Result<u64> {
        let hi = self.next_u32()? as u64;
        let lo = self.next_u32()? as u64;
        Ok((hi << 32) | lo)
    }

    fn next_string(&mut self) -> Result<String> {
        let sid = self.next_u32()?;
        if sid == u32::MAX {
            return Ok(String::new());
        }
        let start = sid as usize;
        if start >= self.strings.len() {
            return Err(anyhow!("VMUSimpleDeserializer string offset out of bounds"));
        }
        let end = self.strings[start..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| start + n)
            .unwrap_or(self.strings.len());
        Ok(String::from_utf8_lossy(&self.strings[start..end]).into_owned())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VmRegionRangeInfo {
    pub address: u64,
    pub size: u64,
    pub stack_id: u32,
    pub user_tag: u32,
}

impl VmRegionRangeInfo {
    #[inline]
    pub fn end(&self) -> u64 {
        self.address.saturating_add(self.size)
    }
}

pub struct VmRegionTracker {
    infos: Vec<VmRegionRangeInfo>,
}

impl VmRegionTracker {
    pub fn from_archived_blob(raw: &[u8]) -> Result<Self> {
        let bytes = MemGraph::unwrap_payload(raw)?;
        let data = extract_simple_serializer_data(&bytes)?;
        let mut d = SimpleDeserializer::new(&data)?;
        let count = d.next_u32()? as usize;
        let mut infos = Vec::with_capacity(count);
        for _ in 0..count {
            let address = d.next_u64()?;
            let size = d.next_u64()?;
            let stack_id = d.next_u32()?;
            let user_tag = d.next_u32()?;
            infos.push(VmRegionRangeInfo {
                address,
                size,
                stack_id,
                user_tag,
            });
        }
        Ok(Self { infos })
    }

    /// `-[VMUVMRegionTracker _regionIndexForAddress:]`: returns index of entry containing
    /// `address`, else the insertion index (first entry with `entry.address > address`).
    fn region_index_for_address(&self, address: u64) -> usize {
        let idx = self.infos.partition_point(|info| info.address <= address);
        if idx > 0 {
            let prev = &self.infos[idx - 1];
            if address >= prev.address && address - prev.address < prev.size {
                return idx - 1;
            }
        }
        idx
    }

    /// `-[VMUVMRegionTracker vmRegionRangeInfoForRange:]`: looks up `_regionIndexForAddress(start)`
    /// and returns it if it contains or intersects `(start, size)`.
    pub fn range_info_for_range(&self, start: u64, size: u64) -> Option<VmRegionRangeInfo> {
        let idx = self.region_index_for_address(start);
        let info = *self.infos.get(idx)?;
        let info_end = info.end();
        let req_end = start.saturating_add(size);
        let contains = start >= info.address && req_end <= info_end;
        let inter_lo = start.max(info.address);
        let inter_hi = req_end.min(info_end);
        let intersects = inter_hi > inter_lo;
        (contains || intersects).then_some(info)
    }
}

pub struct RangeToStringMap {
    ranges: Vec<(u64, u64, usize)>,
    strings: Vec<String>,
}

impl RangeToStringMap {
    pub fn from_archived_blob(raw: &[u8]) -> Result<Self> {
        let bytes = MemGraph::unwrap_payload(raw)?;
        let data = extract_simple_serializer_data(&bytes)?;
        let mut d = SimpleDeserializer::new(&data)?;
        let range_count = d.next_u32()? as usize;
        let mut ranges = Vec::with_capacity(range_count);
        for _ in 0..range_count {
            let addr = d.next_u64()?;
            let len = d.next_u64()?;
            let sid = d.next_u32()? as usize;
            ranges.push((addr, len, sid));
        }
        ranges.sort_by_key(|r| r.0);
        let string_count = d.next_u32()? as usize;
        let mut strings = Vec::with_capacity(string_count);
        for _ in 0..string_count {
            strings.push(d.next_string()?);
        }
        Ok(Self { ranges, strings })
    }

    pub fn lookup(&self, address: u64) -> Option<(u64, u64, &str)> {
        let idx = self.ranges.partition_point(|r| r.0 <= address);
        if idx == 0 {
            return None;
        }
        let (start, len, sid) = self.ranges[idx - 1];
        if address - start < len {
            let s = self.strings.get(sid)?.as_str();
            Some((start, len, s))
        } else {
            None
        }
    }

    /// `-[VMUGraphStackLogReader sourceFileNameAndLineNumberForPCaddress:fullPath:NO]`
    pub fn source_file_and_line(&self, address: u64) -> Option<String> {
        let (_, _, raw) = self.lookup(address)?;
        let mut parts = raw.split(':');
        let _dir_idx = parts.next()?;
        let file_idx: usize = parts.next()?.parse().ok()?;
        let line_num = parts.next()?;
        let file_name = self.strings.get(file_idx)?;
        Some(format!("{file_name}:{line_num}"))
    }
}

fn extract_simple_serializer_data(ka_bytes: &[u8]) -> Result<Vec<u8>> {
    let ka = Value::from_reader(Cursor::new(ka_bytes))
        .map_err(|e| anyhow!("nested keyed archive plist: {e}"))?;
    let objects = ka
        .as_dictionary()
        .and_then(|d| d.get("$objects"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("nested keyed archive missing $objects"))?;
    let root = objects
        .get(1)
        .and_then(|v| v.as_dictionary())
        .ok_or_else(|| anyhow!("nested keyed archive missing root"))?;
    let version = root
        .get("classVersion")
        .and_then(|v| v.as_uid())
        .and_then(|u| objects.get(u.get() as usize))
        .and_then(|v| v.as_unsigned_integer().or_else(|| v.as_signed_integer().map(|n| n as u64)))
        .or_else(|| root.get("classVersion").and_then(|v| v.as_unsigned_integer()))
        .unwrap_or(0);
    if version != 1 {
        return Err(anyhow!("unsupported nested classVersion {version}"));
    }
    let uid = root
        .get("simpleSerializerData")
        .and_then(|v| v.as_uid())
        .ok_or_else(|| anyhow!("nested archive missing simpleSerializerData"))?;
    let obj = objects
        .get(uid.get() as usize)
        .ok_or_else(|| anyhow!("simpleSerializerData uid out of bounds"))?;
    if let Some(d) = obj.as_data() {
        return Ok(d.to_vec());
    }
    obj.as_dictionary()
        .and_then(|d| d.get("NS.data"))
        .and_then(|v| v.as_data())
        .map(|d| d.to_vec())
        .ok_or_else(|| anyhow!("simpleSerializerData missing NS.data"))
}

/// The unwrapped MSL stack-log reader: the archived buffers and parsed lookup tables.
pub struct StackLogReader {
    /// u32 per node: uniquing-table stack ID (0xffffffff = none).
    #[cfg_attr(not(test), allow(dead_code))]
    pub node_to_stack_id: Vec<u32>,
    /// Raw backtrace-uniquing table bytes.
    pub uniquing_table: Vec<u8>,
    pub uniquing_table_flags: u64,
    pub is_original_uniquing_table: bool,
    pub coldest_frame_is_not_thread_id: bool,
    pub vm_region_tracker: Option<VmRegionTracker>,
    pub function_name_ranges: Option<RangeToStringMap>,
    pub source_info_ranges: Option<RangeToStringMap>,
    #[cfg(test)]
    pub missing_records: u64,
    #[cfg(test)]
    pub has_msl_records_count: bool,
}

impl StackLogReader {
    /// `-[VMUGraphStackLogReader getFramesForStackID:stackFramesBuffer:]`:
    /// walks the uniquing table up to 512 frames (hottest frame first).
    pub fn get_frames_for_stack_id(&self, stack_id: u32) -> Vec<u64> {
        if stack_id >= 0xffff_fffe {
            return Vec::new();
        }
        let stride = if !self.is_original_uniquing_table && (self.uniquing_table_flags & 2) != 0 {
            24usize
        } else {
            16usize
        };
        let mut frames = Vec::new();
        let mut cur = stack_id;
        while cur != u32::MAX && frames.len() < 512 {
            let Some(off) = (cur as usize).checked_mul(stride) else {
                break;
            };
            if off + 12 > self.uniquing_table.len() {
                break;
            }
            let pc = u64::from_le_bytes(self.uniquing_table[off..off + 8].try_into().unwrap());
            let parent =
                u32::from_le_bytes(self.uniquing_table[off + 8..off + 12].try_into().unwrap());
            if pc == 0 && parent == 0 {
                break;
            }
            frames.push(pc);
            cur = parent;
        }
        frames
    }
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

    pub fn has_external_symbols(&self) -> bool {
        self.loaded_symbols.is_some()
    }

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
        let loaded = xsym::load_symbols_for_owners(&sources, &needed)?;
        self.loaded_symbols = Some(loaded);
        Ok(())
    }

    /// Appended `DISKLOGS` record stream from the memgraph container.
    #[cfg(test)]
    pub fn disk_logs(&self) -> &[u8] {
        &self.disk_logs
    }

    /// Number of 32-byte disk-log records after the 38-byte DISKLOGS header.
    #[cfg(test)]
    pub fn disk_record_count(&self) -> usize {
        self.disk_logs.len().saturating_sub(38) / 32
    }

    /// True when the graph records an `mslRecordsCount` (lite history).
    #[cfg(test)]
    pub fn has_msl_records_count(&self) -> bool {
        self.stack_log_reader()
            .map(|r| r.has_msl_records_count)
            .unwrap_or(false)
    }

    /// `findHighWaterMark` from the reconstructed source.
    #[cfg(test)]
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
    #[cfg(test)]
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
    pub fn vm_page_size(&self) -> u64 {
        self.process_graph_info()
            .ok()
            .and_then(|p| p.get("vmPageSize"))
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(16384)
    }

    pub fn dyld_shared_cache_range(&self) -> (u64, u64) {
        let Ok(p) = self.process_graph_info() else {
            return (0, 0);
        };
        let base = p
            .get("dyldSharedCacheBase")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0);
        let len = p
            .get("dyldSharedCacheLength")
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0);
        (base, len)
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

        let mut is_original_uniquing_table = false;
        let uniquing_table = if let Some(ut_raw) = field("originalUniquingTableContents") {
            is_original_uniquing_table = true;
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

        let coldest_frame_is_not_thread_id = root
            .get("coldestFrameIsNotThreadId")
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);
        let vm_region_tracker = field("vmRegionTracker")
            .and_then(|raw| VmRegionTracker::from_archived_blob(&raw).ok());
        let function_name_ranges = field("functionNameRanges")
            .and_then(|raw| RangeToStringMap::from_archived_blob(&raw).ok());
        let source_info_ranges = field("sourceInfoRanges")
            .and_then(|raw| RangeToStringMap::from_archived_blob(&raw).ok());

        #[cfg(test)]
        let missing_records = {
            let full_stack = field("nodeToMSLPayloadTable").is_some();
            let declared = int("mslRecordsCount").unwrap_or(0);
            let present = node_to_stack_id.iter().filter(|&&s| s != u32::MAX).count() as u64;
            let disk_records = self.disk_record_count() as u64;
            if full_stack && declared > present && disk_records < declared {
                declared - present
            } else {
                0
            }
        };

        Ok(StackLogReader {
            node_to_stack_id,
            uniquing_table_flags: int("backtraceUniquingTableFlags").unwrap_or(0),
            is_original_uniquing_table,
            coldest_frame_is_not_thread_id,
            vm_region_tracker,
            function_name_ranges,
            source_info_ranges,
            #[cfg(test)]
            missing_records,
            #[cfg(test)]
            has_msl_records_count: root.get("mslRecordsCount").is_some(),
            uniquing_table,
        })
    }

    /// Binary-image table: the archived "Binary Images:" footer text
    /// (NSKeyedArchiver wrapping a single NSString).
    #[cfg(test)]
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

    fn raw_signature(&self) -> Result<crate::signature::Signature> {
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
    pub fn signature(&self) -> Result<crate::signature::Signature> {
        let mut sig = match self.raw_signature() {
            Ok(s) => s,
            Err(_) if self.loaded_symbols.is_some() => Signature::default(),
            Err(e) => return Err(e),
        };
        if let Some(loaded) = &self.loaded_symbols {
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

    /// Decode `processGraphInfo.nodeLabels` (`VMUNodeToStringMap`).
    ///
    /// Serializer layout:
    /// `[reserved][entries_at][strings_at][end]`, then entry count,
    /// `(node, one-based label index)` pairs, string count, string offsets,
    /// and the NUL-terminated string pool.
    #[cfg(test)]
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
    pub fn shows_phys_footprint(&self) -> bool {
        self.process_graph_info().ok()
            .and_then(|p| p.get("showsPhysFootprint"))
            .and_then(|v| v.as_boolean())
            .unwrap_or(false)
    }

    pub fn process_name(&self) -> String {
        self.process_graph_info().ok()
            .and_then(|p| p.get("processName"))
            .and_then(|v| v.as_string())
            .unwrap_or("")
            .to_string()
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

    /// Number of class infos flagged `isDerivedFromStackBacktrace` in the
    /// archived classInfoMap (NSIndexSet `classInfosDerivedFromStackBacktraces`).
    #[cfg(test)]
    pub fn derived_class_count(&self) -> Result<u64> {
        let info = self.object_graph_info()?;
        let raw = info
            .get("archivedClassInfos")
            .and_then(|v| v.as_data())
            .ok_or_else(|| anyhow!("memgraph missing objectGraphInfo.archivedClassInfos"))?;
        let stream = Self::decompress_blob(raw, "archivedClassInfos")?;
        let plist = plist::Value::from_reader(Cursor::new(&stream[..]))
            .map_err(|e| anyhow!("archivedClassInfos plist: {e}"))?;
        let objects = plist
            .as_dictionary()
            .and_then(|d| d.get("$objects"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("archivedClassInfos missing $objects"))?;
        for item in objects {
            let Some(d) = item.as_dictionary() else { continue };
            let Some(uid) = d.get("classInfosDerivedFromStackBacktraces") else { continue };
            let Some(uid) = uid.as_uid() else { continue };
            let Some(set) = objects.get(uid.get() as usize).and_then(|v| v.as_dictionary()) else {
                continue;
            };
            let count = set
                .get("NSRangeCount")
                .and_then(|v| v.as_unsigned_integer())
                .unwrap_or(1);
            let length = set
                .get("NSLength")
                .and_then(|v| v.as_unsigned_integer())
                .unwrap_or(0);
            return Ok(length.saturating_mul(count));
        }
        Ok(0)
    }

    #[cfg(test)]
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
    #[cfg(test)]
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
    #[cfg(test)]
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
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../first.memgraph");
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
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../first.memgraph");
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
