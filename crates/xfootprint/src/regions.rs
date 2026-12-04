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
    /// Region tag / user tag at record offset 0x18.
    pub tag: u32,
    /// `VMURangeToStringMap` string id for the region type label
    /// (`"Activity Tracing"`, `"mapped file"`, …); resolved through the
    /// `regionDataSerializerCompressed` string pool.
    pub type_string_id: u32,
    /// Secondary string id at offset 0x20 (binary path / detail).
    pub detail_string_id: u32,
    /// Memory-object id at record offset 0x34 (high half of the u64 at 0x30).
    pub object_id: u32,
    /// Non-zero when backed by an external pager (record offset 0x38).
    pub external_pager: u8,
    /// Mach/VMU share_mode byte at record offset 0x39.
    pub share_mode: u8,
    pub resident_size: u64,
    pub swapped_out_size: u64,
    pub dirty_size: u64,
    pub purgable_vol_size: u64,
    pub purgable_empty_size: u64,
}

impl VmRegion {
    /// Size charged by the call tree (`-virtual` off).
    pub fn charged_size(&self) -> u64 {
        self.dirty_size
            .saturating_add(self.swapped_out_size)
            .saturating_sub(self.purgable_vol_size)
    }

    pub fn contains(&self, address: u64) -> bool {
        self.start <= address && address < self.start.saturating_add(self.size)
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
            tag: u32_at(0x18),
            type_string_id: u32_at(0x1c),
            detail_string_id: u32_at(0x20),
            object_id: u32_at(0x34),
            external_pager: payload[base + 0x38],
            share_mode: payload[base + 0x39],
            resident_size: u64_at(0x48),
            swapped_out_size: u64_at(0x58),
            dirty_size: u64_at(0x60),
            purgable_vol_size: u64_at(0x68),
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
