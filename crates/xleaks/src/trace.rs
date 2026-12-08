use crate::memgraph::{node_is_root, ProcessObjectGraph};
use crate::reftree::CallTreeArena;
use std::collections::{HashSet, VecDeque};
use std::io::{self, Write};

const TRACE_TREE_EXPLANATION: &str = "\
This is a reverse reference tree showing how the specified block is referenced.
The top node is the specified block, the next level down are blocks that reference that, and so on.
The number at the start of each line is the number of paths-to-roots going through that node.\n\n";

fn find_trace_node(pg: &ProcessObjectGraph, addr: u64) -> Option<usize> {
    pg.node_for_address(addr)
}

/// Runs `--trace=<addr>` (`is_tree = false`) or `--traceTree=<addr>` (`is_tree = true`).
/// Returns `Ok(true)` if the address was found and printed, or `Ok(false)` if not found in heap.
pub fn run_trace<W: Write>(
    pg: &ProcessObjectGraph,
    addr: u64,
    is_tree: bool,
    out: &mut W,
) -> io::Result<bool> {
    let Some(target) = find_trace_node(pg, addr) else {
        return Ok(false);
    };

    let target_desc = pg.node_description(target).unwrap_or_default();
    let inv = pg.inverted_graph();
    let n = pg.node_namespace_size();

    let is_root = |u: usize| node_is_root(&pg.nodes[u]);

    // If target itself is a root (VM region root, thread, kernel, special malloc), 0 roots reference it
    if is_root(target) {
        writeln!(out, "Tracing: {target_desc}\n")?;
        writeln!(out, "Found 0 roots referencing: {target_desc}\n")?;
        if is_tree {
            write!(out, "{TRACE_TREE_EXPLANATION}")?;
        }
        return Ok(true);
    }

    // Reverse BFS from `target` to discover shortest paths from roots to `target`
    let mut visited = vec![false; n];
    let mut next_hop: Vec<Option<(usize, u32)>> = vec![None; n];
    let mut queue = VecDeque::new();
    let mut roots_found: HashSet<usize> = HashSet::new();

    visited[target] = true;
    queue.push_back(target);

    while let Some(u) = queue.pop_front() {
        if u != target && is_root(u) {
            roots_found.insert(u);
            continue;
        }
        for &(ename, _, src_u32) in inv.edges_of_node(u) {
            let src = src_u32 as usize;
            if src >= n || pg.is_node_dead(src) {
                continue;
            }
            if !visited[src] {
                visited[src] = true;
                next_hop[src] = Some((u, ename));
                queue.push_back(src);
            }
            if is_root(src) {
                roots_found.insert(src);
            }
        }
    }

    let roots_count = roots_found.len();
    let s_plural = if roots_count == 1 { "" } else { "s" };
    writeln!(out, "Tracing: {target_desc}\n")?;
    writeln!(
        out,
        "Found {roots_count} root{s_plural} referencing: {target_desc}\n"
    )?;

    if is_tree {
        write!(out, "{TRACE_TREE_EXPLANATION}")?;
        if roots_count == 0 {
            return Ok(true);
        }
        let mut tree = CallTreeArena::new_root();
        let top_ct = tree.add_child(CallTreeArena::ROOT, target_desc, 0, 0, 0);

        let mut sorted_roots: Vec<usize> = roots_found.into_iter().collect();
        sorted_roots.sort_unstable();

        for root in sorted_roots {
            // Reconstruct reverse chain from `target` down to `root`
            let mut chain: Vec<(usize, usize, u32)> = Vec::new(); // (src, dst, ename) from root -> ... -> target
            let mut cur = root;
            while cur != target {
                let Some((nxt, ename)) = next_hop[cur] else {
                    break;
                };
                chain.push((cur, nxt, ename));
                cur = nxt;
            }
            if cur != target || chain.is_empty() {
                continue;
            }
            // Insert from `target` outward (`chain.iter().rev()`)
            let mut cur_ct = top_ct;
            let last_i = chain.len() - 1;
            for (step_idx, &(src, dst, ename)) in chain.iter().rev().enumerate() {
                let ri = pg.reference_info(ename);
                let line = pg
                    .node_description_with_dest(src, dst, ri)
                    .unwrap_or_default();
                let leaf_count = if step_idx == last_i { 1 } else { 0 };
                cur_ct = tree.add_child(cur_ct, line, 0, leaf_count, 0);
            }
        }

        tree.add_child_counts_into_node();
        let rendered = tree.string_from_call_tree_with_options(0x10);
        write!(out, "{rendered}")?;
    } else {
        if roots_count == 0 {
            return Ok(true);
        }
        let mut sorted_roots: Vec<usize> = roots_found.into_iter().collect();
        sorted_roots.sort_unstable();

        for root in sorted_roots {
            let mut chain: Vec<(usize, usize, u32)> = Vec::new();
            let mut cur = root;
            while cur != target {
                let Some((nxt, ename)) = next_hop[cur] else {
                    break;
                };
                chain.push((cur, nxt, ename));
                cur = nxt;
            }
            if cur != target || chain.is_empty() {
                continue;
            }
            let root_desc = pg.node_description(root).unwrap_or_default();
            writeln!(out, "{root_desc}")?;
            for &(src, dst, ename) in &chain {
                let ri = pg.reference_info(ename);
                let line = pg
                    .reference_description(ri, src, dst, 45)
                    .unwrap_or_default();
                writeln!(out, "{line}")?;
            }
            writeln!(out)?;
        }
    }

    Ok(true)
}
