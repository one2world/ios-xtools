//! VM region table (`details.processGraphInfo.regionData`).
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
    /// VM_MEMORY_* user tag at `0x24`.
    pub user_tag: u32,
    /// Per-region malloc type flag at `0x40` (`3` MALLOC_LARGE, `4`
    /// MALLOC_LARGE metadata, `6` MALLOC_SMALL, `7` MALLOC_TINY/metadata).
    pub malloc_type_flag: u32,
    pub malloc_block_count: u32,
    /// `VMURangeToStringMap` / serializer string id for the region type label
    /// (`"Activity Tracing"`, `"mapped file"`, …); resolved through the
    /// `regionDataSerializerCompressed` string pool.
    pub type_string_id: u32,
    pub path_string_id: u32,
    pub nesting_depth: u32,
    pub ref_count: u32,
    pub purge_mode: u32,
    pub object_id: u64,
    pub max_prot: u32,
    pub raw_prot: u32,
    pub external_pager: u8,
    pub share_mode: u8,
    pub flags: u8,
    pub shared_now_private_size: u64,
    pub resident_size: u64,
    pub swapped_out_size: u64,
    pub dirty_size: u64,
    pub purgable_vol_size: u64,
    pub purgable_non_vol_size: u64,
    pub purgable_empty_size: u64,
}

impl VmRegion {
    #[inline]
    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.size)
    }

    /// Size charged by the call tree (`-virtual` off).
    #[cfg(test)]
    pub fn charged_size(&self) -> u64 {
        self.dirty_size
            .saturating_add(self.swapped_out_size)
            .saturating_sub(self.purgable_vol_size)
    }

    #[cfg(test)]
    #[inline]
    pub fn contains(&self, address: u64) -> bool {
        self.start <= address && address < self.end()
    }

    #[inline]
    pub fn is_submap(&self) -> bool {
        self.flags & 0x01 != 0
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
            raw_prot: u32_at(0x14),
            max_prot: u32_at(0x18),
            type_string_id: u32_at(0x1c),
            path_string_id: u32_at(0x20),
            user_tag: u32_at(0x24),
            nesting_depth: u32_at(0x28),
            ref_count: u32_at(0x2c),
            purge_mode: u32_at(0x30),
            object_id: u32_at(0x34) as u64,
            external_pager: payload[base + 0x38],
            share_mode: payload[base + 0x39],
            malloc_block_count: u32_at(0x3c),
            malloc_type_flag: u32_at(0x40),
            flags: payload[base + 0x44],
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
#[cfg(test)]
pub struct RegionTable {
    regions: Vec<VmRegion>,
    starts: Vec<u64>,
}

#[cfg(test)]
impl RegionTable {
    pub fn new(mut regions: Vec<VmRegion>) -> RegionTable {
        regions.sort_by_key(|r| r.start);
        let starts = regions.iter().map(|r| r.start).collect();
        RegionTable { regions, starts }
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
