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

use crate::nodes::{self, Node};
use crate::regions::{self, VmRegion};
use anyhow::{anyhow, Context, Result};
use flate2::read::GzDecoder;
use plist::Value;
use std::collections::HashSet;
use std::io::{Cursor, Read};

pub struct MemGraph {
    plist: Value,
}

#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub offset: u32,
    pub size: u32,
    pub scan_type: u32,
    pub flags: u32,
    pub destination: u32,
    pub name: String,
    pub type_encoding: String,
    pub sub_fields: Vec<FieldInfo>,
}

/// One `VMUClassInfoMap` class record (`1`-based class index in node metadata).
#[derive(Debug, Clone)]
pub struct ClassInfo {
    pub record_id: u64,
    pub instance_size: u32,
    pub ro_flags: u32,
    pub type_code: u32,
    pub class_name: String,
    pub display_name: Option<String>,
    pub binary_path: Option<String>,
    pub superclass_index: u32,
    pub is_derived_from_stack_backtrace: bool,
    pub fields: Vec<FieldInfo>,
}

impl ClassInfo {
    /// `-[VMUClassInfo typeName]`: infoType → census label.
    pub fn type_name(&self) -> &'static str {
        match self.type_code {
            0 => "",
            1 | 0x8000_0000 => "ObjC",
            2 => "C++",
            4 => "CFType",
            8 | 0x40 => "Swift",
            0x10 => "C",
            0x80 => "OSObj",
            _ => "<unknown>",
        }
    }

    /// `-[VMUClassInfo displayName]`: `_displayName` if present, else `_remoteClassName`.
    pub fn display(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.class_name)
    }

    /// `-[VMUClassInfo binaryName]`: `lastPathComponent` of `_remoteBinaryPath`,
    /// or `"<unknown>"` when `_remoteBinaryPath` is nil.
    pub fn binary_name(&self) -> &str {
        let Some(bp) = self.binary_path.as_deref() else {
            return "<unknown>";
        };
        let trimmed = bp.trim_end_matches('/');
        if trimmed.is_empty() && bp.starts_with('/') {
            return "/";
        }
        trimmed.rsplit('/').next().unwrap_or("")
    }

    pub fn binary_path_or_unknown(&self) -> &str {
        self.binary_path.as_deref().unwrap_or("<unknown>")
    }

    /// `-[VMUClassInfo isARR]`: bit 7 of `_ro_flags`.
    pub fn is_arr(&self) -> bool {
        (self.ro_flags & 0x80) != 0
    }

    /// `-[VMUClassInfo hasSpecificLayout]`.
    pub fn has_specific_layout(&self, infos: &[ClassInfo]) -> bool {
        let mut cur = Some(self);
        let mut guard = 0usize;
        while let Some(c) = cur {
            if c.type_code == 0x8000_0000 || c.class_name == "NSBlock" {
                return true;
            }
            guard += 1;
            if guard > 64 || c.superclass_index == 0 {
                break;
            }
            cur = infos.get(c.superclass_index as usize - 1);
        }
        false
    }

    /// `-[VMUClassInfo isEqual:]`: compares `_remoteIsa` when either is non-zero,
    /// otherwise `(_defaultScanType / infoType, _remoteClassName, _remoteBinaryPath)`.
    pub fn vmu_equals(&self, other: &ClassInfo) -> bool {
        if (self.record_id | other.record_id) != 0 {
            self.record_id == other.record_id
        } else {
            let bp_eq = match (&self.binary_path, &other.binary_path) {
                (None, None) => true,
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
            self.type_code == other.type_code && self.class_name == other.class_name && bp_eq
        }
    }
}

impl MemGraph {
    #[cfg(test)]
    pub fn open(path: &std::path::Path) -> Result<MemGraph> {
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
        Ok(MemGraph { plist })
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

    pub fn node_count(&self) -> usize {
        self.plist
            .as_dictionary()
            .and_then(|d| d.get("nodeNamespaceSize"))
            .and_then(|v| v.as_unsigned_integer())
            .unwrap_or(0) as usize
    }

    /// Optional `deadNodes` bitmap in the directed graph root dictionary.
    pub fn dead_nodes(&self) -> Vec<bool> {
        let count = self.node_count();
        let mut out = vec![false; count];
        let Some(raw) = self
            .plist
            .as_dictionary()
            .and_then(|d| d.get("deadNodes"))
            .and_then(|v| v.as_data())
        else {
            return out;
        };
        let Ok(bytes) = Self::decompress_blob(raw, "deadNodes")
            .or_else(|_| Ok::<Vec<u8>, anyhow::Error>(raw.to_vec()))
        else {
            return out;
        };
        if bytes.len() < 4 {
            return out;
        }
        let bit_count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let limit = count.min(bit_count);
        for i in 0..limit {
            if let Some(&b) = bytes.get(4 + (i >> 3)) {
                if (b >> (i & 7)) & 1 != 0 {
                    out[i] = true;
                }
            }
        }
        out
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

    /// Decode `processGraphInfo.nodeLabels` (`VMUNodeToStringMap`).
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

    pub fn process_pid(&self) -> u64 {
        self.process_graph_info()
            .ok()
            .and_then(|p| p.get("pid"))
            .and_then(|v| {
                v.as_unsigned_integer()
                    .or_else(|| v.as_signed_integer().map(|n| n as u64))
            })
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

    /// Decode `details.objectGraphInfo.archivedClassInfos` (`VMUClassInfoMap::initWithCoder:`)
    /// via `VMUSimpleDeserializer`, supporting all serializer/classMap versions.
    pub fn class_infos(&self) -> Result<Vec<ClassInfo>> {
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

        fn resolve<'a>(objects: &'a [Value], val: &'a Value) -> Option<&'a Value> {
            match val {
                Value::Uid(u) => objects.get(u.get() as usize),
                other => Some(other),
            }
        }
        let as_u64 = |val: &Value| -> Option<u64> {
            let v = resolve(objects, val)?;
            v.as_unsigned_integer()
                .or_else(|| v.as_signed_integer().map(|n| n as u64))
        };

        let root = objects
            .get(1)
            .and_then(|v| v.as_dictionary())
            .ok_or_else(|| anyhow!("archivedClassInfos missing root object"))?;

        let map_ver = root
            .get("classMapVersion")
            .and_then(as_u64)
            .unwrap_or(3) as u32;

        // Decode `classInfosDerivedFromStackBacktraces` (`NSIndexSet`, 0-based into `_orderedClassInfos`).
        let mut derived_set: HashSet<u32> = HashSet::new();
        if let Some(set_dict) = root
            .get("classInfosDerivedFromStackBacktraces")
            .and_then(|v| resolve(objects, v))
            .and_then(|v| v.as_dictionary())
        {
            let range_count = set_dict
                .get("NSRangeCount")
                .and_then(as_u64)
                .unwrap_or(1) as usize;
            if range_count == 1 {
                let loc = set_dict.get("NSLocation").and_then(as_u64).unwrap_or(0) as u32;
                let len = set_dict.get("NSLength").and_then(as_u64).unwrap_or(0) as u32;
                for idx in loc..loc.saturating_add(len) {
                    derived_set.insert(idx);
                }
            } else if range_count > 1 {
                if let Some(bytes) = set_dict
                    .get("NSRangeData")
                    .and_then(|v| resolve(objects, v))
                    .and_then(|v| {
                        v.as_data().or_else(|| {
                            v.as_dictionary()
                                .and_then(|d| d.get("NS.data"))
                                .and_then(|d| resolve(objects, d))
                                .and_then(|d| d.as_data())
                        })
                    })
                {
                    let mut p = 0usize;
                    let read_uleb = |p: &mut usize| -> Option<u64> {
                        let mut val = 0u64;
                        let mut shift = 0u32;
                        loop {
                            let b = *bytes.get(*p)?;
                            *p += 1;
                            val |= ((b & 0x7f) as u64) << shift;
                            if b & 0x80 == 0 {
                                return Some(val);
                            }
                            shift += 7;
                            if shift >= 64 {
                                return None;
                            }
                        }
                    };
                    for _ in 0..range_count {
                        let Some(loc) = read_uleb(&mut p) else { break };
                        let Some(len) = read_uleb(&mut p) else { break };
                        let loc = loc as u32;
                        let len = len as u32;
                        for idx in loc..loc.saturating_add(len) {
                            derived_set.insert(idx);
                        }
                    }
                }
            }
        }

        let buf = root
            .get("simpleSerializerData")
            .and_then(|v| resolve(objects, v))
            .and_then(|v| {
                v.as_data().or_else(|| {
                    v.as_dictionary()
                        .and_then(|d| d.get("NS.data"))
                        .and_then(|d| resolve(objects, d))
                        .and_then(|d| d.as_data())
                })
            })
            .or_else(|| {
                objects
                    .iter()
                    .filter_map(|item| {
                        item.as_dictionary()
                            .and_then(|d| d.get("NS.data"))
                            .and_then(|v| resolve(objects, v))
                            .and_then(|v| v.as_data())
                    })
                    .find(|bytes| bytes.len() >= 16)
            })
            .ok_or_else(|| anyhow!("archivedClassInfos missing serializer data"))?;

        if buf.len() < 16 {
            return Err(anyhow!("archivedClassInfos serializer header truncated"));
        }
        let fields_at = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        let strings_at = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
        let strings_end = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]])
            .min(buf.len() as u32) as usize;
        if fields_at > strings_at || strings_at > strings_end {
            return Err(anyhow!("archivedClassInfos serializer bounds invalid"));
        }
        let strings = &buf[strings_at..strings_end];

        let mut cursor = fields_at;
        let d32 = |cur: &mut usize| -> Result<u32> {
            if *cur + 4 > strings_at {
                return Err(anyhow!("archivedClassInfos field stream truncated"));
            }
            let v = u32::from_le_bytes([buf[*cur], buf[*cur + 1], buf[*cur + 2], buf[*cur + 3]]);
            *cur += 4;
            Ok(v)
        };
        let string_by_id = |id: u32| -> Option<String> {
            if id == u32::MAX || (id as usize) >= strings.len() {
                return None;
            }
            let start = id as usize;
            let end = strings[start..]
                .iter()
                .position(|&b| b == 0)
                .map(|p| start + p)
                .unwrap_or(strings.len());
            Some(String::from_utf8_lossy(&strings[start..end]).into_owned())
        };

        let field_count = if map_ver != 2 { d32(&mut cursor)? as usize } else { 0 };
        let class_count = d32(&mut cursor)? as usize;
        let class_ver = d32(&mut cursor)?;

        struct RawField {
            offset: u32,
            size: u32,
            scan_type: u32,
            flags: u32,
            destination: u32,
            name: String,
            type_encoding: String,
            subs: Vec<u32>,
        }

        let mut raw_fields = Vec::with_capacity(field_count);
        for _ in 0..field_count {
            let offset = d32(&mut cursor)?;
            let size = d32(&mut cursor)?;
            let scan_type = d32(&mut cursor)?;
            let flags = d32(&mut cursor)?;
            let _scannable_size = d32(&mut cursor)?;
            let _stride = if class_ver >= 4 { d32(&mut cursor)? } else { 0 };
            let destination = d32(&mut cursor)?;
            let name_id = d32(&mut cursor)?;
            let type_id = d32(&mut cursor)?;
            let subs = if class_ver >= 4 {
                let sub_cnt = d32(&mut cursor)? as usize;
                let mut v = Vec::with_capacity(sub_cnt);
                for _ in 0..sub_cnt {
                    v.push(d32(&mut cursor)?);
                }
                v
            } else {
                Vec::new()
            };
            raw_fields.push(RawField {
                offset,
                size,
                scan_type,
                flags,
                destination,
                name: string_by_id(name_id).unwrap_or_default(),
                type_encoding: string_by_id(type_id).unwrap_or_default(),
                subs,
            });
        }

        fn build_field(idx1: usize, raw: &[RawField], depth: usize) -> Option<FieldInfo> {
            if idx1 == 0 || idx1 > raw.len() || depth > 16 {
                return None;
            }
            let r = &raw[idx1 - 1];
            let sub_fields = r
                .subs
                .iter()
                .filter_map(|&s| build_field(s as usize, raw, depth + 1))
                .collect();
            Some(FieldInfo {
                offset: r.offset,
                size: r.size,
                scan_type: r.scan_type,
                flags: r.flags,
                destination: r.destination,
                name: r.name.clone(),
                type_encoding: r.type_encoding.clone(),
                sub_fields,
            })
        }

        let mut field_table: Vec<Option<FieldInfo>> = Vec::with_capacity(field_count);
        for idx1 in 1..=field_count {
            field_table.push(build_field(idx1, &raw_fields, 0));
        }

        let mut classes = Vec::with_capacity(class_count);
        for idx1 in 1..=class_count {
            let hi = d32(&mut cursor)? as u64;
            let lo = d32(&mut cursor)? as u64;
            let record_id = (hi << 32) | lo;
            let _pointer_size = d32(&mut cursor)?;
            let ivar_count = d32(&mut cursor)? as usize;
            let superclass_offset = d32(&mut cursor)?;
            let mut instance_size = d32(&mut cursor)?;
            let ro_flags = d32(&mut cursor)?;
            let _rw_flags = d32(&mut cursor)?;
            let type_code = d32(&mut cursor)?;

            let mut fields = Vec::with_capacity(ivar_count);
            if class_ver >= 4 {
                for _ in 0..ivar_count {
                    let fi = d32(&mut cursor)? as usize;
                    if let Some(Some(f)) = field_table.get(fi.wrapping_sub(1)) {
                        fields.push(f.clone());
                    }
                }
            } else if class_ver == 3 {
                for _ in 0..ivar_count {
                    let offset = d32(&mut cursor)?;
                    let size = d32(&mut cursor)?;
                    let scan_type = d32(&mut cursor)?;
                    let flags = d32(&mut cursor)?;
                    let _scannable_size = d32(&mut cursor)?;
                    let destination = d32(&mut cursor)?;
                    let name_id = d32(&mut cursor)?;
                    let type_id = d32(&mut cursor)?;
                    fields.push(FieldInfo {
                        offset,
                        size,
                        scan_type,
                        flags,
                        destination,
                        name: string_by_id(name_id).unwrap_or_default(),
                        type_encoding: string_by_id(type_id).unwrap_or_default(),
                        sub_fields: Vec::new(),
                    });
                }
            } else {
                instance_size = instance_size.max(superclass_offset);
                let _strong_layout = d32(&mut cursor)?;
                let _weak_layout = d32(&mut cursor)?;
                for _ in 0..ivar_count {
                    let offset = d32(&mut cursor)?;
                    let size = d32(&mut cursor)?;
                    let name_id = d32(&mut cursor)?;
                    let type_id = d32(&mut cursor)?;
                    fields.push(FieldInfo {
                        offset,
                        size,
                        scan_type: 1,
                        flags: 0,
                        destination: 0,
                        name: string_by_id(name_id).unwrap_or_default(),
                        type_encoding: string_by_id(type_id).unwrap_or_default(),
                        sub_fields: Vec::new(),
                    });
                }
            }

            let name_id = d32(&mut cursor)?;
            let display_id = if class_ver >= 3 {
                Some(d32(&mut cursor)?)
            } else {
                None
            };
            let binary_id = d32(&mut cursor)?;
            let superclass_index = d32(&mut cursor)?;

            classes.push(ClassInfo {
                record_id,
                instance_size,
                ro_flags,
                type_code,
                class_name: string_by_id(name_id).unwrap_or_default(),
                display_name: display_id.and_then(string_by_id),
                binary_path: string_by_id(binary_id),
                superclass_index,
                is_derived_from_stack_backtrace: derived_set.contains(&((idx1 - 1) as u32)),
                fields,
            });
        }

        Ok(classes)
    }

    /// Decode the complete node table (`details.objectGraphInfo.objectDetails`).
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixture_path(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/memgraph")
            .join(name)
    }

    #[test]
    fn fixtures_decode_nodes_regions_and_class_infos() {
        for (file, expected_nodes, expected_derived) in [
            ("first.memgraph", 119_399usize, 445usize),
            ("second.memgraph", 41_609usize, 22usize),
            ("third.memgraph", 41_611usize, 22usize),
        ] {
            let graph = MemGraph::open(&fixture_path(file)).unwrap();
            let nodes = graph.node_table().unwrap();
            assert_eq!(nodes.len(), expected_nodes, "{file} node count");
            let regions = graph.regions().unwrap();
            assert!(!regions.is_empty(), "{file} regions non-empty");
            let infos = graph.class_infos().unwrap();
            let derived = infos
                .iter()
                .filter(|c| c.is_derived_from_stack_backtrace)
                .count();
            assert_eq!(derived, expected_derived, "{file} derived count");
        }
    }

    #[test]
    fn second_memgraph_class_fields_decode_cleanly() {
        let graph = MemGraph::open(&fixture_path("second.memgraph")).unwrap();
        let infos = graph.class_infos().unwrap();
        let cfdata = infos
            .iter()
            .find(|c| c.class_name == "__NSCFData")
            .expect("__NSCFData present in second.memgraph");
        assert_eq!(cfdata.display(), "CFData");
        assert_eq!(cfdata.instance_size, 48);
        assert!(!cfdata.fields.is_empty());
        let bytes_field = cfdata
            .fields
            .iter()
            .find(|f| f.name == "_bytes")
            .expect("_bytes ivar decoded");
        assert!(bytes_field.destination > 0);
        let dest = &infos[bytes_field.destination as usize - 1];
        assert_eq!(dest.class_name, "__NSCFData (Bytes Storage)");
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
}
