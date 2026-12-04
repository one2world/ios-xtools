use crate::images::ImageTable;
use crate::memgraph::{
    description_for_type_encoding, is_owning_reference, node_type_is_vm_region,
    scan_type_as_string, scan_type_keyword_description, ClassPatternMatcher, ProcessObjectGraph,
    StackLogReader,
};
use crate::signature::Signature;
use crate::uniquing::UniquingTable;
use std::collections::BTreeMap;
use std::io::{self, Write};

pub struct DebugOptions {
    pub histogram: bool,
    pub layout: bool,
    pub references: bool,
    pub contents: bool,
    pub stacks: bool,
    pub full_stacks: bool,
    pub desired_address: Option<u64>,
    pub matcher: Option<ClassPatternMatcher>,
}

pub struct DebugStackCtx<'a> {
    pub reader: &'a StackLogReader,
    pub table: &'a UniquingTable<'a>,
    pub images: &'a ImageTable,
    pub sig: &'a Signature,
}

impl<'a> DebugStackCtx<'a> {
    pub fn format_backtrace(&self, node: usize, full_stacks: bool) -> Option<String> {
        let sid = self
            .reader
            .node_to_stack_id
            .get(node)
            .copied()
            .unwrap_or(u32::MAX);
        if sid == u32::MAX {
            return None;
        }
        let mut frames = self.table.frames_for_stack_id(sid);
        while frames.last() == Some(&0) {
            frames.pop();
        }
        if frames.is_empty() {
            return None;
        }
        if full_stacks {
            let mut out = String::from("\n");
            for (i, &pc) in frames.iter().enumerate() {
                let im = self.images.image_for_pc(pc);
                let l = im.map(|x| x.report_label.as_str()).unwrap_or("???");
                let wid = std::cmp::max(38, l.len() + 8);
                if let Some(sym) = self.sig.resolve(pc) {
                    let sname = crate::format_debug_sym(&sym.full_name);
                    out.push_str(&format!(
                        "{i:<4}{l:<wid$}0x{pc:x} {sname} + {}",
                        sym.offset
                    ));
                } else {
                    let lo = im.map(|x| x.lo).unwrap_or(0);
                    out.push_str(&format!(
                        "{i:<4}{l:<wid$}0x{pc:x} 0x{lo:x} + {}",
                        pc.saturating_sub(lo)
                    ));
                }
                if i + 1 == frames.len() {
                    out.push(' ');
                }
                out.push('\n');
            }
            Some(out)
        } else {
            // Single-line `0x... (img) simplified_sym | ... ` from bottom of stack (`frames.iter().rev()`)
            let mut parts = Vec::with_capacity(frames.len());
            for &pc in frames.iter().rev() {
                let im = self.images.image_for_pc(pc);
                let l = im.map(|x| x.report_label.as_str()).unwrap_or("???");
                let sym_part = if let Some(sym) = self.sig.resolve(pc) {
                    crate::format_debug_sym(&sym.full_name)
                } else {
                    let lo = im.map(|x| x.lo).unwrap_or(0);
                    format!("0x{lo:x} + {}", pc.saturating_sub(lo))
                };
                parts.push(format!("0x{pc:x} ({l}) {sym_part}"));
            }
            let mut joined = parts.join(" | ");
            joined.push(' ');
            Some(joined)
        }
    }
}

fn field_typed_description(f: &crate::memgraph::FieldInfo) -> String {
    if f.is_capture() {
        let blk = if f.is_byref() { "__block " } else { "" };
        format!("{blk}[capture]")
    } else {
        description_for_type_encoding(&f.type_name, &f.ivar_name)
    }
}

/// Runs `--debug` scanning pass (`enumerateRegionsWithBlock:`) and returns whether caller should
/// also run `doNormalLeakDetection` before printing the final reference histogram.
pub fn run_debug_scan<W: Write>(
    pg: &ProcessObjectGraph,
    opts: &mut DebugOptions,
    stack_ctx: Option<&DebugStackCtx<'_>>,
    out: &mut W,
) -> io::Result<DebugHistogramSummary> {
    let inv = pg.inverted_graph();
    let n = pg.node_namespace_size();

    let mut total_nodes = 0u64;
    let mut total_owning_refs = 0u64;
    let mut total_self_refs = 0u64;
    let mut refs_by_scan_type = [0u64; 9];
    let mut count_hist: BTreeMap<u64, (u64, Option<String>)> = BTreeMap::new();

    let mut visit_node = |u: usize, out: &mut W| -> io::Result<()> {
        if pg.is_node_dead(u) {
            return Ok(());
        }
        let nd = &pg.nodes[u];
        if node_type_is_vm_region(nd.node_type) {
            if let Some((_, r)) = pg.vmu_vm_region_for_node(u) {
                if r.is_submap() {
                    return Ok(());
                }
            }
        }

        let node_desc = pg.node_description(u).unwrap_or_default();

        // Filter by desired_address / matcher
        if let Some(target_addr) = opts.desired_address {
            let hit = if nd.size == 0 {
                nd.address == target_addr
            } else {
                target_addr >= nd.address && target_addr < nd.address.saturating_add(nd.size)
            };
            if !hit {
                return Ok(());
            }
        }
        if let Some(matcher) = opts.matcher.as_mut() {
            let desc_opt = if nd.node_type != 1 {
                Some(node_desc.as_str())
            } else {
                None
            };
            if !matcher.matches_node(pg, u, desc_opt) {
                return Ok(());
            }
        }

        total_nodes += 1;

        let in_edges = inv.edges_of_node(u);
        let mut in_total = 0u64;
        let mut in_owning = 0u64;
        let mut in_strong = 0u64;
        let mut in_conservative = 0u64;
        let mut in_self = 0u64;

        for &(ename, _, src_u32) in in_edges {
            let src = src_u32 as usize;
            in_total += 1;
            if src == u {
                in_self += 1;
                total_self_refs += 1;
            }
            let ri = pg.reference_info(ename);
            if (ri.scan_type as usize) < refs_by_scan_type.len() {
                refs_by_scan_type[ri.scan_type as usize] += 1;
            }
            if is_owning_reference(ri.scan_type) {
                in_owning += 1;
                total_owning_refs += 1;
            }
            if ri.scan_type == 2 || ri.scan_type == 5 {
                in_strong += 1;
            } else if ri.scan_type == 1 {
                in_conservative += 1;
            }
        }

        if in_owning > 0 {
            let entry = count_hist.entry(in_owning).or_insert((0, None));
            entry.0 += 1;
            if entry.0 == 1 {
                entry.1 = Some(node_desc.clone());
            } else {
                entry.1 = None;
            }
        }

        if opts.histogram {
            return Ok(());
        }
        let out_edges = pg.edges_of_node(u);
        if opts.contents && out_edges.is_empty() {
            return Ok(());
        }

        writeln!(out, "\nSCANNING {node_desc}")?;

        if opts.stacks {
            if let Some(sctx) = stack_ctx {
                if let Some(bt) = sctx.format_backtrace(u, opts.full_stacks) {
                    if opts.full_stacks {
                        write!(out, "\tCall stack: {bt}")?;
                    } else {
                        writeln!(out, "\tCall stack: {bt}")?;
                    }
                }
            }
        }

        if in_total > 0 && !opts.contents {
            write!(out, "REFERENCES TO THIS: {in_total}")?;
            if in_total != in_strong && in_total != in_conservative {
                let other = in_total - in_strong - in_conservative;
                write!(
                    out,
                    "   STRONG: {in_strong}  CONSERVATIVE: {in_conservative}  WEAK UU etc: {other}"
                )?;
            }
            if in_self > 0 {
                write!(out, "   SELF: {in_self}")?;
            }
            writeln!(out)?;

            for &(ename, _, src_u32) in in_edges {
                let src = src_u32 as usize;
                let ri = pg.reference_info(ename);
                let mut line = pg
                    .node_description_with_dest(src, u, ri)
                    .unwrap_or_default();
                if src == u {
                    line.push_str("  SELF-REF");
                }
                writeln!(out, "   {line}")?;
            }
        }

        if opts.references {
            return Ok(());
        }

        let cls_opt = pg.class_info_for_node(u);
        if opts.layout {
            if let Some(cls) = cls_opt {
                if cls.instance_size >= 9 {
                    let ptr_size = pg.pointer_size;
                    let slot_count = ((cls.instance_size + ptr_size) / ptr_size) as usize;
                    let mut slots: Vec<Option<(usize, u64)>> = vec![None; slot_count];
                    for &(ename, _, dst_u32) in out_edges {
                        let ri = pg.reference_info(ename);
                        if ri.src_offset < cls.instance_size as u64 {
                            let sidx = (ri.src_offset / (ptr_size as u64)) as usize;
                            if sidx < slots.len() {
                                slots[sidx] = Some((dst_u32 as usize, ri.dst_offset));
                            }
                        } else {
                            break;
                        }
                    }

                    let mut hierarchy = Vec::new();
                    cls.enumerate_class_hierarchy(&pg.classes, &mut hierarchy);
                    for c in hierarchy {
                        let mut header_printed = false;
                        for &fidx in &c.field_indices {
                            let Some(f) = fidx.checked_sub(1).and_then(|i| pg.fields.get(i as usize))
                            else {
                                continue;
                            };
                            if !header_printed {
                                writeln!(out, "LAYOUT OF {} ({})", c.class_name, c.type_name())?;
                                header_printed = true;
                            }
                            let field_sidx = (f.offset / ptr_size) as usize;
                            let field_rhs = if let Some((dst, dst_off)) =
                                slots.get(field_sidx).and_then(|&x| x)
                            {
                                let into = if dst_off != 0 {
                                    format!("{dst_off} bytes into ")
                                } else {
                                    String::new()
                                };
                                let ddesc = pg.node_description(dst).unwrap_or_default();
                                format!("--> {into}{ddesc}")
                            } else {
                                String::new()
                            };
                            let mut rel = 0u32;
                            while rel < f.size {
                                let mut leaf_off = 0u32;
                                let leaf = f.get_leaf_field_at_offset(rel, &mut leaf_off, &pg.fields);
                                let abs_off = f.offset.saturating_add(rel);
                                let kw = scan_type_keyword_description(leaf.scan_type);
                                let sp = if kw.is_empty() { "" } else { " " };

                                let skip_swift_partial;
                                let desc = if c.info_type == 8 {
                                    let iv = f.full_ivar_name_at_offset(rel, &pg.fields);
                                    skip_swift_partial = iv.contains(" + ");
                                    iv
                                } else {
                                    skip_swift_partial = false;
                                    field_typed_description(f)
                                };

                                if !skip_swift_partial {
                                    writeln!(out, "{abs_off:5}: {kw}{sp}{desc}  {field_rhs}")?;
                                }

                                if leaf.stride == 0 {
                                    break;
                                }
                                rel = rel.saturating_add(leaf.stride);
                            }
                        }
                    }

                    if nd.size >= (cls.instance_size + ptr_size) as u64 {
                        writeln!(
                            out,
                            "{:5}: <extra space>[{}]",
                            cls.instance_size,
                            nd.size - cls.instance_size as u64
                        )?;
                    }
                }
            }
        }

        // Outgoing references (`CONTENTS:`)
        if !out_edges.is_empty() {
            let align = match cls_opt {
                None => 1,
                Some(cls) if cls.class_name.contains(" (") => 1,
                Some(_) => 40,
            };
            writeln!(out, "CONTENTS:")?;
            let mut out_count = 0u32;
            for &(ename, _, dst_u32) in out_edges {
                let dst = dst_u32 as usize;
                let ri = pg.reference_info(ename);
                let mut line = pg
                    .reference_description(ri, u, dst, align)
                    .unwrap_or_default();
                if u == dst {
                    line.push_str("  SELF-REF");
                }
                writeln!(out, "{line}")?;
                out_count += 1;
            }
            if out_count >= 2 && node_type_is_vm_region(nd.node_type) {
                writeln!(out, "{out_count} POINTERS FROM {node_desc}")?;
            }
        }

        Ok(())
    };

    // Iterate via sorted non-submap VM regions with a monotonic node cursor (`enumerateRegionsWithBlock:`)
    let mut node_idx = 0usize;
    for r in &pg.regions {
        if r.is_submap() {
            continue;
        }
        let end = r.start.saturating_add(r.size);
        while node_idx < n && pg.nodes[node_idx].address < end {
            visit_node(node_idx, out)?;
            node_idx += 1;
        }
    }
    while node_idx < n {
        visit_node(node_idx, out)?;
        node_idx += 1;
    }

    Ok(DebugHistogramSummary {
        total_nodes,
        total_owning_refs,
        total_self_refs,
        refs_by_scan_type,
        count_hist,
    })
}

pub struct DebugHistogramSummary {
    pub total_nodes: u64,
    pub total_owning_refs: u64,
    pub total_self_refs: u64,
    pub refs_by_scan_type: [u64; 9],
    pub count_hist: BTreeMap<u64, (u64, Option<String>)>,
}

impl DebugHistogramSummary {
    pub fn print<W: Write>(&self, out: &mut W) -> io::Result<()> {
        if self.count_hist.is_empty() {
            return Ok(());
        }
        let avg = if self.total_nodes > 0 {
            (self.total_owning_refs as f64) / (self.total_nodes as f64)
        } else {
            0.0
        };
        writeln!(
            out,
            "\nNODE COUNT:  {}   OWNING-REFS COUNT: {}   AVERAGE OWNING-REFS PER NODE: {:.2}",
            self.total_nodes, self.total_owning_refs, avg
        )?;
        for (st, &cnt) in self.refs_by_scan_type.iter().enumerate() {
            if cnt == 0 {
                continue;
            }
            let label = match st as u32 {
                1 => "conservative",
                2 | 5 => "__strong",
                3 => "__unowned",
                4 => "__weak",
                8 => "__unsafe_unretained",
                other => scan_type_as_string(other),
            };
            // Combine 2 and 5? Note: in ObjC/Swift graphs, 2 is ExactStrong (`__strong`) and 5 is SwiftWeak/Strong
            writeln!(out, "{cnt:14} {label} references")?;
        }
        if self.total_self_refs > 0 {
            writeln!(out, "SELF-REFERENCES:  {}", self.total_self_refs)?;
        }
        writeln!(
            out,
            "\nCOUNT OF OWNING REFERENCES   NUMBER OF NODES WITH THAT COUNT"
        )?;
        for (&ref_cnt, (num_nodes, single_desc)) in &self.count_hist {
            if let Some(desc) = single_desc {
                writeln!(out, "{ref_cnt:26}   {num_nodes:8}   {desc}")?;
            } else {
                writeln!(out, "{ref_cnt:26}   {num_nodes:8}")?;
            }
        }
        Ok(())
    }
}
