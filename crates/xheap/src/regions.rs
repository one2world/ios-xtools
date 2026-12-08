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
}

impl VmRegion {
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
        });
    }
    Ok(regions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(start: u64, size: u64, zone_index: u32) -> Vec<u8> {
        let mut data = vec![0u8; RECORD_SIZE];
        data[0x00..0x08].copy_from_slice(&start.to_le_bytes());
        data[0x08..0x10].copy_from_slice(&size.to_le_bytes());
        data[0x10..0x14].copy_from_slice(&zone_index.to_le_bytes());
        data
    }

    #[test]
    fn decodes_region_bounds_and_zone() {
        let payload = record(0x1000, 0x2000, 3);
        let regions = decode(&payload, 1).unwrap();
        assert_eq!(regions[0].zone_index, 3);
        assert!(regions[0].contains(0x1fff));
        assert!(!regions[0].contains(0x3000));
    }
}
