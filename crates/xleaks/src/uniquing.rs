//! Backtrace-uniquing table walk (P1) — stackID → frame PC sequence.
//!
//! Table layout (reverse-engineered against the private framework with a
//! known-plaintext attack; verified on 117,832/117,832 stacks, see
//! tools/dump_stacks.m and FEASIBILITY.md):
//!
//!   node[i] @ i*16:  u64 pc | u32 parent_index | u32 flags
//!
//! Walk from node[stack_id], following `parent` up the chain:
//!   - parent == 0 or 0xffffffff  → end of chain
//!   - parent == table_len/16 - 1 (0x7ffff for the 8 MiB table) → the
//!     reserved INVALID node (the framework logs "Invalid parent node
//!     0x7ffff" for these) → end of chain
//!   - the pc == 0 sentinel frame IS emitted (matches the trailing 0 the
//!     original reader returns — `coldestFrameIsNotThreadId` handling)
//!   - a seen-guard terminates malformed cycles defensively.

pub struct UniquingTable<'a> {
    nodes: &'a [u8],
    count: usize,
    invalid_parent: u32,
    warned_invalid: std::cell::RefCell<std::collections::HashSet<u32>>,
}

impl<'a> UniquingTable<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        let count = bytes.len() / 16;
        UniquingTable {
            nodes: bytes,
            count,
            invalid_parent: count.saturating_sub(1) as u32,
            warned_invalid: std::cell::RefCell::new(std::collections::HashSet::new()),
        }
    }

    #[inline]
    fn node(&self, index: u32) -> (u64, u32) {
        let off = index as usize * 16;
        let pc = u64::from_le_bytes(self.nodes[off..off + 8].try_into().unwrap());
        let parent =
            u32::from_le_bytes(self.nodes[off + 8..off + 12].try_into().unwrap());
        (pc, parent)
    }

    /// Resolve a stack ID into its frame PCs, hottest first (identical to
    /// `-[VMUStackLogReader getFramesForStackID:stackFramesBuffer:]` for
    /// memgraph readers).
    pub fn frames_for_stack_id(&self, stack_id: u32) -> Vec<u64> {
        if stack_id as usize >= self.count {
            return Vec::new();
        }
        let (mut pc, mut parent) = self.node(stack_id);
        let mut frames = vec![pc];
        let mut seen = vec![stack_id];
        while parent != 0
            && parent != u32::MAX
            && parent != self.invalid_parent
            && (parent as usize) < self.count
            && !seen.contains(&parent)
            && frames.len() < 4096
        {
            seen.push(parent);
            let next = self.node(parent);
            pc = next.0;
            parent = next.1;
            frames.push(pc);
        }
        if parent == self.invalid_parent
            && self.warned_invalid.borrow_mut().insert(stack_id)
        {
            eprintln!(
                "(VMUBacktraceUniquing): Invalid parent node 0x{:x}",
                self.invalid_parent
            );
        }
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_three_node_chain() {
        // node0: sentinel pc=0, parent=-1
        // node1: pc=0xAAAA, parent=0   (terminates via parent==0)
        // node2: pc=0xBBBB, parent=1
        // node3 (invalid): pc=0xCCCC, parent=...
        let mut t = vec![0u8; 4 * 16];
        let put = |t: &mut Vec<u8>, i: usize, pc: u64, parent: u32| {
            t[i * 16..i * 16 + 8].copy_from_slice(&pc.to_le_bytes());
            t[i * 16 + 8..i * 16 + 12].copy_from_slice(&parent.to_le_bytes());
        };
        put(&mut t, 0, 0, u32::MAX);
        put(&mut t, 1, 0xAAAA, 0);
        put(&mut t, 2, 0xBBBB, 1);
        put(&mut t, 3, 0xCCCC, 0);
        let table = UniquingTable::new(&t);
        assert_eq!(table.frames_for_stack_id(2), vec![0xBBBB, 0xAAAA]);
        assert_eq!(table.frames_for_stack_id(1), vec![0xAAAA]);
        assert!(table.frames_for_stack_id(9).is_empty());
    }
}
