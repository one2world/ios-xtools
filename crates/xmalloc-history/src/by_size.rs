//! `-allBySize` / `-allByCount` (M2).
//!
//! Aggregation is keyed by the same frame hash the original computes through
//! `vmu_enter_stack_in_backtrace_uniquing_table`; no FREE events exist in a
//! snapshot memgraph, so each event simply accumulates count/bytes into its
//! hash bucket.  Entry layout and the two 32-bit comparators are ported from
//! `src/malloc_history_main.m:329-650`.

use crate::all_events::{format_frames, Options};
use crate::msl::{
    EVENT_COMPOUND, EVENT_FREE, EVENT_MALLOC, EVENT_VM_ALLOC, EVENT_VM_DEALLOC,
    SKIPPED_FREE_FLAVORS,
};
use crate::images::ImageTable;
use crate::memgraph::MemGraph;
use crate::msl::frame_hash;
use crate::uniquing::UniquingTable;
use anyhow::Result;
use std::collections::HashMap;
use std::io::Write;

#[derive(Debug, Clone)]
struct Entry {
    count: u32,
    bytes: u64,
    hash: u64,
    frames: Vec<u64>,
}

pub fn write<W: Write>(
    graph: &MemGraph,
    out: &mut W,
    by_size: bool,
    options: Options,
) -> Result<()> {
    let description = graph.process_description_string()?;
    let images_text = graph.binary_images_text()?;
    let images = ImageTable::parse(&images_text);
    let signature = graph.signature()?;
    let reader = graph.stack_log_reader()?;
    if reader.missing_records != 0 {
        if !options.allow_partial {
            anyhow::bail!(
                "full-stack graph declares {} MSL records but the archived reader only has live rows; {} historical FREE/DEALLOC records are absent (pass --allow-partial to emit the live-only stream)",
                reader.missing_records + reader.node_to_stack_id.iter().filter(|&&s| s != u32::MAX).count() as u64,
                reader.missing_records
            );
        }
        eprintln!(
            "warning: emitting live-only stream; {} historical FREE/DEALLOC records are absent from this graph",
            reader.missing_records
        );
    }
    let table = UniquingTable::new(&reader.uniquing_table);
    let events = graph.events()?;
    let sidecar = graph.sidecar();

    writeln!(out, "malloc_history Report Version:  2.0")?;
    if !options.quiet {
        write!(out, "{description}")?;
    }

    let mut buckets: HashMap<u64, Entry> = HashMap::new();
    let mut live_records: HashMap<u64, (u64, u64)> = HashMap::new();
    for event in &events {
        if event.kind & EVENT_COMPOUND != 0 {
            continue;
        }
        if event.kind & EVENT_VM_ALLOC != 0 {
            let flavor = event.kind >> 24;
            if !(flavor == 0
                || flavor - 1 > 0x3f
                || ((1u64 << ((flavor - 1) & 0x3f)) & SKIPPED_FREE_FLAVORS) != 0)
            {
                continue;
            }
        }
        let is_alloc = event.kind & (EVENT_MALLOC | EVENT_VM_ALLOC) != 0;
        let is_free = event.kind & (EVENT_FREE | EVENT_VM_DEALLOC) != 0;
        if is_free && !is_alloc {
            if let Some((hash, size)) = live_records.remove(&event.address) {
                if let Some(entry) = buckets.get_mut(&hash) {
                    entry.count = entry.count.saturating_sub(1);
                    entry.bytes = entry.bytes.saturating_sub(size);
                    if entry.count == 0 {
                        buckets.remove(&hash);
                    }
                }
            }
            continue;
        }
        if !is_alloc {
            continue;
        }
        let frames = table.frames_for_stack_id(event.stack_id);
        if frames.len() <= 1 {
            continue;
        }
        let hash = frame_hash(&frames);
        if !buckets.contains_key(&hash) {
            buckets.insert(
                hash,
                Entry {
                    count: 0,
                    bytes: 0,
                    hash,
                    frames,
                },
            );
        }
        let entry = buckets.get_mut(&hash).expect("inserted above");
        entry.count += 1;
        entry.bytes = entry.bytes.saturating_add(event.size);
        live_records.insert(event.address, (hash, event.size));
    }

    let mut entries: Vec<Entry> = buckets.into_values().collect();
    entries.sort_by(|a, b| compare(a, b, by_size));

    // The original prints from the end of the ascending sort.
    for entry in entries.iter().rev() {
        let plural = if entry.count >= 2 { "s" } else { "" };
        write!(
            out,
            "{} call{} for {} bytes: ",
            entry.count as i32, plural, entry.bytes as i64
        )?;
        let mut frames = entry.frames.clone();
        while frames.last() == Some(&0) {
            frames.pop();
        }
        if options.full_stacks {
            writeln!(out)?;
            write!(
                out,
                "{}",
                crate::all_events::format_full_frames(&frames, &images, &signature, sidecar.as_ref())
            )?;
            writeln!(out)?;
        } else {
            write!(out, "{} ", format_frames(&frames, &images, &signature, sidecar.as_ref()))?;
            writeln!(out)?;
            writeln!(out)?;
        }
    }

    if !options.quiet {
        write!(out, "{images_text}")?;
    }
    let _ = options.machine_readable;
    let _ = options.content_level;
    Ok(())
}

fn compare(a: &Entry, b: &Entry, by_size: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if by_size {
        let diff = (a.bytes as u32 as i32).wrapping_sub(b.bytes as u32 as i32);
        if diff != 0 {
            return diff.cmp(&0);
        }
        let diff = (a.count as i32).wrapping_sub(b.count as i32);
        if diff != 0 {
            return diff.cmp(&0);
        }
    } else {
        let diff = (a.count as i32).wrapping_sub(b.count as i32);
        if diff != 0 {
            return diff.cmp(&0);
        }
        if a.bytes != b.bytes {
            let diff = (a.bytes as u32 as i32).wrapping_sub(b.bytes as u32 as i32);
            return diff.cmp(&0);
        }
    }
    if a.hash == b.hash {
        Ordering::Equal
    } else if b.hash <= a.hash {
        if b.hash < a.hash {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    } else {
        Ordering::Less
    }
}
