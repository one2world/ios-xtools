use crate::memgraph::{
    is_owning_reference, node_is_root, node_type_is_root, node_type_is_vm_region,
    scan_type_keyword_description, ClassPatternMatcher, MutableGraph, ProcessObjectGraph,
    ReferenceInfo,
};
use crate::reftree::{leak_detector_reference_description, CallTreeArena};
use std::collections::HashSet;
use std::io::{self, Write};

const DOMINATOR_HEADER: &str = "\
This is a dominator tree showing dynamic memory for the process. In a dominator tree a node(X) can
be a descendant of node(Y) only if all paths of owning references from root nodes to node(X) go
through node(Y). When there are multiple paths a node will be promoted up the tree until it reaches
a node which satisfies this requirement or it becomes a root itself.

Each line shows:
  1. The total count of allocations for this node and all descendants.
  2. The total size of allocations for this node and all descendants.
  3. A description of the reference to the node. (optional)
  4. A description of the node itself.

The sizes for VM regions are calculated as dirty+compressed-purgeable unless --virtual was passed.
Any VM regions with zero size and no children are excluded. Also any VM regions which don't represent
dynamic memory owned by this process are also excluded. Examples are __AUTH_CONST, MALLOC metadata,
mapped files, and owned unmapped memory.\n\n";

pub enum DominatorFilter {
    None,
    Address(u64),
    Matcher(ClassPatternMatcher),
}

struct DominatorGraph {
    dominators: Vec<i32>,
    first_dom: Vec<i32>,
    next_dom: Vec<i32>,
}

impl DominatorGraph {
    fn build(pg: &ProcessObjectGraph, base_graph: &MutableGraph) -> Self {
        let n = base_graph.node_namespace_size;
        let mut dg = base_graph.clone();
        dg.ensure_adjacency();
        let inv = dg.inverted_graph();
        dg.remove_weak_edges(pg);
        dg.ensure_adjacency();

        let mut roots = vec![false; n];
        for u in 0..n {
            if !dg.dead_nodes[u] && node_is_root(&pg.nodes[u]) {
                roots[u] = true;
            }
        }
        let rpo = dg.build_reverse_post_order_with_roots(&roots);

        let super_root = n as i32;
        let mut dominators = vec![-1i32; n + 1];
        dominators[n] = super_root;
        let mut rpo_num = vec![-1i32; n + 1];
        rpo_num[n] = (n + 100) as i32;
        for (i, &u_u32) in rpo.iter().enumerate() {
            rpo_num[u_u32 as usize] = (n - i) as i32;
        }

        let mut in_deg_cache = vec![-1i32; n];
        loop {
            let mut changed = false;
            for &u_u32 in &rpo {
                let u = u_u32 as usize;
                if dominators[u] == super_root {
                    continue;
                }
                let in_edges = inv.edges_of_node(u);
                if in_deg_cache[u] == -1 {
                    in_deg_cache[u] = in_edges.len() as i32;
                }
                if in_deg_cache[u] == 0 {
                    dominators[u] = super_root;
                    continue;
                }
                let mut first_idx = None;
                let mut new_idom = -1i32;
                for (idx, &(_, _, src_u32)) in in_edges.iter().enumerate() {
                    let p = src_u32 as usize;
                    if dominators[p] != -1 && rpo_num[p] != -1 {
                        first_idx = Some(idx);
                        new_idom = p as i32;
                        break;
                    }
                }
                let Some(fidx) = first_idx else {
                    continue;
                };
                if in_deg_cache[u] >= 2 {
                    for &(_, _, src_u32) in &in_edges[fidx + 1..] {
                        let q = src_u32 as usize;
                        if dominators[q] == -1 {
                            continue;
                        }
                        let mut b1 = q as i32;
                        let mut b2 = new_idom;
                        while b1 != b2 {
                            while rpo_num[b1 as usize] < rpo_num[b2 as usize] {
                                b1 = dominators[b1 as usize];
                            }
                            while rpo_num[b2 as usize] < rpo_num[b1 as usize] {
                                b2 = dominators[b2 as usize];
                            }
                        }
                        new_idom = b1;
                    }
                }
                if new_idom != -1 && dominators[u] != new_idom {
                    dominators[u] = new_idom;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        for d in &mut dominators[..n] {
            if *d == super_root {
                *d = -1;
            }
        }

        let mut first_dom = vec![-1i32; n];
        let mut next_dom = vec![-1i32; n];
        for u in 0..n {
            let d = dominators[u];
            if d != -1 {
                let di = d as usize;
                if first_dom[di] == -1 {
                    first_dom[di] = u as i32;
                } else {
                    let head = first_dom[di] as usize;
                    next_dom[u] = next_dom[head];
                    next_dom[head] = u as i32;
                }
            }
        }
        dominators.truncate(n);
        Self {
            dominators,
            first_dom,
            next_dom,
        }
    }

    fn dominees_of(&self, u: usize) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = self.first_dom[u];
        while cur != -1 {
            out.push(cur as u32);
            cur = self.next_dom[cur as usize];
        }
        out
    }
}

fn remove_junk_nodes(pg: &ProcessObjectGraph, g: &mut MutableGraph) -> Vec<bool> {
    let n = g.node_namespace_size;
    let mut junk = vec![false; n];
    for u in 0..n {
        if g.dead_nodes[u] {
            junk[u] = true;
            continue;
        }
        let nd = &pg.nodes[u];
        if node_type_is_vm_region(nd.node_type) {
            if let Some((_, r)) = pg.vmu_vm_region_for_node(u) {
                let rtype = pg.region_type(r);
                let is_junk = r.is_submap()
                    || rtype.ends_with("Foundation")
                    || rtype.ends_with("Kernel Alloc Once")
                    || rtype.ends_with("MALLOC metadata")
                    || r.is_owned_unmapped_memory()
                    || rtype.ends_with("SQLite page cache")
                    || rtype.ends_with("__AUTH")
                    || rtype.ends_with("__AUTH_CONST")
                    || rtype.ends_with("mapped file")
                    || rtype.ends_with("shared memory")
                    || (r.raw_prot & 2) == 0
                    || matches!(r.purgeable, 1 | 2);
                if is_junk {
                    junk[u] = true;
                }
            }
        } else if crate::memgraph::node_is_special_malloc(nd) {
            junk[u] = true;
        }
    }
    g.remove_marked_nodes(&junk);
    g.ensure_adjacency();
    junk
}

fn remove_junk_edges(pg: &ProcessObjectGraph, g: &mut MutableGraph) {
    g.ensure_adjacency();
    let inv = g.inverted_graph();
    let max_ename = g.edges.iter().map(|e| e.0 as usize).max().unwrap_or(0) + 1;
    let mut marked = vec![false; max_ename];
    let n = g.node_namespace_size;

    for v in 0..n {
        if g.dead_nodes[v] {
            continue;
        }
        let v_cls = pg
            .class_info_for_node(v)
            .map(|c| c.class_name.as_str())
            .unwrap_or("");
        let v_is_pool = v_cls == "@autoreleasepool content";
        let in_edges = inv.edges_of_node(v);
        if in_edges.is_empty() {
            continue;
        }

        let mut mask = 0u32;
        for &(ename, _, src_u32) in in_edges {
            let src = src_u32 as usize;
            let src_type = pg.nodes[src].node_type;
            if src == v || src_type == 3 || src_type == 4 {
                marked[ename as usize] = true;
                continue;
            }
            let src_cls = pg
                .class_info_for_node(src)
                .map(|c| c.class_name.as_str())
                .unwrap_or("");
            if src_cls == "NSConcreteMutableData (Bytes Storage)" {
                marked[ename as usize] = true;
                continue;
            }
            let src_is_pool = src_cls == "@autoreleasepool content";
            if src_is_pool && !v_is_pool {
                mask |= 1;
                continue;
            }
            if v_is_pool && !src_is_pool && !node_type_is_root(src_type) {
                marked[ename as usize] = true;
                continue;
            }
            if node_type_is_vm_region(src_type) {
                mask |= 2;
                continue;
            }
            let ri = pg.reference_info(ename);
            if ri.dst_offset != 0 || ri.scan_type == 4 {
                marked[ename as usize] = true;
                continue;
            }
            if is_owning_reference(ri.scan_type) {
                mask |= 8;
            } else {
                mask |= 4;
            }
        }

        if mask != 0 && (mask & (mask - 1)) != 0 {
            for &(ename, _, src_u32) in in_edges {
                if marked[ename as usize] {
                    continue;
                }
                let src = src_u32 as usize;
                let src_type = pg.nodes[src].node_type;
                let src_cls = pg
                    .class_info_for_node(src)
                    .map(|c| c.class_name.as_str())
                    .unwrap_or("");
                let kill_mask = if src_cls == "@autoreleasepool content" && !v_is_pool {
                    0xe
                } else if node_type_is_vm_region(src_type) {
                    0xc
                } else {
                    let ri = pg.reference_info(ename);
                    if is_owning_reference(ri.scan_type) {
                        0x0
                    } else {
                        0x8
                    }
                };
                if (mask & kill_mask) != 0 {
                    marked[ename as usize] = true;
                }
            }
        }
    }

    g.remove_marked_edges(&marked);
    g.ensure_adjacency();
}

fn size_for_node(pg: &ProcessObjectGraph, u: usize, show_virtual: bool) -> u64 {
    let nd = &pg.nodes[u];
    if !show_virtual && node_type_is_vm_region(nd.node_type) {
        pg.vmu_vm_region_for_node(u)
            .map(|(_, r)| r.charged_size())
            .unwrap_or(0)
    } else {
        nd.size
    }
}

fn group_by_type_name_for_node(pg: &ProcessObjectGraph, u: usize) -> String {
    let nd = &pg.nodes[u];
    if nd.node_type == 1 {
        if let Some(cls) = pg.class_info_for_node(u) {
            let cname = if cls.class_name.is_empty() {
                "non-object"
            } else {
                cls.class_name.as_str()
            };
            let bname = cls.binary_name();
            if !bname.is_empty() {
                return format!("{cname} (in {bname})");
            }
            return cname.to_string();
        }
        return pg
            .short_node_description(u)
            .unwrap_or_else(|| "non-object".to_string());
    }
    if node_type_is_vm_region(nd.node_type) {
        if let Some((_, r)) = pg.vmu_vm_region_for_node(u) {
            let rtype = pg.region_type(r);
            let rtype = if rtype.is_empty() { "region" } else { rtype };
            if r.path_string_id != u32::MAX {
                let rpath = pg.region_path(r);
                let last_comp = rpath.rsplit('/').next().unwrap_or("");
                return format!("VM: {rtype} (in {last_comp})");
            }
            return format!("VM: {rtype}");
        }
        return "VM: region".to_string();
    }
    match nd.node_type {
        3 => "(kernel)".to_string(),
        4 => "(thread)".to_string(),
        _ => "(unknown)".to_string(),
    }
}

fn group_by_node_name_for_node(
    pg: &ProcessObjectGraph,
    u: usize,
    parent_u: Option<usize>,
    parent_type: u32,
    ref_info: Option<ReferenceInfo>,
) -> String {
    let desc = pg.node_description(u).unwrap_or_default();
    let (Some(pu), Some(ri)) = (parent_u, ref_info) else {
        return desc;
    };
    if node_type_is_vm_region(parent_type) {
        let parent_addr = pg.nodes[pu].address;
        if let Some(sym) = pg.region_symbol_name_for_address(parent_addr.wrapping_add(ri.src_offset))
        {
            let kw = scan_type_keyword_description(ri.scan_type);
            let kw_sp = if kw.is_empty() {
                String::new()
            } else {
                format!("{kw} ")
            };
            return format!("{kw_sp}{sym} --> {desc}");
        }
    }
    leak_detector_reference_description(pg, pu, u, ri, desc)
}

fn add_dom_node(
    tree: &mut CallTreeArena,
    pg: &ProcessObjectGraph,
    u: usize,
    ct_parent: usize,
    parent_u: Option<usize>,
    parent_type: u32,
    ref_info: Option<ReferenceInfo>,
    group_by_type: bool,
    show_virtual: bool,
) -> usize {
    let sz = size_for_node(pg, u, show_virtual);
    if group_by_type {
        let name = group_by_type_name_for_node(pg, u);
        tree.add_child(ct_parent, name, 0, 1, sz)
    } else {
        let name = group_by_node_name_for_node(pg, u, parent_u, parent_type, ref_info);
        tree.add_unique_child(ct_parent, name, 0, 1, sz)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_subtree(
    pg: &ProcessObjectGraph,
    g: &MutableGraph,
    dom: &DominatorGraph,
    tree: &mut CallTreeArena,
    visited: &mut [bool],
    u: usize,
    ct_parent: usize,
    parent_u: Option<usize>,
    parent_type: u32,
    ref_info: Option<ReferenceInfo>,
    group_by_type: bool,
    show_virtual: bool,
    filter: &mut DominatorFilter,
    filter_active: bool,
) {
    if parent_u == Some(u) {
        if !filter_active {
            add_dom_node(
                tree,
                pg,
                u,
                ct_parent,
                parent_u,
                parent_type,
                ref_info,
                group_by_type,
                show_virtual,
            );
        }
        return;
    }
    if visited[u] {
        return;
    }

    let (new_ct_parent, child_filter_active) = if filter_active {
        let matched = match filter {
            DominatorFilter::None => true,
            DominatorFilter::Address(target_addr) => {
                let nd = &pg.nodes[u];
                if nd.size == 0 {
                    nd.address == *target_addr
                } else {
                    *target_addr >= nd.address && *target_addr < nd.address.saturating_add(nd.size)
                }
            }
            DominatorFilter::Matcher(m) => {
                let desc = if pg.nodes[u].node_type != 1 {
                    pg.node_description(u)
                } else {
                    None
                };
                m.matches_node(pg, u, desc.as_deref())
            }
        };
        if matched {
            let added = add_dom_node(
                tree,
                pg,
                u,
                ct_parent,
                parent_u,
                parent_type,
                ref_info,
                group_by_type,
                show_virtual,
            );
            (added, false)
        } else {
            (ct_parent, true)
        }
    } else {
        let added = add_dom_node(
            tree,
            pg,
            u,
            ct_parent,
            parent_u,
            parent_type,
            ref_info,
            group_by_type,
            show_virtual,
        );
        (added, false)
    };

    visited[u] = true;

    let dominees_list = dom.dominees_of(u);
    if dominees_list.is_empty() {
        return;
    }
    let mut dominees_set: HashSet<u32> = dominees_list.iter().copied().collect();
    let u_type = pg.nodes[u].node_type;

    for &(ename, _, dst_u32) in g.edges_of_node(u) {
        if dominees_set.remove(&dst_u32) {
            let ri = pg.reference_info(ename);
            build_subtree(
                pg,
                g,
                dom,
                tree,
                visited,
                dst_u32 as usize,
                new_ct_parent,
                Some(u),
                u_type,
                Some(ri),
                group_by_type,
                show_virtual,
                filter,
                child_filter_active,
            );
            if dominees_set.is_empty() {
                return;
            }
        }
    }

    for d_u32 in dominees_list {
        if dominees_set.remove(&d_u32) {
            build_subtree(
                pg,
                g,
                dom,
                tree,
                visited,
                d_u32 as usize,
                new_ct_parent,
                Some(u),
                u_type,
                None,
                group_by_type,
                show_virtual,
                filter,
                child_filter_active,
            );
        }
    }
}

pub fn build_dominator_tree(
    pg: &ProcessObjectGraph,
    group_by_type: bool,
    show_virtual: bool,
    mut filter: DominatorFilter,
) -> CallTreeArena {
    let n = pg.node_namespace_size();
    let mut tree = CallTreeArena::new_root();
    if n == 0 {
        return tree;
    }

    let mut g = MutableGraph::from_process_graph(pg);
    let junk_nodes = remove_junk_nodes(pg, &mut g);
    let mut visited = junk_nodes.clone();
    remove_junk_edges(pg, &mut g);
    let dom = DominatorGraph::build(pg, &g);

    let has_filter = !matches!(filter, DominatorFilter::None);

    let mut dom_roots = Vec::new();
    for u in 0..n {
        if !g.dead_nodes[u] && dom.dominators[u] == -1 && dom.first_dom[u] != -1 {
            dom_roots.push(u);
        }
    }

    for r in dom_roots {
        if pg.nodes[r].size != 0 || dom.first_dom[r] != -1 {
            build_subtree(
                pg,
                &g,
                &dom,
                &mut tree,
                &mut visited,
                r,
                CallTreeArena::ROOT,
                None,
                0,
                None,
                group_by_type,
                show_virtual,
                &mut filter,
                has_filter,
            );
        }
    }

    if !has_filter {
        let mut remaining = Vec::new();
        for u in 0..n {
            if !visited[u] && !g.dead_nodes[u] && !junk_nodes[u] {
                let t = pg.nodes[u].node_type;
                if t == 1 || node_type_is_vm_region(t) {
                    remaining.push(u);
                }
            }
        }
        for r in remaining {
            if pg.nodes[r].size != 0 || dom.first_dom[r] != -1 {
                build_subtree(
                    pg,
                    &g,
                    &dom,
                    &mut tree,
                    &mut visited,
                    r,
                    CallTreeArena::ROOT,
                    None,
                    0,
                    None,
                    group_by_type,
                    show_virtual,
                    &mut filter,
                    false,
                );
            }
        }
    }

    tree.add_child_counts_into_node();
    tree
}

pub fn run_dominator_tree<W: Write>(
    pg: &ProcessObjectGraph,
    group_by_type: bool,
    show_virtual: bool,
    quiet: bool,
    filter: DominatorFilter,
    out: &mut W,
) -> io::Result<()> {
    if !quiet {
        write!(out, "{}", pg.process_description_string)?;
        writeln!(out)?;
        write!(out, "{DOMINATOR_HEADER}")?;
    }
    let tree = build_dominator_tree(pg, group_by_type, show_virtual, filter);
    tree.print_call_tree(out, 0x80)
}
