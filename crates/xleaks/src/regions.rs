//! VM region table (`details.processGraphInfo.regionData`).
#![allow(dead_code)]
//!
//! `regionData` is a 16-byte-header + gzip blob whose payload is exactly
//! `regionCount * 128` bytes.  Each record is `_VMUVMRegionData`, mapped by
//! `-[VMUVMRegion initWithVMRegionData:encodedVersion:simpleSerializer:error:]`:
//!
//! ```text
//!   0x00 u64 range start          0x08 u64 size
//!   0x10 u32 zone index           0x18 u32
//!   0x1c u32 user tag / string    0x20 u32 string id
//!   0x24 u32                      0x28 u32
//!   0x2c u64                      0x34 u64
//!   0x38 u8, 0x39 u8, 0x40 u32, 0x44 u8 flags
//!   0x48 u64 resident             0x50 u64
//!   0x58 u64 swapped_out_size     0x60 u64 dirty_size
//!   0x68 u64 purgable_vol_size    0x70 u64, 0x78 u64
//! ```
//!
//! The call tree charges a VM region as
//! `dirty_size + swapped_out_size - purgable_vol_size` (the original's
//! "dirty + swapped/compressed - purgableVolatile"), unless `-virtual` is
//! used.  The no-stack footer omits regions whose charged size is zero.

use anyhow::{anyhow, Result};

pub const RECORD_SIZE: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmRegion {
    pub start: u64,
    pub size: u64,
    pub zone_index: u32,
    /// `VMURangeToStringMap` string id for the region type label
    /// (`"Activity Tracing"`, `"mapped file"`, …); resolved through the
    /// `regionDataSerializerCompressed` string pool.
    pub type_string_id: u32,
    pub path_string_id: u32,
    pub raw_prot: u32,
    pub max_prot: u32,
    pub user_tag: u32,
    pub purgeable: u32,
    pub object_id: u64,
    pub external_pager: u8,
    pub share_mode: u8,
    pub flags: u8,
    pub is_exclave: u8,
    pub exclave_flags: u32,
    pub resident_size: u64,
    pub shared_now_private_size: u64,
    pub swapped_out_size: u64,
    pub dirty_size: u64,
    pub purgable_vol_size: u64,
    pub purgable_non_vol_size: u64,
    pub purgable_empty_size: u64,
}

#[allow(dead_code)]
impl VmRegion {
    /// Size charged by the call tree (`-virtual` off): `-[VMUVMRegion dirtyLength]`.
    pub fn charged_size(&self) -> u64 {
        self.dirty_size
            .saturating_add(self.swapped_out_size)
            .saturating_sub(self.purgable_vol_size)
    }

    pub fn contains(&self, address: u64) -> bool {
        self.start <= address && address < self.start.saturating_add(self.size)
    }

    pub fn is_submap(&self) -> bool {
        (self.flags & 0x1) != 0
    }

    pub fn is_root_region(&self) -> bool {
        (self.flags & 0x6) != 0 || self.is_stack()
    }

    pub fn is_stack(&self) -> bool {
        let expected = if self.is_exclave != 0 { 12 } else { 30 };
        self.user_tag == expected
    }

    pub fn is_mapped_file(&self) -> bool {
        self.is_exclave == 0 && self.external_pager != 0
    }

    pub fn is_io_surface(&self) -> bool {
        self.is_exclave == 0 && self.user_tag == 0x58
    }

    pub fn is_owned_unmapped_memory(&self) -> bool {
        self.is_exclave == 0 && self.user_tag == u32::MAX
    }

    pub fn is_kernel_page_table_memory(&self) -> bool {
        self.is_exclave == 0 && self.user_tag == u32::MAX - 1
    }

    pub fn is_sanitizer(&self) -> bool {
        self.is_exclave == 0 && self.user_tag == 99
    }

    pub fn is_unshared_pmap(&self) -> bool {
        self.is_exclave == 0 && self.user_tag == 35
    }

    pub fn is_analysis_tool_region(&self) -> bool {
        self.is_exclave == 0 && self.user_tag == 10
    }

    pub fn is_malloc_heap_related(&self) -> bool {
        if self.is_exclave == 1 {
            if ((self.exclave_flags >> 16) & 1) != 0 {
                return true;
            }
            return self.user_tag == 13;
        }
        matches!(
            self.user_tag,
            1 | 2 | 3 | 4 | 6 | 7 | 8 | 9 | 11 | 12 | 13 | 99
        )
    }

    pub fn is_readonly_and_clean(&self) -> bool {
        if (self.raw_prot & 2) != 0 {
            return false;
        }
        if (self.max_prot & 2) != 0 {
            return self.share_mode != 2;
        }
        true
    }

    /// Exact port of `-[VMUVMRegion descriptionWithOptions:maximumLength:memorySizeDivisor:hasFractionalPageSizes:]`
    /// (`0x1cf8ae5c4`) for options used by `leaks` (`0x201`, `0x2000`, `0x1`, etc.).
    pub fn description_with_options(
        &self,
        type_str_raw: &str,
        path_str_raw: &str,
        options: u64,
    ) -> String {
        fn prot_str(p: u32) -> &'static str {
            match p & 7 {
                0 => "---",
                1 => "r--",
                2 => "-w-",
                3 => "rw-",
                4 => "--x",
                5 => "r-x",
                6 => "-wx",
                _ => "rwx",
            }
        }
        fn share_mode_name(sm: u8) -> &'static str {
            match sm {
                1 => "COW",
                2 => "PRV",
                3 => "NUL",
                4 => "ALI",
                5 => "SHM",
                6 => "ZER",
                7 => "S/A",
                _ => "   ",
            }
        }
        fn purge_char(p: u32) -> char {
            match p {
                0 => 'N',
                1 => 'V',
                2 => 'E',
                3 => 'X',
                _ => '?',
            }
        }
        fn fmt_hex_sharp(v: u64) -> String {
            if v == 0 {
                "0".to_string()
            } else {
                format!("0x{v:x}")
            }
        }

        let mut path = if path_str_raw.is_empty() {
            String::new()
        } else if (options & 0x2) != 0 {
            path_str_raw.rsplit('/').next().unwrap_or(path_str_raw).to_string()
        } else {
            path_str_raw.to_string()
        };

        if !path_str_raw.is_empty() && (options & 0x8_0000) != 0 {
            const ABBREVS: &[(&str, &str)] = &[
                ("/System/Library/Frameworks/", "/S/L/F/"),
                ("/System/Library/PrivateFrameworks/", "/S/L/PF/"),
                ("/System/Library/", "/S/L/"),
                ("/usr/lib/system/", "/u/l/s/"),
                ("/usr/lib/", "/u/l/"),
                ("/private/var/mobile/", "~mobile/"),
            ];
            for &(prefix, repl) in ABBREVS {
                if let Some(rest) = path.strip_prefix(prefix) {
                    path = format!("{repl}{rest}");
                    break;
                }
            }
        }

        let compact = (options & 0x200) != 0;
        let width = if compact { 0usize } else { 6usize };
        let mut size_part = String::new();
        if compact {
            size_part.push_str("V=");
        }
        let v_str = crate::format::page_count_string(self.size, 1, false);
        size_part.push_str(&format!("{v_str:>width$}"));
        if (options & 0x4) != 0 {
            size_part.push_str(if compact { " R=" } else { " " });
            let s = crate::format::page_count_string(self.resident_size, 1, false);
            size_part.push_str(&format!("{s:>width$}"));
        }
        if (options & 0x8) != 0 {
            size_part.push_str(if compact { " D=" } else { " " });
            let s = crate::format::page_count_string(self.dirty_size, 1, false);
            size_part.push_str(&format!("{s:>width$}"));
        }
        if (options & 0x800) != 0 {
            size_part.push_str(if compact { " S=" } else { " " });
            let s = crate::format::page_count_string(self.swapped_out_size, 1, false);
            size_part.push_str(&format!("{s:>width$}"));
        }

        let mut type_str: String = {
            let u16s: Vec<u16> = type_str_raw.encode_utf16().collect();
            if u16s.len() >= 25 {
                String::from_utf16_lossy(&u16s[..24])
            } else {
                type_str_raw.to_string()
            }
        };

        if (options & 0x2000) != 0 {
            if type_str == "__DATA" && !path.is_empty() {
                path = path.rsplit('/').next().unwrap_or(&path).to_string();
            }
            return format!("{type_str} {path}");
        }

        if compact {
            let (start_s, end_s) = if self.is_owned_unmapped_memory() {
                ("unmapped".to_string(), "unmapped".to_string())
            } else if self.is_kernel_page_table_memory() {
                ("kernel".to_string(), "kernel".to_string())
            } else {
                (
                    fmt_hex_sharp(self.start),
                    fmt_hex_sharp(self.start.wrapping_add(self.size)),
                )
            };
            return format!(
                "{type_str}  {start_s}-{end_s} [{size_part}] {}/{}  {path}",
                prot_str(self.raw_prot),
                prot_str(self.max_prot),
            );
        }

        // Full tabular format (e.g. options = 0x1 in `descriptionForRange:`)
        let mut attr_str = String::new();
        if (options & 0x200_0000) != 0 {
            let mut tags = Vec::new();
            if (self.flags & 0x80) != 0 {
                tags.push("MTE");
            }
            if (self.flags & 0x20) != 0 {
                tags.push("TPRO");
            }
            if (self.flags & 0x40) != 0 {
                tags.push("JIT");
            }
            if !tags.is_empty() {
                attr_str = format!("  {}", tags.join(" "));
            } else {
                attr_str.push(' ');
            }
        }
        let purge_str = if (options & 0x10) != 0 {
            if self.purgeable == 3 {
                if !path_str_raw.is_empty() && (options & 0x8_0000) == 0 {
                    "        ".to_string()
                } else {
                    String::new()
                }
            } else {
                format!(" PURGE={}", purge_char(self.purgeable))
            }
        } else {
            String::new()
        };
        let obj_str = if (options & 0x400_0000) != 0 {
            format!(" {:8x}", self.object_id)
        } else {
            String::new()
        };
        // Max user address 0x7ffffe000000 -> 12 hex digits
        let addr_width = 12usize;
        let mut type_col_width = 24usize;
        let (start_col, end_col) = if self.is_owned_unmapped_memory() {
            (
                format!("{:>width$}", "unmapped", width = addr_width),
                format!("{:<width$}", "unmapped", width = addr_width),
            )
        } else if self.is_kernel_page_table_memory() {
            (
                format!("{:>width$}", "kernel", width = addr_width),
                format!("{:<width$}", "kernel", width = addr_width),
            )
        } else {
            let digits = format!("{:x}", self.start).len();
            let w = if self.start >= 0x7fff_fe00_0001 && digits >= addr_width {
                type_col_width = 24 + addr_width.saturating_sub(digits);
                digits
            } else {
                addr_width
            };
            let end_addr = self.start.wrapping_add(self.size);
            (
                format!("{:w$x}", self.start, w = w),
                format!("{:<w$x}", end_addr, w = w),
            )
        };
        if type_str.len() > type_col_width && self.is_owned_unmapped_memory() {
            type_str.truncate(type_col_width);
        }
        format!(
            "{:<type_w$} {start_col}-{end_col} [{size_part}] {}/{} SM={}{attr_str}{purge_str}{obj_str}  {path}",
            type_str,
            prot_str(self.raw_prot),
            prot_str(self.max_prot),
            share_mode_name(self.share_mode),
            type_w = type_col_width,
        )
    }
}

pub fn decode(payload: &[u8], expected: usize) -> Result<Vec<VmRegion>> {
    if payload.len() % RECORD_SIZE != 0 {
        return Err(anyhow!(
            "regionData length {} is not a multiple of {RECORD_SIZE}",
            payload.len()
        ));
    }
    let count = payload.len() / RECORD_SIZE;
    if expected != 0 && count != expected {
        return Err(anyhow!(
            "regionData has {count} records but graph declares {expected}"
        ));
    }
    let mut regions = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * RECORD_SIZE;
        let u64_at = |offset: usize| {
            u64::from_le_bytes([
                payload[base + offset],
                payload[base + offset + 1],
                payload[base + offset + 2],
                payload[base + offset + 3],
                payload[base + offset + 4],
                payload[base + offset + 5],
                payload[base + offset + 6],
                payload[base + offset + 7],
            ])
        };
        let u32_at = |offset: usize| {
            u32::from_le_bytes([
                payload[base + offset],
                payload[base + offset + 1],
                payload[base + offset + 2],
                payload[base + offset + 3],
            ])
        };
        regions.push(VmRegion {
            start: u64_at(0x00),
            size: u64_at(0x08),
            zone_index: u32_at(0x10),
            type_string_id: u32_at(0x1c),
            path_string_id: u32_at(0x20),
            raw_prot: u32_at(0x14),
            max_prot: u32_at(0x18),
            user_tag: u32_at(0x24),
            purgeable: u32_at(0x30),
            object_id: u32_at(0x34) as u64,
            external_pager: payload[base + 0x38],
            share_mode: payload[base + 0x39],
            flags: payload[base + 0x44] & 0x7f,
            is_exclave: 0,
            exclave_flags: 0,
            resident_size: u64_at(0x48),
            shared_now_private_size: u64_at(0x50),
            swapped_out_size: u64_at(0x58),
            dirty_size: u64_at(0x60),
            purgable_vol_size: u64_at(0x68),
            purgable_non_vol_size: u64_at(0x70),
            purgable_empty_size: u64_at(0x78),
        });
    }
    Ok(regions)
}

/// Address-sorted region index for repeated lookups.
pub struct RegionTable {
    regions: Vec<VmRegion>,
    starts: Vec<u64>,
}

impl RegionTable {
    pub fn new(mut regions: Vec<VmRegion>) -> RegionTable {
        regions.sort_by_key(|r| r.start);
        let starts = regions.iter().map(|r| r.start).collect();
        RegionTable { regions, starts }
    }

    pub fn regions(&self) -> &[VmRegion] {
        &self.regions
    }

    pub fn find(&self, address: u64) -> Option<&VmRegion> {
        let index = self
            .starts
            .partition_point(|&start| start <= address)
            .saturating_sub(1);
        let region = self.regions.get(index)?;
        region.contains(address).then_some(region)
    }
}

/// Find the region containing `address` (linear; prefer [`RegionTable`]).
pub fn region_for(regions: &[VmRegion], address: u64) -> Option<&VmRegion> {
    regions
        .iter()
        .find(|region| region.contains(address))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(start: u64, size: u64, swapped: u64, dirty: u64, purgable: u64) -> Vec<u8> {
        let mut data = vec![0u8; RECORD_SIZE];
        data[0x00..0x08].copy_from_slice(&start.to_le_bytes());
        data[0x08..0x10].copy_from_slice(&size.to_le_bytes());
        data[0x58..0x60].copy_from_slice(&swapped.to_le_bytes());
        data[0x60..0x68].copy_from_slice(&dirty.to_le_bytes());
        data[0x68..0x70].copy_from_slice(&purgable.to_le_bytes());
        data
    }

    #[test]
    fn decodes_and_charges_region() {
        let payload = record(0x1000, 0x2000, 0x300, 0x900, 0x100);
        let regions = decode(&payload, 1).unwrap();
        assert_eq!(regions[0].charged_size(), 0xb00);
        assert!(regions[0].contains(0x1fff));
        assert!(!regions[0].contains(0x3000));
        let table = RegionTable::new(regions);
        assert_eq!(table.find(0x1fff).unwrap().charged_size(), 0xb00);
        assert!(table.find(0x3000).is_none());
    }
}
