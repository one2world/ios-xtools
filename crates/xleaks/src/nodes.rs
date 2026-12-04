//! Node table (P2 complete) — the compact `(address, size, type)` encoding in
//! `details.objectGraphInfo.objectDetails`.
//!
//! # Format (reverse-engineered from `-[DVT_VMUObjectGraph
//! initWithArchived:version:options:diskLogs:error:]`, SymbolicationDT arm64e)
//!
//! `objectDetails` is a gzip-compressed u32 stream, decoded once per graph node
//! in node-namespace order.  There is no per-node index: a 32-bit control word
//! either describes one node (compact, high bit clear) or escapes to a 16-byte
//! literal (high bit set).  Addresses are deltas from the previous node, which
//! is why a plaintext scan finds nothing.
//!
//! Compact word `v` (bits laid out as `u32:10x4x5x?`):
//! ```text
//!   shift  = v & 0xf                 // 0..15
//!   delta  = (v >> 4) & 0x3ff        // 10 bits
//!   addr   = previous_addr + (delta << shift)
//!   size   = ((v >> 14) & 0x1f) << shift   // 5 bits, before the <<5 below
//!   flags  = 1                       // low 3 bits = node type 1 (malloc)
//!   w1     = (size << 5) | flags | ((v >> 19) << 41)
//! ```
//!
//! Large entry (control word high bit set), four u32 words:
//! ```text
//!   addr = ((v & 0x7fffffff) << 32) | w[1]   // 63-bit absolute address
//!   w1   = ((u64)w[2] << 32) | w[3]          // size/type/metadata verbatim
//! ```
//!
//! `w1` bit layout (matches the runtime `_VMUBlockNode` bitfields):
//! ```text
//!   bits  0..2   node type (1 = malloc block, 5 = VM region)
//!   bits  3..4   reserved / flags
//!   bits  5..40  size (36 bits)
//!   bits 41..63  metadata (unused by the memgraph modes)
//! ```
//!
//! Finally, `objectGraphInfo.commonAddressBits`, when present, is OR-ed into
//! every address whose node type is not 0, 3 or 4 (a cache-friendly way to
//! store a shared high address prefix).  It is absent in the reference graph.
//!
//! # Verification against the reference graph
//!
//! * addresses and raw `w1` — 119,399 / 119,399 match the runtime
//!   `_internalizedNodes` dump;
//! * sizes — 117,832 / 117,832 match the framework's event ground truth;
//! * node type 1 ⇒ MALLOC, 5 ⇒ VM_ALLOC — 117,512 + 320 events.

use anyhow::{anyhow, Result};

#[allow(dead_code)]
/// Node type for a malloc block (`_VMUBlockNode` low 3 bits).
pub const NODE_TYPE_MALLOC: u32 = 1;
#[allow(dead_code)]
/// Node type for a VM region.
pub const NODE_TYPE_VM_REGION: u32 = 5;

/// One decoded graph node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    /// Absolute address (after applying `commonAddressBits`).
    pub address: u64,
    /// Allocation / region size in bytes (36-bit field).
    pub size: u64,
    /// Node type (low 3 bits of `type_and_size`).
    pub node_type: u32,
    /// Raw `w1` word, including node type, size and metadata bits.
    pub type_and_size: u64,
}

#[allow(dead_code)]
impl Node {
    #[inline]
    pub fn is_malloc(&self) -> bool {
        self.node_type == NODE_TYPE_MALLOC
    }

    #[inline]
    pub fn is_vm_region(&self) -> bool {
        self.node_type == NODE_TYPE_VM_REGION
    }
}

/// Decode `objectDetails` into `count` nodes.
pub fn decode(payload: &[u8], count: usize, common_address_bits: u64) -> Result<Vec<Node>> {
    if payload.len() % 4 != 0 {
        return Err(anyhow!(
            "objectDetails length {} is not u32-aligned",
            payload.len()
        ));
    }
    let words: Vec<u32> = payload
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();

    let mut nodes = Vec::with_capacity(count);
    let mut index = 0usize;
    let mut previous_address = 0u64;

    for ordinal in 0..count {
        let v = *words
            .get(index)
            .ok_or_else(|| anyhow!("objectDetails truncated at node {ordinal}"))?;

        let (decoded_address, type_and_size) = if v & 0x8000_0000 != 0 {
            // 16-byte literal: [control][address_lo][w1_lo][w1_hi]
            if index + 3 >= words.len() {
                return Err(anyhow!(
                    "objectDetails truncated in large entry at node {ordinal}"
                ));
            }
            let address_hi = (v & 0x7fff_ffff) as u64;
            let address = (address_hi << 32) | words[index + 1] as u64;
            let w1 = ((words[index + 2] as u64) << 32) | words[index + 3] as u64;
            index += 4;
            (address, w1)
        } else {
            let shift = (v & 0xf) as u32;
            let delta = ((v >> 4) & 0x3ff) as u64;
            let address = previous_address.wrapping_add(delta << shift);
            let size = (((v >> 14) & 0x1f) as u64) << shift;
            let w1 = (size << 5) | 1 | (((v >> 19) as u64) << 41);
            index += 1;
            (address, w1)
        };

        let node_type = (type_and_size & 7) as u32;
        let mut address = decoded_address;
        if !matches!(node_type, 0 | 3 | 4) {
            address |= common_address_bits;
        }
        let size = (type_and_size >> 5) & ((1u64 << 36) - 1);

        nodes.push(Node {
            address,
            size,
            node_type,
            type_and_size,
        });
        previous_address = address;
    }

    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(ws: &[u32]) -> Vec<u8> {
        ws.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn compact_delta_and_size() {
        // v=0: addr 0, size 0, type 1.
        // v=0x10: delta 1 << shift 0 -> addr 1, size 0.
        // v=((3 << 14) | (5 << 4) | 2): delta 5 << 2 = 20, size 3 << 2 = 12.
        let v2 = (3 << 14) | (5 << 4) | 2;
        let payload = words(&[0, 0x10, v2]);
        let nodes = decode(&payload, 3, 0).unwrap();
        assert_eq!(nodes[0].address, 0);
        assert_eq!(nodes[0].size, 0);
        assert_eq!(nodes[0].node_type, 1);
        assert_eq!(nodes[1].address, 1);
        assert_eq!(nodes[2].address, 21);
        assert_eq!(nodes[2].size, 12);
        assert_eq!(nodes[2].type_and_size >> 41, 0);
    }

    #[test]
    fn large_literal_restores_absolute_address() {
        // address 0x1003cc000 -> hi 0x1, lo 0x003cc000; w1 = (0x8000 << 5) | 1.
        let w1: u32 = (0x8000u32 << 5) | 1;
        let payload = words(&[0x8000_0001, 0x003c_c000, 0, w1]);
        let nodes = decode(&payload, 1, 0).unwrap();
        assert_eq!(nodes[0].address, 0x1003_cc000);
        assert_eq!(nodes[0].size, 0x8000);
        assert_eq!(nodes[0].node_type, 1);
    }

    #[test]
    fn common_address_bits_apply_to_all_but_types_0_3_4() {
        let payload = words(&[0, 0x10]);
        let nodes = decode(&payload, 2, 0x2000_0000_0000).unwrap();
        assert_eq!(nodes[0].address, 0x2000_0000_0000);
        assert_eq!(nodes[1].address, 0x2000_0000_0001);
        // Type 5 (VM region) also receives the shared high bits.
        let payload = words(&[0x8000_0000, 0x1000, 0, 5]);
        let nodes = decode(&payload, 1, 0x2000_0000_0000).unwrap();
        assert_eq!(nodes[0].address, 0x2000_0000_1000);
    }

    #[test]
    fn truncated_input_is_an_error() {
        assert!(decode(&words(&[0, 0]), 1, 0).is_ok());
        // A second node is missing.
        assert!(decode(&words(&[0]), 2, 0).is_err());
        // Large entry claims four words but only two are present.
        assert!(decode(&words(&[0, 0x8000_0000]), 2, 0).is_err());
        assert!(decode(&[0, 1, 2], 1, 0).is_err());
    }
}
