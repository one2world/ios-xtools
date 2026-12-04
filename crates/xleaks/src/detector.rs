use crate::format::symbolication_memory_size_string;
use crate::images::ImageTable;
use crate::maphash::NSSlice;
use crate::memgraph::{
    is_owning_reference, node_is_root, node_type_is_vm_region, ProcessObjectGraph, StackLogReader,
};
use crate::reftree::{
    cf_merge_sort, cmp_utf16, leak_detector_node_type_description,
    leak_detector_reference_description, sort_index_for_library_path, CallTreeArena,
};
use crate::signature::Signature;
use crate::uniquing::UniquingTable;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::sync::OnceLock;

pub struct LeakDetectorOptions {
    pub list: bool,
    pub quiet: bool,
    pub suppress_output: bool,
    pub group_by_type: bool,
    pub nostacks: bool,
    pub full_stacks: bool,
    pub show_virtual: bool,
    pub vmalso: bool,
    pub vmonly: bool,
    pub check_abandoned: bool,
    pub excluded_symbols: HashSet<String>,
    pub diff_from_display: Option<String>,
}

pub struct LeakStackCtx<'a> {
    pub reader: &'a StackLogReader,
    pub table: &'a UniquingTable<'a>,
    pub images: &'a ImageTable,
    pub sig: &'a Signature,
}

impl<'a> LeakStackCtx<'a> {
    pub fn stack_id_for_node(&self, node: usize) -> u32 {
        self.reader
            .node_to_stack_id
            .get(node)
            .copied()
            .unwrap_or(u32::MAX)
    }

    pub fn trimmed_frames(&self, stack_id: u32) -> Vec<u64> {
        if stack_id == u32::MAX {
            return Vec::new();
        }
        let mut frames = self.table.frames_for_stack_id(stack_id);
        while frames.last() == Some(&0) {
            frames.pop();
        }
        frames
    }

    pub fn is_excluded(&self, frames: &[u64], excluded: &HashSet<String>) -> bool {
        if excluded.is_empty() {
            return false;
        }
        for &pc in frames {
            if let Some(sym) = self.sig.resolve(pc) {
                if excluded.contains(&sym.full_name)
                    || excluded.contains(&sym.name)
                    || excluded.contains(&sym.raw_name)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Formats backtrace matching `-[VMUSymbolicator symbolicatedBacktraceForFrames:frameCount:options:]`:
    /// - `multiline == false`: single-line oldest-to-newest `0xpc (img) sym | ... ` (trailing space)
    /// - `multiline == true && reverse_order == false` (`options = 0x04`, `--list --fullStacks`):
    ///   multi-line hottest-to-oldest `0   img   0xpc sym + off\n...` (trailing space on last line, no final `\n`)
    /// - `multiline == true && reverse_order == true` (`options = 0x44`, Leak Tree):
    ///   multi-line oldest-to-hottest `N   img   0xpc sym + off\n...0   ... ` (trailing space on last line `0`, no final `\n`)
    pub fn format_backtrace(&self, frames: &[u64], multiline: bool, reverse_order: bool) -> String {
        if frames.is_empty() {
            return String::new();
        }
        if multiline {
            let mut out = String::new();
            let total = frames.len();
            if reverse_order {
                for (j, &pc) in frames.iter().rev().enumerate() {
                    let frame_num = total - 1 - j;
                    self.push_multiline_frame(&mut out, frame_num, pc);
                    if j + 1 == total {
                        out.push(' ');
                    } else {
                        out.push('\n');
                    }
                }
            } else {
                for (i, &pc) in frames.iter().enumerate() {
                    self.push_multiline_frame(&mut out, i, pc);
                    if i + 1 == total {
                        out.push(' ');
                    } else {
                        out.push('\n');
                    }
                }
            }
            out
        } else {
            let mut parts = Vec::with_capacity(frames.len());
            for &pc in frames.iter().rev() {
                let im = self.images.image_for_pc(pc);
                let l = im.map(|x| x.report_label.as_str()).unwrap_or("???");
                let sym_part = if let Some(sym) = self.sig.resolve(pc) {
                    sym.full_name.clone()
                } else {
                    let lo = im.map(|x| x.lo).unwrap_or(0);
                    format!("0x{lo:x} + {}", pc.saturating_sub(lo))
                };
                parts.push(format!("0x{pc:x} ({l}) {sym_part}"));
            }
            let mut joined = parts.join(" | ");
            joined.push(' ');
            joined
        }
    }

    fn push_multiline_frame(&self, out: &mut String, frame_num: usize, pc: u64) {
        let im = self.images.image_for_pc(pc);
        let l = im.map(|x| x.report_label.as_str()).unwrap_or("???");
        let wid = std::cmp::max(38, l.len() + 8);
        if let Some(sym) = self.sig.resolve(pc) {
            out.push_str(&format!(
                "{frame_num:<4}{l:<wid$}0x{pc:x} {} + {}",
                sym.full_name, sym.offset
            ));
        } else {
            let lo = im.map(|x| x.lo).unwrap_or(0);
            out.push_str(&format!(
                "{frame_num:<4}{l:<wid$}0x{pc:x} 0x{lo:x} + {}",
                pc.saturating_sub(lo)
            ));
        }
    }
}

fn leak_node_description(pg: &ProcessObjectGraph, node_idx: usize, group_by_type: bool) -> String {
    if group_by_type {
        leak_detector_node_type_description(pg, node_idx, &pg.nodes[node_idx], true)
    } else {
        let show_label = (pg.object_content_level_for_labels & !1) == 2;
        pg.node_description_full(node_idx, 0, show_label)
            .unwrap_or_default()
    }
}

fn consolidate_root_leak_name(raw_name: &str) -> String {
    static RE_MALLOC: OnceLock<Regex> = OnceLock::new();
    static RE_VM: OnceLock<Regex> = OnceLock::new();
    static RE_OBJ: OnceLock<Regex> = OnceLock::new();

    if raw_name.contains(": 0x") {
        let re = RE_MALLOC
            .get_or_init(|| Regex::new(r"(ROOT LEAK|CYCLE): 0x[0-9a-f]+ \[(.*)\].*").unwrap());
        re.replace(raw_name, "$1: malloc[$2]").into_owned()
    } else if raw_name.contains(": VM: ") {
        let re = RE_VM.get_or_init(|| Regex::new(r"(ROOT LEAK|CYCLE): (VM: .*)  0x.*").unwrap());
        re.replace(raw_name, "$1: $2").into_owned()
    } else {
        let re = RE_OBJ
            .get_or_init(|| Regex::new(r"(ROOT LEAK|CYCLE): <(.*) 0x[0-9a-f]+>* \[\d+\].*").unwrap());
        re.replace(raw_name, "$1: <$2>").into_owned()
    }
}

fn consolidated_root_descriptions(arena: &CallTreeArena) -> String {
    let sorted_kids = arena.sorted_children(CallTreeArena::ROOT);
    let mut counts: HashMap<String, u64> = HashMap::new();
    let mut keys: Vec<String> = Vec::new();
    for cid in sorted_kids {
        let cname = consolidate_root_leak_name(&arena.nodes[cid].name);
        let direct = arena.nodes[cid]
            .count
            .saturating_sub(arena.sum_of_child_counts(cid)) as u64;
        if let Some(slot) = counts.get_mut(&cname) {
            *slot += direct;
        } else {
            keys.push(cname.clone());
            counts.insert(cname, direct);
        }
    }
    keys.sort_by(|a, b| {
        let ca = counts.get(a).copied().unwrap_or(0);
        let cb = counts.get(b).copied().unwrap_or(0);
        cb.cmp(&ca).then_with(|| cmp_utf16(a, b))
    });
    let mut parts = Vec::with_capacity(keys.len());
    for k in keys {
        let c = counts.get(&k).copied().unwrap_or(0);
        let inst = if c == 1 { "INSTANCE" } else { "INSTANCES" };
        parts.push(format!("{c} {inst} OF '{k}'"));
    }
    parts.join(", ")
}

struct TarjanState<'a> {
    n_sub: usize,
    sub_to_pg: &'a [usize],
    pg_to_sub: &'a [u32],
    pg: &'a ProcessObjectGraph,
    index_counter: u32,
    indices: Vec<u32>,
    lowlink: Vec<u32>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    /// Multi-node SCCs (`len >= 2`) in Tarjan completion order, each in DFS push order.
    scc_groups: Vec<Vec<usize>>,
}

impl<'a> TarjanState<'a> {
    fn run(sub_to_pg: &'a [usize], pg_to_sub: &'a [u32], pg: &'a ProcessObjectGraph) -> Vec<Vec<usize>> {
        let n_sub = sub_to_pg.len();
        let mut st = Self {
            n_sub,
            sub_to_pg,
            pg_to_sub,
            pg,
            index_counter: 1,
            indices: vec![0; n_sub],
            lowlink: vec![0; n_sub],
            on_stack: vec![false; n_sub],
            stack: Vec::with_capacity(n_sub),
            scc_groups: Vec::new(),
        };
        for v in 0..n_sub {
            if st.indices[v] == 0 {
                st.strongconnect(v);
            }
        }
        st.scc_groups
    }

    fn strongconnect(&mut self, v: usize) {
        let idx = self.index_counter;
        self.index_counter += 1;
        self.indices[v] = idx;
        self.lowlink[v] = idx;
        let stack_pos = self.stack.len();
        self.stack.push(v);
        self.on_stack[v] = true;

        let u_pg = self.sub_to_pg[v];
        for &(ename, _, dst_pg_u32) in self.pg.edges_of_node(u_pg) {
            let dst_pg = dst_pg_u32 as usize;
            let w_u32 = self.pg_to_sub.get(dst_pg).copied().unwrap_or(u32::MAX);
            if w_u32 == u32::MAX {
                continue;
            }
            let ri = self.pg.reference_info(ename);
            if !is_owning_reference(ri.scan_type) {
                continue;
            }
            let w = w_u32 as usize;
            if w >= self.n_sub {
                continue;
            }
            if self.indices[w] == 0 {
                self.strongconnect(w);
                if self.lowlink[w] < self.lowlink[v] {
                    self.lowlink[v] = self.lowlink[w];
                }
            } else if self.on_stack[w] && self.indices[w] < self.lowlink[v] {
                self.lowlink[v] = self.indices[w];
            }
        }

        if self.lowlink[v] == self.indices[v] {
            let scc_len = self.stack.len() - stack_pos;
            if scc_len >= 2 {
                self.scc_groups.push(self.stack[stack_pos..].to_vec());
            }
            for &m in &self.stack[stack_pos..] {
                self.on_stack[m] = false;
            }
            self.stack.truncate(stack_pos);
        }
    }
}

fn scc_member_priority(
    pg: &ProcessObjectGraph,
    pg_node: usize,
    preferred_classes: &HashSet<String>,
) -> (u32, u32, Option<String>) {
    let nd = &pg.nodes[pg_node];
    if nd.node_type != 1 {
        return (1, 0, None);
    }
    let Some(cls) = pg.class_info_for_node(pg_node) else {
        return (1, 0, None);
    };
    let it = cls.info_type;
    let is_obj_like = it < 32 && ((1u32 << it) & 0x116) != 0 || it == 0x40 || it == 0x8000_0000;
    if !is_obj_like {
        return (2, 0, None);
    }
    if cls.class_name.starts_with('_') {
        return (3, 0, None);
    }
    if cls.class_name.starts_with("OS_") {
        return (4, 0, None);
    }
    let lib_idx = sort_index_for_library_path(&cls.binary_path);
    if lib_idx != 0 {
        return (5, lib_idx, None);
    }
    if preferred_classes.contains(&cls.class_name) {
        return (7, 0, None);
    }
    (6, 0, Some(cls.class_name.clone()))
}

struct BuiltLeakTrees {
    arenas: Vec<CallTreeArena>,
    excluded_arenas: Vec<bool>,
}

fn build_leak_trees(
    pg: &ProcessObjectGraph,
    leaked_pg_nodes: &[usize],
    opts: &LeakDetectorOptions,
    stack_ctx: Option<&LeakStackCtx<'_>>,
) -> BuiltLeakTrees {
    let n_pg = pg.nodes.len();
    let n_sub = leaked_pg_nodes.len();
    let mut pg_to_sub = vec![u32::MAX; n_pg];
    for (sub_idx, &pg_idx) in leaked_pg_nodes.iter().enumerate() {
        pg_to_sub[pg_idx] = sub_idx as u32;
    }

    // 1. Tarjan SCC over owning references inside leaked subgraph
    let scc_groups = TarjanState::run(leaked_pg_nodes, &pg_to_sub, pg);
    let mut member_to_group = vec![u32::MAX; n_sub];
    let mut cycle_member = vec![false; n_sub];
    for (gi, members) in scc_groups.iter().enumerate() {
        for &m in members {
            member_to_group[m] = gi as u32;
        }
    }
    // Also detect 1-node self-referencing owning cycles? Note: in VMUDirectedGraph,
    // `groupCompactedComponents` only creates a group node when SCC size >= 2!

    // 2. Determine incoming owning edges across distinct components (`invertedGraph` + `isRootNode:`)
    let mut ungrouped_has_incoming = vec![false; n_sub];
    let mut group_has_incoming = vec![false; scc_groups.len()];
    for src_sub in 0..n_sub {
        let src_pg = leaked_pg_nodes[src_sub];
        let src_grp = member_to_group[src_sub];
        for &(ename, _, dst_pg_u32) in pg.edges_of_node(src_pg) {
            let dst_pg = dst_pg_u32 as usize;
            let dst_sub_u32 = pg_to_sub.get(dst_pg).copied().unwrap_or(u32::MAX);
            if dst_sub_u32 == u32::MAX {
                continue;
            }
            let ri = pg.reference_info(ename);
            if !is_owning_reference(ri.scan_type) {
                continue;
            }
            let dst_sub = dst_sub_u32 as usize;
            if src_sub == dst_sub {
                continue;
            }
            let dst_grp = member_to_group[dst_sub];
            if dst_grp != u32::MAX {
                if src_grp != dst_grp {
                    group_has_incoming[dst_grp as usize] = true;
                }
            } else {
                ungrouped_has_incoming[dst_sub] = true;
            }
        }
    }

    // 3. Collect root representatives (`0..n_sub` ungrouped first, then `0..scc_groups.len()`)
    let mut bfs_queue: Vec<usize> = Vec::new();
    let mut visited = vec![false; n_sub];
    let mut is_root_cycle_rep = vec![false; n_sub];
    let mut slice = NSSlice::new();
    let mut addr_to_sid: HashMap<u64, u32> = HashMap::new();

    let mut register_root_rep = |rep_sub: usize, is_cycle: bool| {
        if !visited[rep_sub] {
            visited[rep_sub] = true;
            bfs_queue.push(rep_sub);
        }
        if is_cycle {
            is_root_cycle_rep[rep_sub] = true;
        }
        if let Some(sctx) = stack_ctx {
            let rep_pg = leaked_pg_nodes[rep_sub];
            let addr = pg.nodes[rep_pg].address;
            let sid = sctx.stack_id_for_node(rep_pg);
            slice.insert(addr, addr >> 3);
            addr_to_sid.entry(addr).or_insert(sid);
        }
    };

    for sub_idx in 0..n_sub {
        if member_to_group[sub_idx] == u32::MAX && !ungrouped_has_incoming[sub_idx] {
            register_root_rep(sub_idx, false);
        }
    }

    let mut preferred_classes: HashSet<String> = HashSet::new();
    for (gi, members) in scc_groups.iter().enumerate() {
        if group_has_incoming[gi] || members.is_empty() {
            continue;
        }
        let mut best_sub = members[0];
        let mut best_prio = 0u32;
        let mut best_lib = u32::MAX;
        let mut best_new_pref: Option<String> = None;
        for &m_sub in members {
            let m_pg = leaked_pg_nodes[m_sub];
            let (prio, lib_idx, cand_cls) = scc_member_priority(pg, m_pg, &preferred_classes);
            let better = if prio > best_prio {
                true
            } else if prio == 5 && best_prio == 5 && lib_idx < best_lib {
                true
            } else {
                false
            };
            if better {
                best_sub = m_sub;
                best_prio = prio;
                best_lib = lib_idx;
                best_new_pref = cand_cls;
            }
        }
        if best_prio == 6 {
            if let Some(cname) = best_new_pref {
                preferred_classes.insert(cname);
            }
        }
        for &m_sub in members {
            cycle_member[m_sub] = true;
        }
        register_root_rep(best_sub, true);
    }

    // 4. Build CallTreeArenas keyed by stack_id in NSSlice bucket order (or 1 default arena)
    let mut arenas: Vec<CallTreeArena> = Vec::new();
    let mut excluded_arenas: Vec<bool> = Vec::new();
    let mut sid_to_arena: HashMap<u32, usize> = HashMap::new();

    if let Some(sctx) = stack_ctx {
        for addr in slice.order() {
            let Some(&sid) = addr_to_sid.get(&addr) else {
                continue;
            };
            if sid_to_arena.contains_key(&sid) {
                continue;
            }
            let mut arena = CallTreeArena::new_root();
            let frames = sctx.trimmed_frames(sid);
            let is_excl = sctx.is_excluded(&frames, &opts.excluded_symbols);
            if !is_excl {
                let bt = sctx.format_backtrace(&frames, opts.full_stacks, true);
                arena.backtrace_string = Some(bt);
            }
            let aidx = arenas.len();
            arenas.push(arena);
            excluded_arenas.push(is_excl);
            sid_to_arena.insert(sid, aidx);
        }
    } else {
        arenas.push(CallTreeArena::new_root());
        excluded_arenas.push(false);
    }

    // 5. BFS reference expansion across `leakedGraph`
    let mut tree_node_for: Vec<Option<(usize, usize)>> = vec![None; n_sub];
    let mut qi = 0usize;
    while qi < bfs_queue.len() {
        let u_sub = bfs_queue[qi];
        qi += 1;
        let u_pg = leaked_pg_nodes[u_sub];

        if tree_node_for[u_sub].is_none() {
            let aidx = if stack_ctx.is_some() {
                let addr = pg.nodes[u_pg].address;
                let sid = addr_to_sid.get(&addr).copied().unwrap_or(u32::MAX);
                sid_to_arena.get(&sid).copied().unwrap_or(0)
            } else {
                0
            };
            let prefix = if is_root_cycle_rep[u_sub] {
                "ROOT CYCLE: "
            } else {
                "ROOT LEAK: "
            };
            let mut body = leak_node_description(pg, u_pg, opts.group_by_type);
            let mut node_bytes = pg.nodes[u_pg].size;
            if !opts.show_virtual && node_type_is_vm_region(pg.nodes[u_pg].node_type) {
                if let Some((_, r)) = pg.vmu_vm_region_for_node(u_pg) {
                    node_bytes = r.charged_size();
                    if !opts.group_by_type {
                        let d_str = symbolication_memory_size_string(r.dirty_size);
                        let s_str = symbolication_memory_size_string(r.swapped_out_size);
                        body = format!("{body}  dirty: {d_str}  swapped: {s_str}");
                        if r.purgable_vol_size != 0 {
                            let pv_str = symbolication_memory_size_string(r.purgable_vol_size);
                            body = format!("{body}  purgableVolatile: {pv_str}");
                        }
                    }
                } else {
                    node_bytes = 0;
                }
            }
            let full_name = format!("{prefix}{body}");
            let tn = if opts.group_by_type {
                arenas[aidx].add_child(CallTreeArena::ROOT, full_name, 0, 1, node_bytes)
            } else {
                arenas[aidx].add_unique_child(
                    CallTreeArena::ROOT,
                    full_name,
                    pg.nodes[u_pg].address,
                    1,
                    node_bytes,
                )
            };
            tree_node_for[u_sub] = Some((aidx, tn));
        }

        let Some((aidx, parent_tn)) = tree_node_for[u_sub] else {
            continue;
        };

        let root_cycle_ancestor_name: Option<String> = if cycle_member[u_sub] {
            let mut cur = parent_tn;
            while let Some(p) = arenas[aidx].nodes[cur].parent {
                if p == CallTreeArena::ROOT {
                    break;
                }
                cur = p;
            }
            Some(arenas[aidx].nodes[cur].name.clone())
        } else {
            None
        };

        let mut found_cycle_back = false;
        for &(ename, _, dst_pg_u32) in pg.edges_of_node(u_pg) {
            let dst_pg = dst_pg_u32 as usize;
            let dst_sub_u32 = pg_to_sub.get(dst_pg).copied().unwrap_or(u32::MAX);
            if dst_sub_u32 == u32::MAX {
                continue;
            }
            let ri = pg.reference_info(ename);
            if !is_owning_reference(ri.scan_type) {
                continue;
            }
            let dst_sub = dst_sub_u32 as usize;

            if let (Some(anc_name), Some((dst_aidx, dst_tn))) =
                (&root_cycle_ancestor_name, tree_node_for[dst_sub])
            {
                if dst_aidx == aidx && arenas[dst_aidx].nodes[dst_tn].name == *anc_name {
                    if !found_cycle_back {
                        let stripped = anc_name.strip_prefix("ROOT CYCLE: ").unwrap_or(anc_name);
                        let cycle_dst = format!("CYCLE BACK TO {stripped}");
                        let ref_desc =
                            leak_detector_reference_description(pg, u_pg, dst_pg, ri, cycle_dst);
                        arenas[aidx].add_child(parent_tn, ref_desc, 0, 0, 0);
                        found_cycle_back = true;
                    }
                    continue;
                }
            }

            if visited[dst_sub] {
                continue;
            }
            visited[dst_sub] = true;
            bfs_queue.push(dst_sub);

            let mut dst_desc = leak_node_description(pg, dst_pg, opts.group_by_type);
            if cycle_member[dst_sub] {
                dst_desc = format!("ROOT CYCLE: {dst_desc}");
            }
            let mut dst_bytes = pg.nodes[dst_pg].size;
            if !opts.show_virtual && node_type_is_vm_region(pg.nodes[dst_pg].node_type) {
                if let Some((_, r)) = pg.vmu_vm_region_for_node(dst_pg) {
                    dst_bytes = r.charged_size();
                    if !opts.group_by_type {
                        let d_str = symbolication_memory_size_string(r.dirty_size);
                        let s_str = symbolication_memory_size_string(r.swapped_out_size);
                        dst_desc = format!("{dst_desc}  dirty: {d_str}  swapped: {s_str}");
                        if r.purgable_vol_size != 0 {
                            let pv_str = symbolication_memory_size_string(r.purgable_vol_size);
                            dst_desc = format!("{dst_desc}  purgableVolatile: {pv_str}");
                        }
                    }
                } else {
                    dst_bytes = 0;
                }
            }
            let full_desc = leak_detector_reference_description(pg, u_pg, dst_pg, ri, dst_desc);
            let child_tn = if opts.group_by_type {
                arenas[aidx].add_child(parent_tn, full_desc, 0, 1, dst_bytes)
            } else {
                arenas[aidx].add_unique_child(
                    parent_tn,
                    full_desc,
                    pg.nodes[dst_pg].address,
                    1,
                    dst_bytes,
                )
            };
            tree_node_for[dst_sub] = Some((aidx, child_tn));
        }
    }

    if stack_ctx.is_none() && arenas.len() == 1 && arenas[0].nodes[CallTreeArena::ROOT].children.is_empty() {
        arenas.clear();
        excluded_arenas.clear();
    }

    for arena in &mut arenas {
        arena.add_child_counts_into_node();
    }

    if arenas.len() >= 2 {
        let mut order: Vec<usize> = (0..arenas.len()).collect();
        cf_merge_sort(&mut order, &mut |&a, &b| arenas[a].compare_roots(&arenas[b]));
        let mut old_arenas: Vec<Option<CallTreeArena>> = arenas.into_iter().map(Some).collect();
        let old_excl = excluded_arenas;
        arenas = Vec::with_capacity(order.len());
        excluded_arenas = Vec::with_capacity(order.len());
        for idx in order {
            arenas.push(old_arenas[idx].take().unwrap());
            excluded_arenas.push(old_excl[idx]);
        }
    }

    BuiltLeakTrees {
        arenas,
        excluded_arenas,
    }
}

fn print_leak_list_entry<W: Write>(
    pg: &ProcessObjectGraph,
    node_idx: usize,
    opts: &LeakDetectorOptions,
    stack_ctx: Option<&LeakStackCtx<'_>>,
    excluded_count: &mut u64,
    out: &mut W,
) -> io::Result<()> {
    let nd = &pg.nodes[node_idx];
    let is_vm = node_type_is_vm_region(nd.node_type);
    if !(opts.vmalso || opts.vmonly) && is_vm {
        return Ok(());
    }
    if opts.vmonly && !is_vm {
        return Ok(());
    }
    let frames = if let Some(sctx) = stack_ctx {
        let sid = sctx.stack_id_for_node(node_idx);
        let f = sctx.trimmed_frames(sid);
        if sctx.is_excluded(&f, &opts.excluded_symbols) {
            *excluded_count += 1;
            return Ok(());
        }
        Some((sctx, f))
    } else {
        None
    };

    write!(out, "Leak: {:#x}  size={}  ", nd.address, nd.size)?;
    if node_type_is_vm_region(nd.node_type) {
        if let Some((_, r)) = pg.vmu_vm_region_for_node(node_idx) {
            let rtype = pg.region_type(r);
            if !rtype.is_empty() {
                let desc = r.description_with_options(rtype, pg.region_path(r), 0x201);
                write!(out, "VM: {desc}")?;
            } else {
                write!(out, "VM: unknown region type")?;
            }
        } else {
            write!(out, "VM: unknown region type")?;
        }
    } else {
        let zidx = pg
            .vmu_vm_region_for_node(node_idx)
            .map(|(_, r)| r.zone_index)
            .unwrap_or(u32::MAX);
        let zname = pg
            .zone_names
            .get(zidx as usize)
            .map(String::as_str)
            .unwrap_or("unknown");
        write!(out, "zone: {zname}")?;
        if let Some(cls) = pg.class_info_for_node(node_idx) {
            let cname = pg.class_display_or_raw(cls);
            let tname = cls.type_name();
            let bname = cls.binary_name();
            write!(out, "   {cname}  {tname}  {bname}")?;
        }
    }

    if let Some(lbl) = pg.label_for_node(node_idx) {
        writeln!(out, "   {lbl}")?;
    } else {
        writeln!(out)?;
    }

    if let Some((sctx, f)) = frames {
        if !f.is_empty() {
            if opts.full_stacks {
                let bt = sctx.format_backtrace(&f, true, false);
                write!(out, "\tCall stack: \n{bt}\n\n")?;
            } else {
                let bt = sctx.format_backtrace(&f, false, false);
                write!(out, "\tCall stack: {bt}\n\n")?;
            }
        }
    }
    Ok(())
}

/// Runs `VMULeakDetector` (`doNormalLeakDetectionWithError:`) plus `leaks` header/footer,
/// returning the process exit code (`0` if `leak_count - excluded_count == 0`, `1` otherwise).
pub fn run_leak_detector<W: Write>(
    pg: &ProcessObjectGraph,
    opts: &LeakDetectorOptions,
    stack_ctx: Option<&LeakStackCtx<'_>>,
    print_header_and_footer: bool,
    out: &mut W,
) -> io::Result<i32> {
    let show_leaked_vm = opts.vmalso || opts.vmonly;
    let full_stacks = if !opts.list { true } else { opts.full_stacks };
    let has_reader = stack_ctx.is_some();

    if print_header_and_footer && !opts.quiet && !opts.suppress_output {
        write!(out, "{}", pg.process_description_string)?;
        if let Some(d) = &opts.diff_from_display {
            writeln!(out, "Only showing unique leaks since {d}.\n")?;
        }
        let ver = if opts.list { "3.0" } else { "4.0" };
        let suffix = if full_stacks && has_reader {
            ", multi-line stacks"
        } else {
            ""
        };
        writeln!(out, "leaks Report Version: {ver}{suffix}")?;
    }

    let n = pg.nodes.len();
    let mut total_count = 0u64;
    let mut total_bytes = 0u64;
    let mut roots = vec![false; n];

    for u in 0..n {
        if pg.is_node_dead(u) {
            continue;
        }
        let nd = &pg.nodes[u];
        if nd.node_type == 0 {
            continue;
        }
        if node_is_root(nd) {
            roots[u] = true;
            continue;
        }
        let is_vm = node_type_is_vm_region(nd.node_type);
        if !show_leaked_vm && is_vm {
            continue;
        }
        total_count += 1;
        total_bytes += nd.size;
    }

    let reachable = pg.mark_reachable_nodes(&roots, if show_leaked_vm { 1 } else { 0 });
    let mut leaked_nodes: Vec<usize> = Vec::new();
    let mut leaked_bytes = 0u64;
    for u in 0..n {
        if pg.is_node_dead(u) || reachable[u] {
            continue;
        }
        let nd = &pg.nodes[u];
        if nd.node_type == 0 {
            continue;
        }
        let is_vm = node_type_is_vm_region(nd.node_type);
        if !show_leaked_vm && is_vm {
            continue;
        }
        leaked_nodes.push(u);
        leaked_bytes += nd.size;
    }

    let leak_count = leaked_nodes.len() as u64;
    let kb = (total_bytes + 1023) >> 10;
    writeln!(
        out,
        "Process {}: {total_count} nodes malloced for {kb} KB",
        pg.pid
    )?;
    let s_plural = if leak_count == 1 { "" } else { "s" };
    writeln!(
        out,
        "Process {}: {leak_count} leak{s_plural} for {leaked_bytes} total leaked bytes.",
        pg.pid
    )?;

    let mut excluded_count = 0u64;
    if opts.suppress_output {
        let remaining = leak_count.saturating_sub(excluded_count);
        return Ok(if remaining != 0 { 1 } else { 0 });
    }

    writeln!(out)?;

    if opts.list {
        let mut sorted_leaks = leaked_nodes;
        sorted_leaks.sort_by(|&a, &b| {
            pg.nodes[a]
                .address
                .cmp(&pg.nodes[b].address)
                .then_with(|| a.cmp(&b))
        });
        let mut effective_opts = LeakDetectorOptions {
            list: opts.list,
            quiet: opts.quiet,
            suppress_output: opts.suppress_output,
            group_by_type: opts.group_by_type,
            nostacks: opts.nostacks,
            full_stacks,
            show_virtual: opts.show_virtual,
            vmalso: opts.vmalso,
            vmonly: opts.vmonly,
            check_abandoned: opts.check_abandoned,
            excluded_symbols: opts.excluded_symbols.clone(),
            diff_from_display: None,
        };
        let _ = &mut effective_opts;
        for u in sorted_leaks {
            print_leak_list_entry(pg, u, &effective_opts, stack_ctx, &mut excluded_count, out)?;
        }
    } else if leak_count > 0 {
        let effective_opts = LeakDetectorOptions {
            list: opts.list,
            quiet: opts.quiet,
            suppress_output: opts.suppress_output,
            group_by_type: opts.group_by_type,
            nostacks: opts.nostacks,
            full_stacks,
            show_virtual: opts.show_virtual,
            vmalso: opts.vmalso,
            vmonly: opts.vmonly,
            check_abandoned: opts.check_abandoned,
            excluded_symbols: opts.excluded_symbols.clone(),
            diff_from_display: None,
        };
        let built = build_leak_trees(pg, &leaked_nodes, &effective_opts, stack_ctx);
        let tree_options = if built.arenas.len() == 1 { 0x4a } else { 0x4c };
        for (arena, &is_excl) in built.arenas.iter().zip(built.excluded_arenas.iter()) {
            if has_reader {
                if is_excl {
                    excluded_count += arena.nodes[CallTreeArena::ROOT].count as u64;
                    continue;
                }
                match arena.backtrace_string.as_deref() {
                    Some(bt) if !bt.is_empty() => {
                        let consol = consolidated_root_descriptions(arena);
                        writeln!(out, "STACK OF {consol}:")?;
                        writeln!(out, "{bt}")?;
                    }
                    _ => {
                        writeln!(out, "NO STACK")?;
                    }
                }
                writeln!(out, "====")?;
            }
            arena.print_call_tree(out, tree_options)?;
            writeln!(out)?;
        }
    }

    if excluded_count > 0 {
        let ex_plural = if excluded_count == 1 { "" } else { "s" };
        writeln!(out, "\n{excluded_count} leak{ex_plural} excluded (not printed)")?;
    }

    let remaining = leak_count.saturating_sub(excluded_count);
    if print_header_and_footer && has_reader && !opts.quiet && remaining > 0 {
        let btext = &pg.binary_images_description;
        if !btext.is_empty() {
            write!(out, "\n\n{btext}")?;
            if !btext.ends_with('\n') {
                writeln!(out)?;
            }
        }
    }

    Ok(if remaining != 0 { 1 } else { 0 })
}
