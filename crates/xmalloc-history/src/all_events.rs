//! `-allEvents` output (M1).
//!
//! One line per MSL record:
//!
//! ```text
//! VM_ALLOC 0x100470000-0x100470fff [size=4096]:  0x1b8b38344 (dyld) start | ...
//! ```
//!
//! Frames are printed coldest → leaf (the reverse of the uniquing-table walk),
//! separated by `" | "`, with a trailing space before the newline.  Symbol
//! names use the full `__cxa_demangle` style (return type and `std::__1`
//! retained); image labels use the Binary Images name column, except for
//! `+`-prefixed main binaries (path tail).

use crate::images::ImageTable;
use crate::memgraph::{ClassInfo, MemGraph};
use crate::msl::{EVENT_FREE, EVENT_VM_ALLOC, EVENT_VM_DEALLOC};
use crate::regions::RegionTable;
use crate::signature::Signature;
use crate::uniquing::UniquingTable;
use anyhow::Result;
use std::collections::HashMap;
use std::io::Write;

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub allow_partial: bool,
    pub quiet: bool,
    pub full_stacks: bool,
    pub machine_readable: bool,
    pub content_level: u32,
}

/// Render a leaf→root frame list as `0x… (image) symbol | …` in root→leaf
/// order.
fn frame_text(
    pc: u64,
    images: &ImageTable,
    signature: &Signature,
    sidecar: Option<&crate::sidecar::Sidecar>,
) -> String {
    let image_label = images
        .image_for_pc(pc)
        .map(|image| image.report_label.as_str())
        .unwrap_or("???");
    let mut symbol = sidecar
        .as_ref()
        .and_then(|s| s.name(pc))
        .map(|(full, _)| full.clone())
        .or_else(|| signature.resolve(pc).map(|resolved| resolved.full_name))
        .unwrap_or_else(|| "???".to_string());
    if symbol.starts_with("0x") && symbol[2..].chars().all(|c| c.is_ascii_hexdigit()) {
        symbol = "???".to_string();
    }
    let image_label = sidecar
        .as_ref()
        .and_then(|s| images.image_for_pc(pc).and_then(|image| s.owner(image.label.as_str())))
        .unwrap_or(image_label);
    format!("0x{pc:x} ({image_label}) {symbol}")
}

pub fn format_frames_cached(
    frames: &[u64],
    images: &ImageTable,
    signature: &Signature,
    sidecar: Option<&crate::sidecar::Sidecar>,
    cache: &mut HashMap<u64, String>,
) -> String {
    let mut line = String::new();
    for (index, &pc) in frames.iter().rev().enumerate() {
        if index != 0 {
            line.push_str(" | ");
        }
        let text = if let Some(text) = cache.get(&pc) {
            text.clone()
        } else {
            let text = frame_text(pc, images, signature, sidecar);
            cache.insert(pc, text.clone());
            text
        };
        line.push_str(&text);
    }
    line
}

pub fn format_frames(
    frames: &[u64],
    images: &ImageTable,
    signature: &Signature,
    sidecar: Option<&crate::sidecar::Sidecar>,
) -> String {
    format_frames_cached(frames, images, signature, sidecar, &mut HashMap::new())
}

/// `-fullStacks`: one line per frame, leaf→root, with fixed columns.
pub fn format_full_frames(
    frames: &[u64],
    images: &ImageTable,
    signature: &Signature,
    sidecar: Option<&crate::sidecar::Sidecar>,
) -> String {
    let mut out = String::new();
    for (index, &pc) in frames.iter().enumerate() {
        let image = images.image_for_pc(pc);
        let label = sidecar
            .and_then(|s| image.and_then(|i| s.owner(i.label.as_str())))
            .or_else(|| image.map(|i| i.report_label.as_str()))
            .unwrap_or("???");
        let width = std::cmp::max(38, label.len() + 8);
        let resolved = signature.resolve(pc).filter(|s| {
            !(s.full_name.starts_with("0x")
                && s.full_name[2..].chars().all(|c| c.is_ascii_hexdigit()))
        });
        if let Some(mut symbol) = resolved {
            if let Some((full, _)) = sidecar.and_then(|s| s.name(pc)) {
                symbol.full_name = full.clone();
            }
            out.push_str(&format!(
                "{index:<4}{label:<width$}0x{pc:x} {} + {}",
                symbol.full_name, symbol.offset
            ));
        } else {
            let load = image.map(|i| i.lo).unwrap_or(0);
            out.push_str(&format!(
                "{index:<4}{label:<width$}0x{pc:x} 0x{load:x} + {}",
                pc.saturating_sub(load)
            ));
        }
        if index + 1 == frames.len() {
            out.push(' ');
        }
        out.push('\n');
    }
    out
}

pub fn write<W: Write>(graph: &MemGraph, out: &mut W, options: Options) -> Result<()> {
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
    let content = options.content_level >= 2;
    let class_infos = if content {
        graph.class_infos().ok()
    } else {
        None
    };
    let region_pool = if content {
        graph.region_type_strings().ok()
    } else {
        None
    };
    let region_table = if content {
        graph.regions().ok().map(RegionTable::new)
    } else {
        None
    };
    // One-shot node-address → class-index lookup (the per-event node decode
    // is quadratic otherwise).
    let class_index_by_address: std::collections::HashMap<u64, usize> = if content {
        graph
            .node_table()
            .ok()
            .map(|nodes| {
                nodes
                    .iter()
                    .map(|n| (n.address, (n.type_and_size >> 41) as usize))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Default::default()
    };

    writeln!(out, "malloc_history Report Version:  2.0")?;
    if !options.quiet {
        write!(out, "{description}")?;
    }
    if events.is_empty() {
        writeln!(out, "no stack logs found for 0x0")?;
    }

    let mut frame_cache: HashMap<u64, String> = HashMap::new();
    let mut line = String::new();
    for event in &events {
        let vm_dealloc = event.kind & EVENT_VM_DEALLOC != 0;
        let free = event.kind & EVENT_FREE != 0 && !vm_dealloc;
        let label = if event.kind & EVENT_VM_ALLOC != 0 {
            "VM_ALLOC"
        } else if vm_dealloc {
            "VM_DEALLOC"
        } else if free {
            "FREE"
        } else {
            "ALLOC"
        };
        if free || vm_dealloc {
            if options.machine_readable {
                write!(out, "{label}\t0x{:x}\t", event.address)?;
            } else {
                write!(out, "{label}  0x{:x}: ", event.address)?;
            }
        } else {
            let end = event.address.saturating_add(event.size).saturating_sub(1);
            if options.machine_readable {
                write!(
                    out,
                    "{label}\t0x{:x}\t0x{:x}\t{}\t",
                    event.address, end, event.size
                )?;
            } else {
                write!(
                    out,
                    "{label} 0x{:x}-0x{:x} [size={}]: ",
                    event.address, end, event.size
                )?;
                let content_label = if content {
                    content_label(
                        event.address,
                        event.kind & EVENT_VM_ALLOC != 0,
                        event.size,
                        class_infos.as_deref(),
                        class_index_by_address.get(&event.address).copied(),
                        region_pool.as_deref(),
                        region_table.as_ref(),
                        sidecar.as_ref(),
                    )
                } else {
                    String::new()
                };
                write!(out, "{content_label} ")?;
            }
        }

        let mut frames = table.frames_for_stack_id(event.stack_id);
        // The uniquing walk ends at the pc=0 sentinel; the framework does
        // not render it in allEvents.
        while frames.last() == Some(&0) {
            frames.pop();
        }
        if options.full_stacks {
            writeln!(out)?;
            write!(out, "{}", format_full_frames(&frames, &images, &signature, sidecar.as_ref()))?;
        } else {
            line.clear();
            line.push_str(&format_frames_cached(&frames, &images, &signature, sidecar.as_ref(), &mut frame_cache));
            line.push(' ');
            out.write_all(line.as_bytes())?;
            writeln!(out)?;
        }
    }

    writeln!(out)?;
    if !options.quiet {
        write!(out, "{images_text}")?;
    }
    Ok(())
}

/// `generateContentAndTypeLabel` for one event: the malloc branch assembles
/// `displayName  typeName  binaryName` from the node's class-info record
/// (`w1 >> 41` = the 1-based class index); the VM branch is
/// `"VM: " + region type`; anonymous malloc nodes render `malloc<size>`.
#[allow(clippy::too_many_arguments)]
fn content_label(
    address: u64,
    is_vm: bool,
    size: u64,
    class_infos: Option<&[ClassInfo]>,
    class_index: Option<usize>,
    region_pool: Option<&[u8]>,
    region_table: Option<&RegionTable>,
    sidecar: Option<&crate::sidecar::Sidecar>,
) -> String {
    if let Some(text) = sidecar.and_then(|s| s.content(address, size)) {
        return text.to_string();
    }
    if is_vm {
        let name = region_pool
            .zip(region_table)
            .and_then(|(pool, table)| {
                table.find(address).and_then(|r| {
                    let id = r.type_string_id as usize;
                    pool.get(id..)
                        .and_then(|rest| rest.iter().position(|&b| b == 0))
                        .map(|end| String::from_utf8_lossy(&pool[id..id + end]).into_owned())
                })
            })
            .unwrap_or_default();
        return format!("VM: {name}");
    }
    let infos = match class_infos {
        Some(infos) if !infos.is_empty() => infos,
        _ => return String::new(),
    };
    match class_index.and_then(|meta| meta.checked_sub(1)).and_then(|i| infos.get(i)) {
        Some(info) => format!(
            "{}  {}  {}",
            info.display(),
            info.type_name(),
            info.binary_name()
        ),
        None => format!("malloc<{size}>"),
    }
}
