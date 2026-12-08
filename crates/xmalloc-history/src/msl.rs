//! MSL (MallocStackLogging) event semantics — constants ported verbatim from
//! the reconstructed source (src/malloc_history_main.m:44-53), cross-checked
//! against the open-source libmalloc `private/stack_logging.h` event bits.

/// MALLOC — matches libmalloc `stack_logging_type_alloc`.
pub const EVENT_MALLOC: u32 = 0x2;
/// FREE — `stack_logging_type_dealloc`.
pub const EVENT_FREE: u32 = 0x4;
/// VM_ALLOC — `stack_logging_type_vm_allocate` (user_tag lives in the top byte).
pub const EVENT_VM_ALLOC: u32 = 0x10;
/// VM_DEALLOC — `stack_logging_type_vm_deallocate`.
pub const EVENT_VM_DEALLOC: u32 = 0x20;
/// Compound event (skipped by the aggregation paths).
pub const EVENT_COMPOUND: u32 = 0x80;

/// FREE-event flavors the original skips (bit i set ⇒ flavor i+1 skipped).
pub const SKIPPED_FREE_FLAVORS: u64 = 0x8010_0000_0000_1def;

/// Frame hash constant used by allBySize/allByCount to distinguish distinct
/// backtrace generations sharing one uniquing-table index.
pub const FRAME_HASH_BASIS: u64 = 0x162d_c72f_d67c_810d;

/// One parsed MSL record event, as handed to the enumeration callbacks in the
/// reconstructed source (`enumerateMSLRecordsAndPayloads` block args).
#[derive(Debug, Clone, Copy)]
pub struct MslEvent {
    /// Raw event type word: bits above + user_tag/flavor byte in bits 24..32.
    pub kind: u32,
    /// Allocation address (record pointer arg).
    pub address: u64,
    /// Allocation size arg.
    pub size: u64,
    /// Uniquing-table index for the backtrace (payload arg).
    pub stack_id: u32,
}

impl MslEvent {
    /// The opaque payload word handed to the enumeration block.  For snapshot
    /// memgraphs this is exactly `stackID << 34` (the low 2 bits are flags);
    /// verified record-for-record against the framework's exported event list.
    #[inline]
    pub fn payload(&self) -> u64 {
        (self.stack_id as u64) << 34
    }
}

/// Rolling frame hash over the resolved PCs (allBySize/allByCount entry
/// disambiguation): `h = Π (basis + 2*pc)`.
pub fn frame_hash(frames: &[u64]) -> u64 {
    frames
        .iter()
        .fold(1u64, |h, pc| h.wrapping_mul(FRAME_HASH_BASIS.wrapping_add(pc << 1)))
}
